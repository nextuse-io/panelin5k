// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// File exchange engine (concept docs/file-exchange.md, wire contract PROTOCOL.md §5.7).
// One drop folder; files dropped in are copied to the peer's folder over the files channel. Exchange, not sync:
// copied once, deletes never propagate, a received file is not sent back unless it is edited afterwards.
// Port of the Linux engine (linux/files): same flow, same conflict and edit-round-trip rules, plain threads.
import Darwin
import Foundation
import Panelin5KProtocol

/// What the engine needs to reach the peer while a session is up.
public struct FilesCreds {
    public var sessionID: UUID
    public var key: Data
    /// The peer's address (a link-local v6 address may carry `%scope`) and files port.
    public var host: String
    public var port: UInt16
    /// Interface to pin sockets to (the Thunderbolt Bridge); nil = unpinned.
    public var iface: String?
    /// The peer's name, used for conflict copies (`name (from <peer>).ext`).
    public var peerName: String
    public init(sessionID: UUID, key: Data, host: String, port: UInt16 = PL.portFiles, iface: String?, peerName: String) {
        self.sessionID = sessionID; self.key = key; self.host = host; self.port = port; self.iface = iface; self.peerName = peerName
    }
}

public enum FilesEvent {
    case received(URL, from: String)
    case sent(URL)
    case failed(URL, String)
}

/// Progress of one direction: "2 files · 45%".
public struct FilesTransfer: Equatable, Sendable {
    public var files = 0, filesDone = 0
    public var bytes: UInt64 = 0, bytesDone: UInt64 = 0
    public var percent: Int { bytes == 0 ? 0 : Int(min(100, bytesDone * 100 / bytes)) }
}

public struct FilesStatus: Equatable, Sendable {
    public var sending: FilesTransfer?
    public var receiving: FilesTransfer?
    /// The inbound listener is up (else files can be sent but not received).
    public var listening = false
}

public final class FileExchange: @unchecked Sendable {
    public typealias Key = (mtime: UInt64, size: UInt64)

    public let root: URL
    /// ~4 Gbit/s outbound by default (docs/file-exchange.md: keeps a big transfer from eating the video latency
    /// budget); 0 = unlimited.
    public static let defaultSendLimit: UInt64 = 500_000_000
    public var sendLimit: UInt64 { get { limiter.limit } set { limiter.limit = newValue } }
    public private(set) var listenPort: UInt16 = 0

    private let link: () -> FilesCreds?
    private let onEvent: (FilesEvent) -> Void
    private let onStatus: (FilesStatus) -> Void
    private let poll: TimeInterval
    private let limiter = Limiter()
    private let lock = NSLock()
    private var stopped = false
    private var listenFD: Int32 = -1
    private var arrivals: [String: Key] = [:]     // received from the peer (also the edit-lineage memory)
    private var pushed: [String: Key] = [:]       // what we sent the peer
    private var status = FilesStatus()
    private var lastStatusAt = Date.distantPast
    private var openConns: [FilesConn] = []

    /// Starts watching `root` (created if missing). Files already in the folder go across (the engine only runs
    /// while a session is up, so "already there" means "dropped before this session"; the peer skips identical ones).
    /// `listenPort` 0 picks a free port (tests); nil disables the inbound listener.
    public init(root: URL, listenPort: UInt16? = PL.portFiles, listenInterface: String? = nil, pollInterval: TimeInterval = 0.5,
                link: @escaping () -> FilesCreds?, onEvent: @escaping (FilesEvent) -> Void = { _ in },
                onStatus: @escaping (FilesStatus) -> Void = { _ in }) throws {
        self.root = root; self.link = link; self.onEvent = onEvent; self.onStatus = onStatus; self.poll = pollInterval
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        if let lp = listenPort {
            do {
                let l = try FilesNet.listen(port: lp, iface: listenInterface)
                listenFD = l.fd; self.listenPort = l.port; status.listening = true
                Thread.detachNewThread { [self] in acceptLoop() }
            } catch { FilesLog.write("files: no inbound listener (\(error)); files can be sent but not received") }
        }
        Thread.detachNewThread { [self] in watchLoop() }
    }

    public func stop() {
        lock.lock(); stopped = true; let fd = listenFD; listenFD = -1; let conns = openConns; lock.unlock()
        if fd >= 0 { Darwin.close(fd) }
        conns.forEach { $0.close() }
    }

    private var isStopped: Bool { lock.lock(); defer { lock.unlock() }; return stopped }

    // MARK: status

    private func update(force: Bool = false, _ f: (inout FilesStatus) -> Void) {
        lock.lock(); f(&status); let s = status
        let due = force || Date().timeIntervalSince(lastStatusAt) > 0.25
        if due { lastStatusAt = Date() }
        lock.unlock()
        if due { onStatus(s) }
    }

    // MARK: listener (the peer pushes its files here)

    private func acceptLoop() {
        while !isStopped {
            lock.lock(); let fd = listenFD; lock.unlock()
            guard fd >= 0 else { return }
            var pfd = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
            guard Darwin.poll(&pfd, 1, 200) > 0 else { continue }
            let c = accept(fd, nil, nil)
            if c < 0 { continue }
            Thread.detachNewThread { [self] in handleInbound(FilesConn(fd: c)) }
        }
    }

    private func handleInbound(_ c: FilesConn) {
        defer { c.close() }
        guard let hb = try? c.readRaw(ChannelHello.size, timeout: 5), let h = try? ChannelHello.decode(hb), let creds = link(),
              h.channel == .files, h.sessionID == creds.sessionID, PLCrypto.equal(h.token, PLCrypto.filesToken(sessionKey: creds.key)) else {
            FilesLog.debug("files: rejected an inbound connection")
            return
        }
        track(c, true); defer { track(c, false) }
        serve(c, peer: creds.peerName)
    }

    private func track(_ c: FilesConn, _ add: Bool) {
        lock.lock(); defer { lock.unlock() }
        if add { openConns.append(c) } else { openConns.removeAll { $0 === c } }
    }

    // MARK: watcher (our files go to the peer)

    static func scan(_ root: URL) -> [String] {
        var out: [String] = []
        var stack: [String] = [""]
        let fm = FileManager.default
        while let rel = stack.popLast() {
            let dir = rel.isEmpty ? root : root.appendingPathComponent(rel)
            guard let names = try? fm.contentsOfDirectory(atPath: dir.path) else { continue }
            for name in names.sorted() {
                if name == ".DS_Store" || (name.hasPrefix(".") && name.hasSuffix(".panelin5k-partial")) { continue }
                let childRel = rel.isEmpty ? name : rel + "/" + name
                var st = stat()
                guard lstat(root.appendingPathComponent(childRel).path, &st) == 0 else { continue }
                switch st.st_mode & S_IFMT {
                case S_IFDIR: stack.append(childRel)
                case S_IFREG: out.append(childRel)
                default: break                                  // symlinks and specials are not exchanged
                }
            }
        }
        return out.sorted()
    }

    static func key(_ url: URL) -> Key? {
        var st = stat()
        guard stat(url.path, &st) == 0, st.st_mode & S_IFMT == S_IFREG else { return nil }
        return (mtimeNs(st), UInt64(st.st_size))
    }

    static func mtimeNs(_ st: stat) -> UInt64 { UInt64(max(0, st.st_mtimespec.tv_sec)) * 1_000_000_000 + UInt64(st.st_mtimespec.tv_nsec) }

    private func watchLoop() {
        var ledger: [String: Key] = [:]       // last state we acted on
        var seen: [String: Key] = [:]         // last round's state: a file still being written is not queued yet
        var folded: [String: Key] = [:]       // arrivals already folded into `ledger`
        while !isStopped {
            Thread.sleep(forTimeInterval: poll)
            if isStopped { break }
            guard let creds = link() else { seen = [:]; continue }
            lock.lock(); let arr = arrivals; lock.unlock()
            // Received files are not sent back. Fold each arrival once: re-applying an old one every round would
            // reset the ledger to the received version and re-send a later local edit again and again (and the peer
            // could then overwrite a newer edit with a stale one).
            for (p, k) in arr where folded[p].map({ $0 != k }) ?? true { ledger[p] = k; folded[p] = k }
            var queued: [(rel: String, base: UInt64?, size: UInt64)] = []
            var now: [String: Key] = [:]
            let present = Self.scan(root)
            for rel in present {
                guard let k = Self.key(root.appendingPathComponent(rel)) else { ledger[rel] = nil; continue }
                now[rel] = k
                if let l = ledger[rel], l == k { continue }
                guard let s = seen[rel], s == k else { continue }       // changed since last round: wait until it settles
                queued.append((rel, arr[rel]?.mtime, k.size))
                ledger[rel] = k
            }
            for p in ledger.keys where !present.contains(p) { ledger[p] = nil }    // deleted: exchange, not sync
            seen = now
            if queued.isEmpty { continue }
            push(queued, creds: creds, ledger: &ledger)
        }
    }

    private func push(_ queued: [(rel: String, base: UInt64?, size: UInt64)], creds: FilesCreds, ledger: inout [String: Key]) {
        update(force: true) { $0.sending = FilesTransfer(files: queued.count, filesDone: 0, bytes: queued.reduce(0) { $0 + $1.size }, bytesDone: 0) }
        defer { update(force: true) { $0.sending = nil } }
        let c: FilesConn
        do {
            let fd = try FilesNet.connect(host: creds.host, port: creds.port, iface: creds.iface)
            c = FilesConn(fd: fd)
            try c.write(ChannelHello(channel: .files, stripeIndex: 0, stripeCount: 1, sessionID: creds.sessionID,
                                     token: PLCrypto.filesToken(sessionKey: creds.key)).encode())
        } catch {
            FilesLog.write("files: cannot connect to the peer: \(error)")
            for q in queued { onEvent(.failed(root.appendingPathComponent(q.rel), "no connection: \(error)")); ledger[q.rel] = nil }
            return
        }
        track(c, true)
        defer { track(c, false); c.close() }
        for (i, q) in queued.enumerated() {
            if isStopped { return }
            do {
                _ = try pushOne(c, rel: q.rel, base: q.base, id: UInt32(i + 1))
                if let k = Self.key(root.appendingPathComponent(q.rel)) { lock.lock(); pushed[q.rel] = k; lock.unlock() }
                update { $0.sending?.filesDone += 1 }
            } catch {
                FilesLog.write("files: sending \(q.rel): \(error)")
                onEvent(.failed(root.appendingPathComponent(q.rel), "\(error)"))
                for rest in queued[i...] { ledger[rest.rel] = nil }        // retry next round
                return
            }
        }
    }

    /// Offer → accept/skip → data → done → ok. True when the peer took the file, false when it already had it.
    private func pushOne(_ c: FilesConn, rel: String, base: UInt64?, id: UInt32) throws -> Bool {
        let url = root.appendingPathComponent(rel)
        var st = stat()
        guard stat(url.path, &st) == 0, st.st_mode & S_IFMT == S_IFREG else { throw FilesError("\(rel): not a regular file") }
        let size = UInt64(st.st_size), mtime = Self.mtimeNs(st)
        try c.write(msg: .offer(id: id, path: rel, size: size, mtimeNs: mtime, baseMtimeNs: base))
        var offset: UInt64 = 0
        let deadline = Date().addingTimeInterval(60)
        wait: while true {
            guard let m = try c.readMsg(timeout: max(0.01, deadline.timeIntervalSinceNow)) else { throw FilesError("no accept for the offer") }
            switch m {
            case .accept(let i, let o) where i == id: offset = o; break wait
            case .skip(let i) where i == id: update { $0.sending?.bytesDone += size }; return false
            case .error(_, let code, _): throw FilesError("peer refused \(rel): \(code)")
            default: break
            }
        }
        guard offset <= size else { throw FilesError("\(rel): peer resumes past the end") }
        let fd = open(url.path, O_RDONLY)
        guard fd >= 0 else { throw FilesError("\(rel): \(String(cString: strerror(errno)))") }
        defer { Darwin.close(fd) }
        var sent = offset, unacked: UInt64 = 0
        update { $0.sending?.bytesDone += offset }
        var chunk = [UInt8](repeating: 0, count: 1 << 20)
        func harvest(_ m: FileMsg) throws -> Bool {      // true = the peer already holds the file
            switch m {
            case .ack(let i, let a) where i == id: unacked = sent &- min(sent, a)
            case .error(_, let code, _): throw FilesError("peer aborted \(rel): \(code)")
            case .skip(let i) where i == id: return true
            default: break
            }
            return false
        }
        while true {
            while unacked >= FilesWire.window {
                guard let m = try c.readMsg(timeout: FilesWire.stall) else { throw FilesError("no file_ack") }
                if try harvest(m) { return false }
            }
            let n = pread(fd, &chunk, chunk.count, off_t(sent))
            if n < 0 { throw FilesError("\(rel): \(String(cString: strerror(errno)))") }
            if n == 0 { break }
            limiter.allow(UInt64(n))
            try c.write(record: .data(FileDataHeader(fileID: id, offset: sent, dataLen: UInt32(n)), Data(chunk[0..<n])))
            sent += UInt64(n); unacked += UInt64(n)
            update { $0.sending?.bytesDone += UInt64(n) }
            while let m = try c.readMsg(timeout: 0) { if try harvest(m) { return false } }
        }
        try c.write(msg: .done(id: id))
        while true {
            guard let m = try c.readMsg(timeout: FilesWire.stall) else { throw FilesError("no file_ok") }
            switch m {
            case .ok(let i) where i == id: onEvent(.sent(url)); return true
            case .error(_, let code, _): throw FilesError("peer could not finish \(rel): \(code)")
            default: break
            }
        }
    }

    // MARK: serving (a connection where the peer pushes files to us)

    private final class Incoming {
        let rel: String, target: URL, fd: Int32, mtimeNs: UInt64
        var written: UInt64, acked: UInt64
        init(rel: String, target: URL, fd: Int32, offset: UInt64, mtimeNs: UInt64) {
            self.rel = rel; self.target = target; self.fd = fd; self.written = offset; self.acked = offset; self.mtimeNs = mtimeNs
        }
    }

    private enum Reply { case at(String, UInt64), skip, no(String, String), badPath }

    private func serve(_ c: FilesConn, peer: String) {
        var open: [UInt32: Incoming] = [:]
        var idle: TimeInterval = 0
        var batch = FilesTransfer()
        defer {
            for (_, i) in open { Darwin.close(i.fd); try? FileManager.default.removeItem(at: FilesWire.partialName(i.target)) }
            if batch.files > 0 { update(force: true) { $0.receiving = nil } }
        }
        func fail(_ id: UInt32?, _ code: String, _ msg: String = "") { try? c.write(msg: .error(id: id, code: code, msg: msg)) }
        while !isStopped {
            let rec: FilesRecord
            do {
                guard let r = try c.read(timeout: 1) else {
                    idle += 1
                    if idle >= FilesWire.stall { FilesLog.write("files: stalled transfer from \(peer)"); return }
                    continue
                }
                rec = r; idle = 0
            } catch { FilesLog.debug("files: connection with \(peer) ended: \(error)"); return }
            switch rec {
            case .json(let j):
                guard let m = try? FileMsg.parse(j) else { return }
                switch m {
                case .offer(let id, let path, let size, let mtime, let base):
                    if open[id] != nil { fail(id, "aborted", "file already in flight"); continue }
                    switch decide(path: path, size: size, mtime: mtime, base: base, peer: peer) {
                    case .at(let rel, let offset):
                        let target = root.appendingPathComponent(rel)
                        do {
                            let fd = try openPartial(target, offset: offset)
                            open[id] = Incoming(rel: rel, target: target, fd: fd, offset: offset, mtimeNs: mtime)
                            batch.files += 1; batch.bytes += size; batch.bytesDone += offset
                            let b = batch; update(force: batch.files == 1) { $0.receiving = b }
                            try? c.write(msg: .accept(id: id, offset: offset))
                        } catch { fail(id, Self.isNoSpace(error) ? "no_space" : "io", "\(error)") }
                    case .skip: try? c.write(msg: .skip(id: id))
                    case .no(let code, let msg): fail(id, code, msg)
                    case .badPath: fail(id, "bad_path")
                    }
                case .done(let id):
                    guard let inc = open.removeValue(forKey: id) else { fail(id, "aborted", "no such transfer"); continue }
                    do {
                        let url = try finish(inc)
                        try? c.write(msg: .ok(id: id))
                        if let k = Self.key(url) { lock.lock(); arrivals[inc.rel] = k; lock.unlock() }
                        batch.filesDone += 1
                        let b = batch; update { $0.receiving = b }
                        FilesLog.write("files: received \(url.path) from \(peer)")
                        onEvent(.received(url, from: peer))
                    } catch { fail(id, Self.isNoSpace(error) ? "no_space" : "io", "\(error)") }
                case .error: return
                default: break
                }
            case .data(let h, let data):
                guard let inc = open[h.fileID] else { fail(h.fileID, "aborted", "no such transfer"); continue }
                if h.offset != inc.written {
                    fail(h.fileID, "aborted", "data out of order")
                    open[h.fileID] = nil; Darwin.close(inc.fd); try? FileManager.default.removeItem(at: FilesWire.partialName(inc.target))
                    continue
                }
                let ok = data.withUnsafeBytes { raw -> Bool in
                    var off = 0
                    while off < raw.count {
                        let n = Darwin.write(inc.fd, raw.baseAddress! + off, raw.count - off)
                        if n < 0 { if errno == EINTR { continue }; return false }
                        off += n
                    }
                    return true
                }
                if !ok { fail(h.fileID, "io"); continue }
                inc.written += UInt64(data.count)
                batch.bytesDone += UInt64(data.count)
                let b = batch; update { $0.receiving = b }
                if inc.written - inc.acked >= FilesWire.ackEvery {
                    inc.acked = inc.written
                    try? c.write(msg: .ack(id: h.fileID, offset: inc.acked))
                }
            }
        }
    }

    private func decide(path: String, size: UInt64, mtime: UInt64, base: UInt64?, peer: String) -> Reply {
        guard FilesWire.validPath(path) else { return .badPath }
        let target = root.appendingPathComponent(path)
        // Never write through a symlink that points out of the folder.
        if let parent = try? target.deletingLastPathComponent().resolvingSymlinksInPath().path,
           !(parent + "/").hasPrefix(root.resolvingSymlinksInPath().path + "/") { return .badPath }
        var st = stat()
        if stat(target.path, &st) == 0 {
            if st.st_mode & S_IFMT == S_IFREG, UInt64(st.st_size) == size, Self.mtimeNs(st) == mtime { return .skip }
            // An incoming version replaces our copy when it is an edit of it, not an independent clash:
            //  - the offer names the version we sent as its base (round-tripped through the peer), or
            //  - we received this path before (the peer re-edits a file it gave us).
            lock.lock()
            let lineage = base != nil && pushed[path]?.mtime == base
            let received = arrivals[path] != nil
            lock.unlock()
            if lineage || received { return .at(path, 0) }
            // Different content: keep both as `<stem> (from <peer>)<ext>` (PROTOCOL.md §5.7).
            let ns = path as NSString
            let name = ns.lastPathComponent
            var stem = name, ext = ""
            if let dot = name.lastIndex(of: "."), dot != name.startIndex { stem = String(name[..<dot]); ext = String(name[dot...]) }
            let dir = ns.deletingLastPathComponent
            let copy = "\(stem) (from \(peer))\(ext)"
            return .at(dir.isEmpty ? copy : dir + "/" + copy, 0)
        }
        var fs = statfs()
        if statfs(root.path, &fs) == 0, UInt64(fs.f_bavail) * UInt64(fs.f_bsize) < size + (1 << 20) { return .no("no_space", "not enough free space") }
        // Resume a previous partial transfer of the same target.
        let partial = FilesWire.partialName(target).path
        var offset: UInt64 = 0
        if stat(partial, &st) == 0 {
            if st.st_mode & S_IFMT == S_IFREG, UInt64(st.st_size) <= size { offset = UInt64(st.st_size) } else { unlink(partial) }
        }
        return .at(path, offset)
    }

    private func openPartial(_ target: URL, offset: UInt64) throws -> Int32 {
        try FileManager.default.createDirectory(at: target.deletingLastPathComponent(), withIntermediateDirectories: true)
        let fd = open(FilesWire.partialName(target).path, O_WRONLY | O_CREAT, 0o644)
        guard fd >= 0 else { throw FilesError(String(cString: strerror(errno))) }
        if ftruncate(fd, off_t(offset)) != 0 || lseek(fd, off_t(offset), SEEK_SET) < 0 {
            let e = String(cString: strerror(errno)); Darwin.close(fd); throw FilesError(e)
        }
        return fd
    }

    private func finish(_ inc: Incoming) throws -> URL {
        defer { Darwin.close(inc.fd) }
        guard fsync(inc.fd) == 0 else { throw FilesError("fsync: \(String(cString: strerror(errno)))") }
        // Keep the source mtime: it is what the peer's skip check compares.
        var times = [timespec(tv_sec: 0, tv_nsec: Int(UTIME_OMIT)),
                     timespec(tv_sec: Int(inc.mtimeNs / 1_000_000_000), tv_nsec: Int(inc.mtimeNs % 1_000_000_000))]
        guard futimens(inc.fd, &times) == 0 else { throw FilesError("futimens: \(String(cString: strerror(errno)))") }
        guard rename(FilesWire.partialName(inc.target).path, inc.target.path) == 0 else { throw FilesError("rename: \(String(cString: strerror(errno)))") }
        return inc.target
    }

    private static func isNoSpace(_ e: Error) -> Bool { "\(e)".contains(String(cString: strerror(ENOSPC))) }

    // MARK: outbound cap

    final class Limiter: @unchecked Sendable {
        private let lock = NSLock()
        private var cap: UInt64 = FileExchange.defaultSendLimit
        private var windowStart = Date()
        private var used: UInt64 = 0
        var limit: UInt64 { get { lock.lock(); defer { lock.unlock() }; return cap } set { lock.lock(); cap = newValue; lock.unlock() } }

        /// Waits until `n` bytes fit in the current one-second window; one chunk bigger than the cap still goes through once.
        func allow(_ n: UInt64) {
            while true {
                lock.lock()
                if cap == 0 { lock.unlock(); return }
                let now = Date()
                if now.timeIntervalSince(windowStart) >= 1 { windowStart = now; used = 0 }
                if used == 0 || used + n <= cap { used += n; lock.unlock(); return }
                let wait = 1 - now.timeIntervalSince(windowStart)
                lock.unlock()
                Thread.sleep(forTimeInterval: max(0.001, wait))
            }
        }
    }
}

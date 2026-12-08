// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Blocking BSD-socket helpers for the file exchange (PROTOCOL.md §5.7). The files engine runs on plain threads,
// like the Linux engine (linux/files), so it can be tested on loopback and has no Network.framework dependency.
import Darwin
import Foundation
import Panelin5KProtocol

enum FilesNet {
    /// Pins a socket to an interface (Thunderbolt Bridge) the way `requiredInterface` does for Network.framework.
    static func bind(_ fd: Int32, toInterface iface: String?, v6: Bool) {
        guard let iface, !iface.isEmpty else { return }
        var idx = if_nametoindex(iface)
        guard idx != 0 else { return }
        if v6 { setsockopt(fd, IPPROTO_IPV6, IPV6_BOUND_IF, &idx, socklen_t(MemoryLayout<UInt32>.size)) }
        else { setsockopt(fd, IPPROTO_IP, IP_BOUND_IF, &idx, socklen_t(MemoryLayout<UInt32>.size)) }
    }

    static func setNoSigPipe(_ fd: Int32) {
        var one: Int32 = 1
        setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
    }

    /// Connects to `host:port` (a link-local v6 address may carry `%scope`), within `timeout` seconds.
    static func connect(host: String, port: UInt16, iface: String?, timeout: TimeInterval = 5) throws -> Int32 {
        var hints = addrinfo()
        hints.ai_family = AF_UNSPEC; hints.ai_socktype = SOCK_STREAM
        var res: UnsafeMutablePointer<addrinfo>?
        let rc = getaddrinfo(host, String(port), &hints, &res)
        guard rc == 0, let first = res else { throw FilesError("files: cannot resolve \(host): \(String(cString: gai_strerror(rc)))") }
        defer { freeaddrinfo(res) }
        var lastErr = "no address"
        var p: UnsafeMutablePointer<addrinfo>? = first
        while let ai = p {
            p = ai.pointee.ai_next
            let fd = socket(ai.pointee.ai_family, SOCK_STREAM, 0)
            if fd < 0 { lastErr = String(cString: strerror(errno)); continue }
            setNoSigPipe(fd)
            bind(fd, toInterface: iface, v6: ai.pointee.ai_family == AF_INET6)
            let flags = fcntl(fd, F_GETFL)
            _ = fcntl(fd, F_SETFL, flags | O_NONBLOCK)
            var ok = Darwin.connect(fd, ai.pointee.ai_addr, ai.pointee.ai_addrlen) == 0
            if !ok, errno == EINPROGRESS {
                var pfd = pollfd(fd: fd, events: Int16(POLLOUT), revents: 0)
                if poll(&pfd, 1, Int32(timeout * 1000)) > 0 {
                    var err: Int32 = 0; var len = socklen_t(MemoryLayout<Int32>.size)
                    getsockopt(fd, SOL_SOCKET, SO_ERROR, &err, &len)
                    if err == 0 { ok = true } else { errno = err }
                } else { errno = ETIMEDOUT }
            }
            if ok {
                _ = fcntl(fd, F_SETFL, flags)
                return fd
            }
            lastErr = String(cString: strerror(errno))
            close(fd)
        }
        throw FilesError("files: cannot connect to \(host): \(lastErr)")
    }

    /// Dual-stack listener on `port` (0 = pick a free one); returns the descriptor and the bound port.
    static func listen(port: UInt16, iface: String?) throws -> (fd: Int32, port: UInt16) {
        let fd = socket(AF_INET6, SOCK_STREAM, 0)
        guard fd >= 0 else { throw FilesError("files: socket: \(String(cString: strerror(errno)))") }
        var one: Int32 = 1, zero: Int32 = 0
        setsockopt(fd, SOL_SOCKET, SO_REUSEADDR, &one, socklen_t(MemoryLayout<Int32>.size))
        setsockopt(fd, IPPROTO_IPV6, IPV6_V6ONLY, &zero, socklen_t(MemoryLayout<Int32>.size))
        bind(fd, toInterface: iface, v6: true)
        var a = sockaddr_in6()
        a.sin6_len = UInt8(MemoryLayout<sockaddr_in6>.size); a.sin6_family = sa_family_t(AF_INET6)
        a.sin6_port = port.bigEndian; a.sin6_addr = in6addr_any
        let ok = withUnsafePointer(to: &a) {
            $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { Darwin.bind(fd, $0, socklen_t(MemoryLayout<sockaddr_in6>.size)) }
        }
        guard ok == 0, Darwin.listen(fd, 8) == 0 else {
            let e = String(cString: strerror(errno)); close(fd)
            throw FilesError("files: cannot listen on port \(port): \(e)")
        }
        var len = socklen_t(MemoryLayout<sockaddr_in6>.size)
        _ = withUnsafeMutablePointer(to: &a) { $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { getsockname(fd, $0, &len) } }
        return (fd, UInt16(bigEndian: a.sin6_port))
    }
}

/// One files connection: record I/O with timeouts. Writes are serialised.
final class FilesConn: @unchecked Sendable {
    let fd: Int32
    private var buf = Data()
    private let wlock = NSLock()
    private var closed = false

    init(fd: Int32) {
        self.fd = fd
        var one: Int32 = 1
        setsockopt(fd, IPPROTO_TCP, TCP_NODELAY, &one, socklen_t(MemoryLayout<Int32>.size))
        FilesNet.setNoSigPipe(fd)
    }

    func close() {
        wlock.lock(); defer { wlock.unlock() }
        if !closed { closed = true; shutdown(fd, SHUT_RDWR); Darwin.close(fd) }
    }

    func write(_ d: Data, timeout: TimeInterval = 10) throws {
        wlock.lock(); defer { wlock.unlock() }
        try d.withUnsafeBytes { (raw: UnsafeRawBufferPointer) in
            var off = 0
            while off < raw.count {
                var pfd = pollfd(fd: fd, events: Int16(POLLOUT), revents: 0)
                let pr = poll(&pfd, 1, Int32(timeout * 1000))
                if pr == 0 { throw FilesError("files: write timed out") }
                if pr < 0 { if errno == EINTR { continue }; throw FilesError("files: poll: \(String(cString: strerror(errno)))") }
                let n = Darwin.write(fd, raw.baseAddress! + off, raw.count - off)
                if n < 0 { if errno == EINTR || errno == EAGAIN { continue }; throw FilesError("files: write: \(String(cString: strerror(errno)))") }
                off += n
            }
        }
    }

    func write(msg: FileMsg) throws { try write(try msg.record()) }
    func write(record: FilesRecord) throws { try write(try record.encode()) }

    /// Exactly `n` raw bytes (the channel hello), or throws on timeout / EOF.
    func readRaw(_ n: Int, timeout: TimeInterval) throws -> Data {
        let deadline = Date().addingTimeInterval(timeout)
        while buf.count < n {
            guard try fill(until: deadline) else { throw FilesError("files: timed out") }
        }
        let out = Data(buf.prefix(n)); buf = Data(buf.dropFirst(n)); return out
    }

    /// One record, or nil when nothing arrived within `timeout` (0 = one non-blocking attempt). Protocol errors throw.
    func read(timeout: TimeInterval) throws -> FilesRecord? {
        let deadline = Date().addingTimeInterval(timeout)
        while true {
            if let r = try FilesRecord.split(&buf) { return r }
            guard try fill(until: deadline) else { return nil }
        }
    }

    /// The next JSON message (data records are a protocol error where a reply is expected).
    func readMsg(timeout: TimeInterval) throws -> FileMsg? {
        guard let r = try read(timeout: timeout) else { return nil }
        guard case .json(let j) = r else { throw FilesError("files: unexpected data record") }
        return try FileMsg.parse(j)
    }

    /// Reads once into the buffer; false on timeout, throws on EOF or error.
    private func fill(until deadline: Date) throws -> Bool {
        let ms = max(0, Int32(min(deadline.timeIntervalSinceNow, 3600) * 1000))
        var pfd = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
        let pr = poll(&pfd, 1, ms)
        if pr == 0 { return false }
        if pr < 0 { if errno == EINTR { return true }; throw FilesError("files: poll: \(String(cString: strerror(errno)))") }
        var tmp = [UInt8](repeating: 0, count: 256 << 10)
        let n = Darwin.read(fd, &tmp, tmp.count)
        if n == 0 { throw FilesError("files: peer closed") }
        if n < 0 { if errno == EINTR || errno == EAGAIN { return true }; throw FilesError("files: read: \(String(cString: strerror(errno)))") }
        if buf.count + n > FilesWire.maxRecordLen * 2 { throw FilesError("files: record too large") }
        buf.append(contentsOf: tmp[0..<n])
        return true
    }
}

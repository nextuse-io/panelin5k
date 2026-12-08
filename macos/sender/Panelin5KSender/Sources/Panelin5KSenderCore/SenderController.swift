// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// One sender session end to end: connect → (pair) → auth → virtual display → stripes → capture.
// UI-agnostic; used by the menu bar app. Call from the main actor inside a running NSApplication.
import AppKit
import Network
import Panelin5KProtocol
@_exported import Panelin5KFiles

@MainActor
public final class SenderController {
    public enum State: Equatable {
        case idle
        case connecting(String)
        case pairing(String)                       // receiver name; waiting for the 6-digit code
        case streaming(receiver: String, w: Int, h: Int, hz: Int)
        case filesOnly(receiver: String)           // a session just for file exchange (no display, no video)
        case failed(String)
    }

    public private(set) var state: State = .idle { didSet { onState?(state) } }
    public var onState: ((State) -> Void)?
    public var onStats: ((StreamStats) -> Void)?
    public var onBrightness: ((Double) -> Void)?
    /// Resolution / arrangement changed (or became available).
    public var onDisplay: (() -> Void)?
    private var receiverID: String?

    // MARK: file exchange
    /// Progress of the running exchange (nil when it is off or no session is up).
    public private(set) var filesStatus: FilesStatus?
    public var onFiles: (() -> Void)?
    /// Files that arrived from the peer, grouped (a burst is reported once): `(peer name, files)`.
    public var onFilesReceived: ((String, [URL]) -> Void)?
    /// The receiver announced `files` and the user has not turned the exchange off.
    public var filesActive: Bool { exchange != nil }
    /// The drop folder of the running exchange (a subfolder per peer when several run at once).
    public var filesFolder: URL? { exchange?.root }
    private var exchange: FileExchange?
    private var filesOnlyControl: ControlChannel?
    private var receivedBurst: [URL] = []
    private var receivedPeer = ""
    private var burstTask: Task<Void, Never>?
    private static var exchangesRunning = 0

    private func startFiles(_ session: SenderSession, iface: String?) {
        FilesLog.sink = { SenderLog.write($0) }; FilesLog.debugSink = { SenderLog.debug($0) }
        let info = session.info
        guard FilesSettings.enabled, info.caps.contains("files"), exchange == nil,
              let host = session.control.connection.remoteHost else { return }
        // One listener port per Mac: with a second peer connected, its files go to their own subfolder.
        let multi = Self.exchangesRunning > 0
        let root = multi ? FilesSettings.folder.appendingPathComponent(info.receiverName) : FilesSettings.folder
        let creds = FilesCreds(sessionID: info.sessionID, key: info.sessionKey, host: host.debugDescription, iface: iface,
                               peerName: info.receiverName)
        do {
            exchange = try FileExchange(root: root, listenPort: multi || FilesSettings.listenDisabled ? nil : PL.portFiles, listenInterface: iface, link: { creds },
                onEvent: { [weak self] e in
                    switch e {
                    case .received(let url, let from): Task { @MainActor in self?.arrived(url, from: from) }
                    case .sent(let url): SenderLog.write("files: sent \(url.lastPathComponent)")
                    case .failed(let url, let why): SenderLog.write("files: could not send \(url.lastPathComponent): \(why)")
                    }
                },
                onStatus: { [weak self] st in Task { @MainActor in self?.filesStatus = st; self?.onFiles?() } })
            Self.exchangesRunning += 1
            SenderLog.write("file exchange on: \(root.path)")
        } catch {
            SenderLog.write("file exchange could not start: \(error)")
        }
        onFiles?()
    }

    private func stopFiles() {
        guard let e = exchange else { return }
        e.stop(); exchange = nil
        Self.exchangesRunning = max(0, Self.exchangesRunning - 1)
        burstTask?.cancel(); flushBurst()
        filesStatus = nil
        onFiles?()
    }

    private func arrived(_ url: URL, from peer: String) {
        receivedBurst.append(url); receivedPeer = peer
        burstTask?.cancel()
        burstTask = Task { @MainActor [weak self] in
            try? await Task.sleep(nanoseconds: 1_500_000_000)
            if !Task.isCancelled { self?.flushBurst() }
        }
    }

    private func flushBurst() {
        guard !receivedBurst.isEmpty else { return }
        let files = receivedBurst, peer = receivedPeer
        receivedBurst = []
        onFilesReceived?(peer, files)
    }

    /// A session just for file exchange (`hello.files_only`): pairs and authenticates like any session, then only
    /// keeps the control channel alive. The receiver stays out of full screen and shows the connection instead.
    public func connectFilesOnly(to endpoint: NWEndpoint, label: String) async {
        guard !isActive else { return }
        generation += 1
        let gen = generation
        state = .connecting(label)
        do {
            let iface = await resolvedInterface()
            let session = try await SenderSession.connect(to: endpoint, interface: iface, identity: SenderIdentity(filesOnly: true)) { [weak self] name in
                guard let self else { return nil }
                await MainActor.run { self.state = .pairing(name) }
                let code = await self.pairingCode?(name)
                await MainActor.run { if gen == self.generation { self.state = .connecting(name) } }
                return code
            }
            guard gen == generation else { session.control.close(); return }
            receiverID = session.info.receiverID
            guard session.info.caps.contains("files") else {
                session.control.close()
                throw PLError("\(session.info.receiverName) does not support file exchange")
            }
            guard FilesSettings.enabled else {
                session.control.close()
                throw PLError("File exchange is turned off. Turn it on in the menu, then try again.")
            }
            filesOnlyControl = session.control
            startFiles(session, iface: iface?.name)
            guard exchange != nil else { session.control.close(); filesOnlyControl = nil; throw PLError("the drop folder could not be opened") }
            session.keepAlive { [weak self] reason in Task { @MainActor in self?.filesOnlyEnded(reason, gen: gen) } }
            SenderLog.write("files-only session started with \(label)")
            state = .filesOnly(receiver: session.info.receiverName)
        } catch {
            guard gen == generation else { return }
            generation += 1
            await teardown()
            SenderLog.write("files-only connect to \(label) failed: \(error)")
            state = .failed("\(error)")
        }
    }

    private func filesOnlyEnded(_ reason: String, gen: Int) {
        SenderLog.write("files-only session ended: \(reason)")
        guard gen == generation else { return }
        generation += 1
        Task {
            await teardown()
            if reason.hasPrefix(Streamer.byePrefix) { state = .failed("The iMac ended the session (\(reason.dropFirst(Streamer.byePrefix.count))).") }
            else { state = .failed(reason) }
        }
    }

    // MARK: display setup, remembered per receiver
    public var displayOptions: [DisplayModeOption] { display?.options() ?? [] }
    public var currentMode: DisplayModeOption? { display?.current }
    public var arrangement: DisplayArrangement? {
        guard let id = receiverID, let raw = UserDefaults.standard.string(forKey: "arrangement.\(id)") else { return nil }
        return DisplayArrangement(rawValue: raw)
    }
    public func selectMode(_ o: DisplayModeOption) {
        guard let d = display, d.select(o) else { return }
        if let id = receiverID { UserDefaults.standard.set(o.id, forKey: "mode.\(id)") }
        streamer?.setTrustDirtyRects(d.backingMatchesPanel)
        onDisplay?()
    }
    public func setArrangement(_ a: DisplayArrangement) {
        guard let d = display, d.arrange(a) else { return }
        if let id = receiverID { UserDefaults.standard.set(a.rawValue, forKey: "arrangement.\(id)") }
        onDisplay?()
    }
    public func openDisplaySettings() { VirtualDisplay.openDisplaySettings() }
    public var onVolume: ((Double, Bool) -> Void)?

    public func setBrightness(_ v: Double) { streamer?.setBrightness(v) }
    public func setVolume(_ v: Double, muted: Bool) { streamer?.setVolume(v, muted: muted) }
    /// Asked for the code shown on the receiver; return nil to cancel pairing.
    public var pairingCode: ((String) async -> String?)?
    /// BSD name of the Thunderbolt Bridge interface; nil = unpinned (development).
    public var interfaceName: String? = "bridge0"
    /// Send the Mac's system audio to the receiver (it keeps playing on the Mac as well).
    public var sendAudio = true

    /// Reconnect automatically after a dropped session (PROTOCOL.md §8 backoff), and across sleep/wake.
    public var autoReconnect = true
    private var lastTarget: (endpoint: NWEndpoint, videoPort: UInt16, audioPort: UInt16, label: String)?
    private var reconnectAttempt = 0
    private var sleeping = false
    private var observers: [NSObjectProtocol] = []

    // MARK: keyboard and mouse from the receiver (PROTOCOL.md §5.5)
    /// The user's switch (default on). Injection also needs the Accessibility permission.
    public var allowRemoteInput: Bool {
        get { UserDefaults.standard.object(forKey: "allowRemoteInput") as? Bool ?? true }
        set { UserDefaults.standard.set(newValue, forKey: "allowRemoteInput"); refreshInput() }
    }
    /// The receiver offers input (capability in `hello_ack`) for the running session.
    public private(set) var receiverOffersInput = false
    /// The receiver is forwarding its keyboard and mouse right now.
    public private(set) var remoteInputActive = false
    public var onInput: (() -> Void)?
    private var injector: InputInjector?
    private var inputTimer: Timer?

    /// Why input is not injected, or nil when it is.
    public var inputBlockedReason: String? {
        if !allowRemoteInput { return "disabled" }
        if !InputInjector.trusted { return "accessibility" }
        return nil
    }

    /// Tells the receiver whether it may send input; re-run when the switch or the permission changes.
    private func refreshInput() {
        guard let inj = injector, let st = streamer, receiverOffersInput else { onInput?(); return }
        let why = inputBlockedReason
        inj.setEnabled(why == nil)
        st.session.control.send(InputState(on: why == nil, why: why ?? "", rel: true))
        onInput?()
    }

    private func startInput(display vd: VirtualDisplay, streamer st: Streamer, offered: Bool) {
        receiverOffersInput = offered
        remoteInputActive = false
        guard offered else { onInput?(); return }
        let inj = InputInjector(displayID: vd.displayID)
        inj.onActive = { [weak self] on in Task { @MainActor in self?.remoteInputActive = on; self?.onInput?() } }
        injector = inj
        st.onInput = { [weak inj] type, json in inj?.handle(type: type, json: json) }
        refreshInput()
        // Accessibility trust changes without a notification: look again every two seconds.
        inputTimer?.invalidate()
        var lastTrusted = InputInjector.trusted
        inputTimer = Timer.scheduledTimer(withTimeInterval: 2, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated {
                guard InputInjector.trusted != lastTrusted else { return }
                lastTrusted = InputInjector.trusted
                self?.refreshInput()
            }
        }
    }

    private func stopInput() {
        inputTimer?.invalidate(); inputTimer = nil
        injector?.setEnabled(false)
        injector = nil
        receiverOffersInput = false
        remoteInputActive = false
        onInput?()
    }

    private var display: VirtualDisplay?
    private var streamer: Streamer?
    private var capture: ScreenCapture?
    private var generation = 0

    public init() {
        let nc = NSWorkspace.shared.notificationCenter
        observers.append(nc.addObserver(forName: NSWorkspace.willSleepNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.willSleep() }
        })
        observers.append(nc.addObserver(forName: NSWorkspace.didWakeNotification, object: nil, queue: .main) { [weak self] _ in
            MainActor.assumeIsolated { self?.didWake() }
        })
    }

    /// Backoff per PROTOCOL.md §8: 0.25 s, 0.5 s, 1 s, then 2 s.
    static func backoff(_ attempt: Int) -> Double { [0.25, 0.5, 1.0][safe: attempt] ?? 2.0 }

    private func willSleep() {
        guard isActive else { return }
        sleeping = true
        generation += 1
        Task { await teardown(); state = .idle }     // keeps lastTarget for wake
    }

    private func didWake() {
        guard sleeping else { return }
        sleeping = false
        scheduleReconnect(after: 2.0)                 // give the Thunderbolt link time to come back
    }

    private func scheduleReconnect(after delay: Double? = nil) {
        guard autoReconnect, let t = lastTarget else { return }
        let d = delay ?? Self.backoff(reconnectAttempt)
        reconnectAttempt += 1
        let gen = generation
        state = .connecting("\(t.label) (reconnecting)")
        Task { @MainActor in
            try? await Task.sleep(nanoseconds: UInt64(d * 1e9))
            guard gen == generation, lastTarget != nil else { return }
            await connect(to: t.endpoint, videoPort: t.videoPort, audioPort: t.audioPort, label: t.label, isReconnect: true)
        }
    }

    /// The virtual display's NSScreen while streaming (e.g. to place windows on it).
    public var displayScreen: NSScreen? { display?.screen }

    public var isActive: Bool {
        switch state { case .connecting, .pairing, .streaming, .filesOnly: return true; default: return false }
    }

    func resolvedInterface() async -> NWInterface? {
        guard let n = interfaceName, !n.isEmpty else { return nil }
        return await PLNet.interface(named: n)
    }

    public func connect(to endpoint: NWEndpoint, videoPort: UInt16, audioPort: UInt16? = nil, label: String) async {
        reconnectAttempt = 0
        await connect(to: endpoint, videoPort: videoPort, audioPort: audioPort ?? videoPort + 1, label: label, isReconnect: false)
    }

    private func connect(to endpoint: NWEndpoint, videoPort: UInt16, audioPort: UInt16, label: String, isReconnect: Bool) async {
        guard isReconnect || !isActive else { return }
        lastTarget = (endpoint, videoPort, audioPort, label)
        generation += 1
        let gen = generation
        // Without the permission every attempt fails and makes macOS ask again: stop until the user fixed it.
        if Bundle.main.bundleIdentifier != nil, !PrivacyPermission.screenRecordingAllowed {
            lastTarget = nil
            state = .failed("Screen Recording is not allowed for this copy of Panelin5K. Open Settings… and click Allow.")
            return
        }
        if !isReconnect { state = .connecting(label) }
        do {
            let iface = await resolvedInterface()
            let session = try await SenderSession.connect(to: endpoint, interface: iface, identity: SenderIdentity(files: FilesSettings.enabled)) { [weak self] name in
                guard let self else { return nil }
                await MainActor.run { self.state = .pairing(name) }
                let code = await self.pairingCode?(name)
                await MainActor.run { if gen == self.generation { self.state = .connecting(name) } }
                return code
            }
            guard gen == generation else { session.control.close(); return }
            let info = session.info
            receiverID = info.receiverID
            // the virtual display runs at the receiver panel's measured refresh (e.g. 59.98 Hz), remembered from
            // an earlier session; `hello_ack` only has whole hertz. At 60.00 Hz against a 59.98 Hz panel the frames slip
            // a whole refresh every ~50 s and the latency sweeps by 16.7 ms. `virtualRefreshHz` overrides it (tests).
            let refreshKey = "refresh.\(info.receiverID)"
            let d = UserDefaults.standard
            let remembered = d.double(forKey: refreshKey)
            let wantHz = d.double(forKey: "virtualRefreshHz") > 0 ? d.double(forKey: "virtualRefreshHz")
                : abs(remembered - Double(info.display.hz)) < 0.5 ? remembered : Double(info.display.hz)
            let vd = try await VirtualDisplay.create(name: info.receiverName, pixelWidth: info.display.w, pixelHeight: info.display.h,
                                                     refreshRate: wantHz, ppi: Double(info.display.ppi),
                                                     serial: VirtualDisplay.stableSerial(for: info.receiverID),
                                                     preferred: UserDefaults.standard.string(forKey: "mode.\(info.receiverID)"))
            display = vd
            let st = try await Streamer.start(session: session, interface: iface, videoPort: videoPort,
                                              audioPort: sendAudio ? audioPort : nil)
            streamer = st
            startFiles(session, iface: iface?.name)
            startInput(display: vd, streamer: st, offered: info.caps.contains("input"))
            if let e = SenderExtensions.make?(), let link = st.link {
                st.ext = e
                e.sessionStarted(link)
            }
            let pacing = st.pacingEnabled
            SenderLog.write("session started with \(label) (pacing \(pacing ? "on" : "off")); virtual display \(String(format: "%.3f", wantHz)) Hz requested, \(String(format: "%.3f", vd.currentRefreshHz)) Hz in use")
            SenderDebug.logEnvironment(receiver: label, detail: "pacing \(pacing ? "on" : "off"), virtual display \(String(format: "%.3f", vd.currentRefreshHz)) Hz in use (\(String(format: "%.3f", wantHz)) requested), announced \(info.display.w)x\(info.display.h) @ \(info.display.hz) Hz, caps \(info.caps.joined(separator: ","))")
            st.onStats = { [weak self] s in
                if s.sent > 0 || !s.latencyMs.isEmpty { SenderLog.debug("sec: \(s.debugLine)") }
                // One line per active second in ~/Library/Logs/Panelin5K/sender.log, for A/B runs.
                if s.sent > 0 { SenderLog.write("stats [pacing \(pacing ? "on" : "off")]: \(s.summary)") }
                // Remember the panel's measured refresh for the next session (only near the announced rate).
                if s.refreshHz.isFinite, abs(s.refreshHz - Double(info.display.hz)) < 0.5,
                   abs(UserDefaults.standard.double(forKey: refreshKey) - s.refreshHz) > 0.0005 {
                    UserDefaults.standard.set((s.refreshHz * 1000).rounded() / 1000, forKey: refreshKey)
                }
                Task { @MainActor in self?.onStats?(s) }
            }
            st.onBrightness = { [weak self] v in Task { @MainActor in self?.onBrightness?(v) } }
            st.onVolume = { [weak self] v, m in Task { @MainActor in self?.onVolume?(v, m) } }
            st.onEnd = { [weak self] reason in Task { @MainActor in self?.ended(reason, gen: gen) } }
            let cap = ScreenCapture { [weak st] f in st?.submit(f) }
            if st.hasAudio { cap.captureAudio = true; cap.onAudio = { [weak st] sb in st?.submitAudio(sb) } }
            cap.onStop = { [weak self] e in Task { @MainActor in self?.ended("capture stopped: \(e.localizedDescription)", gen: gen) } }
            try await cap.start(displayID: vd.displayID, width: info.display.w, height: info.display.h)
            capture = cap
            st.setTrustDirtyRects(vd.backingMatchesPanel)
            if let a = arrangement { vd.arrange(a) }
            onDisplay?()
            guard gen == generation else { await teardown(); return }
            reconnectAttempt = 0
            state = .streaming(receiver: info.receiverName, w: info.display.w, h: info.display.h, hz: info.display.hz)
        } catch {
            guard gen == generation else { return }
            // Stopping the streamer reports "sender stopped"; a new generation keeps that from replacing the error
            // with .idle (which made auto-connect retry at once, forever).
            generation += 1
            let mine = generation
            await teardown()
            guard mine == generation else { return }
            let msg = "\(error)"
            SenderLog.write("connect to \(label) failed: \(msg)")
            // Pairing problems need the user; everything else is retried while reconnecting.
            let receiverOff = msg.contains("receiving is turned off")
            if isReconnect && !receiverOff && !msg.contains("pairing") && !msg.contains("authentication") { scheduleReconnect(); return }
            if receiverOff { lastTarget = nil; state = .failed("Receiving is turned off on the iMac. Turn it on there, then click Connect."); return }
            lastTarget = isReconnect ? lastTarget : nil
            state = .failed(msg)
        }
    }

    public func disconnect() async {
        lastTarget = nil
        reconnectAttempt = 0
        generation += 1
        await teardown()
        state = .idle
    }

    private func ended(_ reason: String, gen: Int) {
        SenderLog.write("session ended: \(reason)")
        SenderLog.debug("=== session ended: \(reason)")
        guard gen == generation else { return }
        generation += 1
        Task {
            await teardown()
            if reason == "sender stopped" { state = .idle; return }
            if reason.hasPrefix(Streamer.byePrefix) {          // the iMac ended it on purpose: respect that
                lastTarget = nil
                state = .failed("The iMac ended the session (\(reason.dropFirst(Streamer.byePrefix.count))). Click Connect to reconnect.")
                return
            }
            if autoReconnect && lastTarget != nil { scheduleReconnect() } else { state = .failed(reason) }
        }
    }

    private func teardown() async {
        stopFiles()
        filesOnlyControl?.close(); filesOnlyControl = nil
        stopInput()
        streamer?.ext?.sessionEnded()
        if let c = capture { await c.stop() }
        capture = nil
        streamer?.stop()
        streamer = nil
        display = nil          // releasing the CGVirtualDisplay removes it
    }
}

extension Array {
    subscript(safe i: Int) -> Element? { indices.contains(i) ? self[i] : nil }
}

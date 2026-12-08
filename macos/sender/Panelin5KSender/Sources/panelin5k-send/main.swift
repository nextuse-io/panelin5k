// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// panelin5k-send — Panelin5K macOS sender, command-line form.
//
//   panelin5k-send [--discover | --host <addr> [--port 47800] [--vport 47801]] [--interface bridge0]
//             [--seconds N] [--workload none|typing|scroll|video|mixed] [--pair-code-file PATH]
//             [--no-files] [--files-root PATH] [--files-only] [--no-files-listen]
//
// File exchange: with the receiver's `files` capability the drop folder (default ~/Desktop/Panelin5K Drop,
// or --files-root) is exchanged with the receiver's. --files-only runs a session for files alone: no virtual
// display, no video, the receiver stays out of full screen. --no-files turns the exchange off.
//
// Creates a virtual display matching the receiver, captures it and streams it. Prints one stats
// line per second. With --workload it draws synthetic content on the virtual display so the
// pipeline can be exercised without a user (see macos/tools/mock-receiver for a test receiver).
// Needs Screen Recording permission for the terminal app.
import AppKit
import Network
import Panelin5KProtocol
import Panelin5KSenderCore
import QuartzCore

struct Args {
    var discover = false
    var host: String?
    var port: UInt16 = PL.portControl
    var vport: UInt16?
    var interface: String?
    var seconds: Double = 0
    var workload = "none"
    var pairCodeFile: String?
    var keepTrying = false
    var noAudio = false
    var noFiles = false
    var filesOnly = false
    var noFilesListen = false
    var filesRoot: String?
    var mode: String?          // retina | space1 | space2 | native
    var arrange: String?       // right | left | above | below | mirror
    init() {
        var it = CommandLine.arguments.dropFirst().makeIterator()
        while let a = it.next() {
            func v() -> String { guard let x = it.next() else { fatalError("missing value for \(a)") }; return x }
            switch a {
            case "--discover": discover = true
            case "--host": host = v()
            case "--port": port = UInt16(v())!
            case "--vport": vport = UInt16(v())!
            case "--interface": interface = v()
            case "--seconds": seconds = Double(v())!
            case "--workload": workload = v()
            case "--pair-code-file": pairCodeFile = v()
            case "--keep-trying": keepTrying = true
            case "--no-audio": noAudio = true
            case "--no-files": noFiles = true
            case "--files-only": filesOnly = true
            case "--files-root": filesRoot = v()
            case "--no-files-listen": noFilesListen = true
            case "--mode": mode = v()
            case "--arrange": arrange = v()
            case "-h", "--help": print("see Sources/panelin5k-send/main.swift header"); exit(0)
            default: fatalError("unknown option \(a)")
            }
        }
        if !discover && host == nil { discover = true }
    }
}

let args = Args()
func log(_ s: String) { FileHandle.standardError.write(("[panelin5k-send] " + s + "\n").data(using: .utf8)!) }

/// Reads the pairing code: from --pair-code-file (polled, for automated tests) or stdin.
func askPairingCode(_ receiver: String) async -> String? {
    if let f = args.pairCodeFile {
        log("pairing with \(receiver): waiting for code in \(f)")
        for _ in 0..<300 {
            if let s = try? String(contentsOfFile: f, encoding: .utf8), s.filter(\.isNumber).count == 6 { return s }
            try? await Task.sleep(nanoseconds: 100_000_000)
        }
        return nil
    }
    log("pairing with \(receiver): type the 6-digit code shown on the receiver and press Return")
    return await Task.detached { readLine() }.value
}

// MARK: synthetic workloads

@MainActor final class Workload {
    let window: NSWindow
    let scroll = CALayer(), video = CALayer(), typing = CATextLayer()
    var frames: [CGImage] = []
    var tick = 0
    var typed = ""
    let kind: String
    var timer: Timer?

    init(on screen: NSScreen, kind: String) {
        self.kind = kind
        window = NSWindow(contentRect: screen.frame, styleMask: .borderless, backing: .buffered, defer: false, screen: screen)
        window.setFrame(screen.frame, display: true)
        window.isReleasedWhenClosed = false
        let view = NSView(frame: NSRect(origin: .zero, size: screen.frame.size))
        view.wantsLayer = true
        window.contentView = view
        window.orderFrontRegardless()
        let root = view.layer!
        root.backgroundColor = CGColor(gray: 1, alpha: 1)
        let size = screen.frame.size, scale = screen.backingScaleFactor
        scroll.contents = Workload.textImage(width: Int(size.width * scale), height: Int(size.height * scale * 2))
        scroll.contentsScale = scale
        scroll.anchorPoint = .zero
        scroll.frame = CGRect(x: 0, y: 0, width: size.width, height: size.height * 2)
        root.addSublayer(scroll)
        typing.contentsScale = scale; typing.fontSize = 16; typing.isWrapped = true
        typing.foregroundColor = CGColor(gray: 0, alpha: 1); typing.backgroundColor = CGColor(gray: 1, alpha: 1)
        typing.frame = CGRect(x: 100, y: size.height - 300, width: 1200, height: 200)
        root.addSublayer(typing)
        video.contentsScale = scale
        video.frame = CGRect(x: 1400, y: 200, width: 960, height: 540)
        root.addSublayer(video)
        if kind == "video" || kind == "mixed" { frames = Workload.noise(count: 8, w: 1920, h: 1080) }
        typing.isHidden = kind != "typing"
        video.isHidden = !(kind == "video" || kind == "mixed")
        let t = Timer(timeInterval: 1.0 / 60.0, repeats: true) { [weak self] _ in MainActor.assumeIsolated { self?.step() } }
        RunLoop.main.add(t, forMode: .common)
        timer = t
    }

    func step() {
        tick += 1
        CATransaction.begin(); CATransaction.setDisableActions(true)
        if kind == "scroll" || kind == "mixed" {
            var y = scroll.frame.origin.y - 6
            if y < -scroll.frame.height / 2 { y = 0 }
            scroll.frame.origin.y = y
        }
        if !frames.isEmpty { video.contents = frames[tick % frames.count] }
        if kind == "typing" && tick % 6 == 0 { typed.append("abcdefghijklmnopqrstuvwxyz ".randomElement()!); typing.string = typed }
        CATransaction.commit()
    }

    static func textImage(width: Int, height: Int) -> CGImage {
        let ctx = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
                            space: CGColorSpace(name: CGColorSpace.displayP3)!,
                            bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)!
        ctx.setFillColor(CGColor(gray: 0.95, alpha: 1)); ctx.fill(CGRect(x: 0, y: 0, width: width, height: height))
        var seed: UInt64 = 42
        func rnd() -> Int { seed = seed &* 6364136223846793005 &+ 1442695040888963407; return Int(seed >> 33) }
        let colors = [CGColor(red: 0.1, green: 0.1, blue: 0.1, alpha: 1), CGColor(red: 0.7, green: 0.1, blue: 0.4, alpha: 1),
                      CGColor(red: 0.1, green: 0.4, blue: 0.8, alpha: 1), CGColor(red: 0.2, green: 0.6, blue: 0.2, alpha: 1)]
        var y = 8
        while y < height - 20 {
            var x = 40 + rnd() % 200
            let end = width - 40 - rnd() % 1500
            ctx.setFillColor(colors[rnd() % 4])
            while x < end { let w = 6 + rnd() % 6; ctx.fill(CGRect(x: x, y: y, width: w, height: 15)); x += w + 2 + (rnd() % 7 == 0 ? 14 : 0) }
            y += 24
        }
        return ctx.makeImage()!
    }

    static func noise(count: Int, w: Int, h: Int) -> [CGImage] {
        var seed: UInt64 = 7
        return (0..<count).map { _ in
            var px = [UInt8](repeating: 255, count: w * h * 4)
            for i in stride(from: 0, to: px.count, by: 4) {
                seed = seed &* 6364136223846793005 &+ 1442695040888963407
                let v = seed >> 24
                px[i] = UInt8(truncatingIfNeeded: v); px[i + 1] = UInt8(truncatingIfNeeded: v >> 8); px[i + 2] = UInt8(truncatingIfNeeded: v >> 16)
            }
            return CGImage(width: w, height: h, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: w * 4,
                           space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipLast.rawValue),
                           provider: CGDataProvider(data: Data(px) as CFData)!, decode: nil, shouldInterpolate: false, intent: .defaultIntent)!
        }
    }
}

// MARK: main

let app = NSApplication.shared
app.setActivationPolicy(.accessory)

let controller = MainActor.assumeIsolated { SenderController() }

@MainActor func run() async {
    controller.interfaceName = args.interface
    controller.pairingCode = askPairingCode
    controller.onStats = { s in log(s.summary) }
    var workload: Workload?
    controller.onState = { st in
        log("state: \(st)")
        if case .streaming = st {
            let opts = controller.displayOptions
            log("display modes: " + opts.map(\.label).joined(separator: " | "))
            if let m = args.mode {
                let pick: DisplayModeOption? = {
                    switch m {
                    case "retina": return opts.first { $0.kind == .retina }
                    case "space1": return opts.filter { $0.kind == .moreSpace }.first
                    case "space2": return opts.filter { $0.kind == .moreSpace }.last
                    case "native": return opts.first { $0.kind == .native }
                    default: return nil
                    }
                }()
                if let pick, controller.currentMode != pick { controller.selectMode(pick); log("selected mode: \(pick.label)") }
            }
            if let a = args.arrange.flatMap(DisplayArrangement.init(rawValue:)) { controller.setArrangement(a); log("arranged: \(a.label)") }
        }
        if case .streaming = st, args.workload != "none", workload == nil {
            Task { @MainActor in
                for _ in 0..<40 where controller.displayScreen == nil { try? await Task.sleep(nanoseconds: 50_000_000) }
                if let scr = controller.displayScreen { workload = Workload(on: scr, kind: args.workload) }
            }
        }
        if case .failed(let m) = st, !args.keepTrying { log("error: \(m)"); exit(1) }
    }

    let iface: NWInterface? = args.interface == nil ? nil : await PLNet.interface(named: args.interface!)
    if let name = args.interface, iface == nil { log("interface \(name) not found; continuing unpinned"); controller.interfaceName = nil }
    var endpoint: NWEndpoint
    var vport = args.vport ?? PL.portVideo
    if let host = args.host {
        endpoint = .hostPort(host: NWEndpoint.Host(host), port: NWEndpoint.Port(rawValue: args.port)!)
    } else {
        log("browsing for \(PL.mdnsService)…")
        let found = await Discovery.browse(interface: iface)
        guard let r = found.first(where: { !$0.busy }) ?? found.first else { log("no receiver found"); exit(2) }
        log("found receiver \(r.name)")
        endpoint = r.endpoint
        if args.vport == nil { vport = r.videoPort }
    }
    controller.sendAudio = !args.noAudio
    if let r = args.filesRoot { FilesSettings.folderOverride = URL(fileURLWithPath: (r as NSString).expandingTildeInPath) }
    if args.noFiles { FilesSettings.enabled = false }
    if args.noFilesListen { FilesSettings.listenDisabled = true }
    controller.onFilesReceived = { peer, urls in log("files: \(peer) sent \(urls.map(\.lastPathComponent).joined(separator: ", "))") }
    controller.onFiles = {
        if let s = controller.filesStatus, s.sending != nil || s.receiving != nil {
            log("files: " + [s.sending.map { "↑ \($0.files) file(s) \($0.percent)%" }, s.receiving.map { "↓ \($0.files) file(s) \($0.percent)%" }].compactMap { $0 }.joined(separator: " · "))
        }
    }
    if args.filesOnly {
        await controller.connectFilesOnly(to: endpoint, label: args.host ?? "receiver")
        if args.seconds > 0 {
            try? await Task.sleep(nanoseconds: UInt64(args.seconds * 1e9))
            await controller.disconnect()
            try? await Task.sleep(nanoseconds: 300_000_000)
            log("done"); exit(0)
        }
        return
    }
    await controller.connect(to: endpoint, videoPort: vport, audioPort: vport + 1, label: args.host ?? "receiver")
    if args.seconds > 0 {
        try? await Task.sleep(nanoseconds: UInt64(args.seconds * 1e9))
        await controller.disconnect()
        try? await Task.sleep(nanoseconds: 300_000_000)
        log("done")
        exit(0)
    }
}

signal(SIGINT, SIG_IGN)
let sigint = DispatchSource.makeSignalSource(signal: SIGINT, queue: .main)
sigint.setEventHandler { log("interrupted"); exit(130) }
sigint.resume()

Task { @MainActor in await run() }
app.run()

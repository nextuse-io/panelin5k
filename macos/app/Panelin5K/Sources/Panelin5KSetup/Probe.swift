// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Fills a SetupSnapshot from the real Mac. Some probes start small tools (networksetup, ifconfig),
// so call `snapshot` off the main thread. Tests build snapshots by hand instead (SetupPlan is pure).
import ApplicationServices
import CoreGraphics
import Foundation
import Panelin5KSenderCore
import ServiceManagement

public protocol SetupProbe: Sendable {
    func snapshot(peersFound: Bool, everConnected: Bool) -> SetupSnapshot
}

public struct SystemProbe: SetupProbe {
    public let bundle: URL
    public let interface: String
    public init(bundle: URL = Bundle.main.bundleURL, interface: String = "bridge0") { self.bundle = bundle; self.interface = interface }

    public func snapshot(peersFound: Bool, everConnected: Bool) -> SetupSnapshot {
        var s = SetupSnapshot()
        s.osMajor = ProcessInfo.processInfo.operatingSystemVersion.majorVersion
        s.outsideApplications = Self.outsideApplications(bundle.path)
        s.bridge = Bridge.probe(device: interface).status
        s.accessoriesApply = AccessoryCheck.appliesToThisMac
        s.accessories = AccessoryCheck.current(bridge: interface)
        s.screenRecording = CGPreflightScreenCaptureAccess()
        s.accessibility = AXIsProcessTrusted()
        s.extra = SetupPlan.addOn?.probe(bundle: bundle) ?? [:]
        s.loginItem = Self.loginItem()
        s.filesEnabled = FilesSettings.enabled
        s.filesFolderReady = FilesSettings.folderExists
        s.peersFound = peersFound
        s.everConnected = everConnected
        return s
    }

    /// Running from the mounted .dmg or a translocated (quarantined, not moved) copy: permissions do not stick.
    public static func outsideApplications(_ path: String) -> Bool {
        path.hasPrefix("/Volumes/") || path.contains("/AppTranslocation/")
    }

    static func loginItem() -> LoginItemStatus {
        switch SMAppService.mainApp.status {
        case .enabled: return .enabled
        case .requiresApproval: return .requiresApproval
        default: return .off
        }
    }
}

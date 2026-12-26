// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// First-run setup: the steps per role and how a probe result (SetupSnapshot) maps to "done", "to do",
// "waiting" or "not possible here". Pure logic; SystemProbe fills the snapshot on a real Mac, tests use fakes.
import Foundation
import Panelin5KSenderCore

public struct StepID: RawRepresentable, Hashable, Sendable {
    public let rawValue: String
    public init(rawValue: String) { self.rawValue = rawValue }
    public static let role = StepID(rawValue: "role")
    public static let moveToApplications = StepID(rawValue: "moveToApplications")
    public static let accessories = StepID(rawValue: "accessories")
    public static let thunderboltBridge = StepID(rawValue: "thunderboltBridge")
    public static let screenRecording = StepID(rawValue: "screenRecording")
    public static let accessibility = StepID(rawValue: "accessibility")
    public static let localNetwork = StepID(rawValue: "localNetwork")
    public static let pairing = StepID(rawValue: "pairing")
    public static let loginItem = StepID(rawValue: "loginItem")
    public static let fileExchange = StepID(rawValue: "fileExchange")
}

/// Steps that a build adds to the guide (SetupPlan.addOn), shown before the connection steps. They are never required.
public protocol SetupAddOn: AnyObject, Sendable {
    func steps(for role: Role) -> [StepID]
    /// The state of every step; called off the main thread.
    func probe(bundle: URL) -> [StepID: StepState]
    func title(_ id: StepID) -> String
    func detail(_ st: StepStatus) -> String
    @MainActor func actionTitle(_ st: StepStatus) -> String?
    /// Runs the step's button; `done` takes a message for the user.
    @MainActor func perform(_ st: StepStatus, done: @escaping @MainActor (String?) -> Void)
    /// The app started.
    @MainActor func launched()

    // Complete removal (Removal.swift). All optional: the defaults below add nothing.
    /// More app names of this build, removed with the app.
    var appNames: [String] { get }
    /// What the build put on this Mac that is still there, described for the list shown before removing.
    func leftovers() -> [String]
    /// Work the running app must do itself first (a system extension only lets the app that installed it remove it).
    /// `done` gets a warning for the report, or nil.
    @MainActor func removeOwn(done: @escaping @MainActor (String?) -> Void)
    /// Commands that remove the rest as root; they run in the removal's one password prompt.
    func removalCommands() -> [[String]]
    /// What the removal leaves on purpose (shown to the user), for example an activated licence.
    var keptOnRemoval: [String] { get }
}

public extension SetupAddOn {
    var appNames: [String] { [] }
    func leftovers() -> [String] { [] }
    @MainActor func removeOwn(done: @escaping @MainActor (String?) -> Void) { done(nil) }
    func removalCommands() -> [[String]] { [] }
    var keptOnRemoval: [String] { [] }
}

public enum StepState: Equatable, Sendable {
    case done
    /// Needs the user (or one click).
    case todo
    /// Offered but not needed for the picture.
    case optional
    /// Cannot tell yet, typically until the cable is connected.
    case waiting
    /// Not possible on this Mac or in this build; the reason is shown.
    case unavailable(String)
}

public enum LoginItemStatus: Equatable, Sendable { case enabled, requiresApproval, off }

/// Everything the steps look at, gathered at once (off the main thread: some probes run small tools).
public struct SetupSnapshot: Equatable, Sendable {
    public var osMajor = 14
    public var outsideApplications = false
    public var accessories: AccessoryState = .unknown
    /// False on Macs without "Allow accessories to connect" (not laptops): the step is then left out.
    public var accessoriesApply = true
    public var bridge: BridgeStatus = .inactive
    public var screenRecording = false
    public var accessibility = false
    /// State of the add-on's steps.
    public var extra: [StepID: StepState] = [:]
    public var loginItem: LoginItemStatus = .off
    /// File exchange: the "File exchange" switch, and whether the drop folder exists yet.
    public var filesEnabled = true
    public var filesFolderReady = false
    /// Sender: a receiver shows up on the cable. Receiver: a sender connected at least once.
    public var peersFound = false
    public var everConnected = false
    public init() {}
}

public struct StepStatus: Equatable, Sendable, Identifiable {
    public let id: StepID
    public let state: StepState
    /// Required steps that are `.todo` open the setup window at launch and show "Fix" in Settings.
    public let required: Bool
    public var needsAttention: Bool { required && state == .todo }
}

public enum SetupPlan {
    /// Set before the app starts.
    nonisolated(unsafe) public static var addOn: SetupAddOn?

    public static func steps(for role: Role) -> [StepID] {
        let extra = addOn?.steps(for: role) ?? []
        switch role {
        case .sender:
            return [.role, .moveToApplications, .accessories, .thunderboltBridge, .screenRecording, .accessibility]
                + extra + [.localNetwork, .pairing, .fileExchange, .loginItem]
        case .receiver:
            // The connection steps come last: the receiver only starts listening there (SetupPlan.receiverListensFrom),
            // so a sender that is already running cannot take the screen with its pairing code in the middle of setup.
            return [.role, .moveToApplications, .accessories, .thunderboltBridge, .accessibility] + extra + [.fileExchange, .loginItem, .localNetwork, .pairing]
        }
    }

    /// The steps for `role` (only the role step while none is chosen) with their state.
    public static func evaluate(role: Role?, _ s: SetupSnapshot) -> [StepStatus] {
        guard let role, role.isSupported(osMajor: s.osMajor) else {
            return [StepStatus(id: .role, state: .todo, required: true)]
        }
        return steps(for: role).filter { $0 != .accessories || s.accessoriesApply }.map { status($0, role: role, s) }
    }

    /// The guide's forward button: "Skip" only while a required step is still to do; everything else (done, waiting,
    /// optional, not possible here, and the role page) moves on with "Continue".
    public static func forwardTitle(_ st: StepStatus) -> String {
        st.id != .role && st.required && st.state == .todo ? "Skip" : "Continue"
    }

    /// The first guide step at which a receiver starts listening for senders during first setup.
    public static let receiverListensFrom: StepID = .localNetwork

    /// Where the guide reopens after a relaunch: the saved step, or the one after it when the saved step is done now
    /// (Screen Recording only counts after Quit & Reopen, and the next step's Settings pane may already be open).
    public static func resumePage(_ pages: [StepStatus], savedStep: String) -> Int {
        guard let i = pages.firstIndex(where: { $0.id.rawValue == savedStep }) else { return 0 }
        return pages[i].state == .done && i + 1 < pages.count ? i + 1 : i
    }

    /// True when something essential is missing: the app then opens the setup window by itself.
    public static func needsAttention(role: Role?, _ s: SetupSnapshot) -> Bool {
        evaluate(role: role, s).contains { $0.needsAttention }
    }

    static func status(_ id: StepID, role: Role, _ s: SetupSnapshot) -> StepStatus {
        switch id {
        case .role:
            return StepStatus(id: id, state: .done, required: true)
        case .moveToApplications:
            return StepStatus(id: id, state: s.outsideApplications ? .todo : .done, required: true)
        case .accessories:
            let st: StepState
            switch s.accessories {
            case .allowed: st = .done
            case .blocked: st = .todo
            case .unknown: st = s.bridge == .active ? .done : .waiting
            }
            return StepStatus(id: id, state: st, required: true)
        case .thunderboltBridge:
            let st: StepState
            switch s.bridge {
            case .active: st = .done
            case .inactive: st = .waiting
            case .serviceMissing, .serviceDisabled, .ipv6Off: st = .todo
            case .noHardware: st = .unavailable("This Mac has no Thunderbolt Bridge (no Thunderbolt 3 or later port).")
            }
            return StepStatus(id: id, state: st, required: true)
        case .screenRecording:
            return StepStatus(id: id, state: s.screenRecording ? .done : .todo, required: true)
        case .accessibility:
            return StepStatus(id: id, state: s.accessibility ? .done : .optional, required: false)
        case .localNetwork:
            return StepStatus(id: id, state: s.peersFound || s.everConnected ? .done : .waiting, required: false)
        case .pairing:
            return StepStatus(id: id, state: s.everConnected ? .done : .waiting, required: false)
        case .fileExchange:
            // Never required: the picture works without it. Done once it is on and the folder exists.
            return StepStatus(id: id, state: s.filesEnabled && s.filesFolderReady ? .done : .optional, required: false)
        case .loginItem:
            let st: StepState
            switch s.loginItem {
            case .enabled: st = .done
            case .requiresApproval: st = .todo
            case .off: st = .optional
            }
            return StepStatus(id: id, state: st, required: false)
        default:
            return StepStatus(id: id, state: s.extra[id] ?? .waiting, required: false)
        }
    }
}

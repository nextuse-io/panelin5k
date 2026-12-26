// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
import Panelin5KSenderCore
@testable import Panelin5KSetup
import XCTest

final class SetupPlanTests: XCTestCase {
    private func ready() -> SetupSnapshot {
        var s = SetupSnapshot()
        s.osMajor = 14; s.accessories = .allowed; s.bridge = .active; s.screenRecording = true
        return s
    }
    private func state(_ id: StepID, _ role: Role, _ s: SetupSnapshot) -> StepState? {
        SetupPlan.evaluate(role: role, s).first { $0.id == id }?.state
    }

    func testNoRoleAsksOnlyForTheRole() {
        let steps = SetupPlan.evaluate(role: nil, ready())
        XCTAssertEqual(steps.map(\.id), [.role])
        XCTAssertTrue(SetupPlan.needsAttention(role: nil, ready()))
    }

    func testSenderNeedsMacOS14() {
        var s = ready(); s.osMajor = 13
        XCTAssertFalse(Role.sender.isSupported(osMajor: 13))
        XCTAssertTrue(Role.receiver.isSupported(osMajor: 13))
        XCTAssertEqual(SetupPlan.evaluate(role: .sender, s).map(\.id), [.role])
        XCTAssertFalse(SetupPlan.needsAttention(role: .receiver, s))
    }

    func testRoleDecidesTheSteps() {
        let tx = SetupPlan.steps(for: .sender), rx = SetupPlan.steps(for: .receiver)
        XCTAssertTrue(tx.contains(.screenRecording) && tx.contains(.accessibility))
        XCTAssertTrue(!rx.contains(.screenRecording) && rx.contains(.accessibility), "the receiver's tap needs Accessibility for the shortcuts")
        // the receiver's connection steps are last, so pairing cannot take the screen in the middle of setup
        XCTAssertEqual(Array(rx.suffix(2)), [SetupPlan.receiverListensFrom, .pairing])
    }

    func testEssentialsOpenTheGuide() {
        XCTAssertFalse(SetupPlan.needsAttention(role: .sender, ready()))
        var s = ready(); s.screenRecording = false
        XCTAssertTrue(SetupPlan.needsAttention(role: .sender, s))
        XCTAssertFalse(SetupPlan.needsAttention(role: .receiver, s), "the receiver does not record the screen")
        s = ready(); s.outsideApplications = true
        XCTAssertTrue(SetupPlan.needsAttention(role: .receiver, s))
        s = ready(); s.bridge = .serviceDisabled
        XCTAssertTrue(SetupPlan.needsAttention(role: .receiver, s))
        s = ready(); s.accessories = .blocked(port: "Port-USB-C@1"); s.bridge = .inactive
        XCTAssertTrue(SetupPlan.needsAttention(role: .sender, s))
    }

    func testAccessoriesStepIsHiddenOnDesktops() {
        var s = ready(); s.accessoriesApply = false; s.accessories = .blocked(port: "Port-USB-C@1"); s.bridge = .inactive
        XCTAssertFalse(SetupPlan.evaluate(role: .sender, s).contains { $0.id == .accessories })
        XCTAssertFalse(SetupPlan.evaluate(role: .receiver, s).contains { $0.id == .accessories })
        s.accessoriesApply = true
        XCTAssertTrue(SetupPlan.evaluate(role: .sender, s).contains { $0.id == .accessories })
    }

    func testNoCableIsWaitingNotAnError() {
        var s = ready(); s.accessories = .unknown; s.bridge = .inactive
        XCTAssertEqual(state(.accessories, .sender, s), .waiting)
        XCTAssertEqual(state(.thunderboltBridge, .sender, s), .waiting)
        XCTAssertFalse(SetupPlan.needsAttention(role: .sender, s), "a Mac starting without the cable must not nag")
        s.bridge = .active
        XCTAssertEqual(state(.accessories, .sender, s), .done, "an Intel Mac has no accessory prompt; a live bridge proves it")
    }

    func testFileExchangeStepIsOptionalForBothRoles() {
        XCTAssertTrue(SetupPlan.steps(for: .sender).contains(.fileExchange))
        XCTAssertTrue(SetupPlan.steps(for: .receiver).contains(.fileExchange), "the macOS receiver exchanges files too")
        var s = ready(); s.filesEnabled = true; s.filesFolderReady = false
        for role in [Role.sender, .receiver] {
            XCTAssertEqual(state(.fileExchange, role, s), .optional)
            XCTAssertFalse(SetupPlan.needsAttention(role: role, s), "file exchange never opens the guide by itself")
        }
        s.filesFolderReady = true
        XCTAssertEqual(state(.fileExchange, .receiver, s), .done)
        s.filesEnabled = false
        XCTAssertEqual(state(.fileExchange, .receiver, s), .optional, "switched off: offered, not done")
    }

    func testOptionalStepsNeverNag() {
        var s = ready()
        s.accessibility = false; s.loginItem = .off
        XCTAssertEqual(state(.accessibility, .sender, s), .optional)
        XCTAssertFalse(SetupPlan.needsAttention(role: .sender, s))
    }

    func testPairingFollowsTheFirstConnection() {
        var s = ready()
        XCTAssertEqual(state(.pairing, .receiver, s), .waiting)
        s.everConnected = true
        XCTAssertEqual(state(.pairing, .receiver, s), .done)
        XCTAssertEqual(state(.localNetwork, .receiver, s), .done)
    }

    func testEveryStepHasText() {
        var s = ready(); s.bridge = .serviceMissing
        for role in Role.allCases {
            for st in SetupPlan.evaluate(role: role, s) {
                XCTAssertFalse(StepText.title(st.id, role: role).isEmpty)
                XCTAssertFalse(StepText.detail(st, role: role, s).isEmpty, "\(st.id)")
            }
        }
    }
}

private final class FakeAddOn: SetupAddOn {
    static let step = StepID(rawValue: "fake")
    func steps(for role: Role) -> [StepID] { role == .sender ? [Self.step] : [] }
    func probe(bundle: URL) -> [StepID: StepState] { [Self.step: .optional] }
    func title(_ id: StepID) -> String { "Fake" }
    func detail(_ st: StepStatus) -> String { "Detail" }
    @MainActor func actionTitle(_ st: StepStatus) -> String? { nil }
    @MainActor func perform(_ st: StepStatus, done: @escaping @MainActor (String?) -> Void) { done(nil) }
    @MainActor func launched() {}
}

final class AddOnTests: XCTestCase {
    func testAddOnStepsComeBeforeTheConnectionAndNeverNag() {
        SetupPlan.addOn = FakeAddOn()
        defer { SetupPlan.addOn = nil }
        var s = SetupSnapshot(); s.screenRecording = true; s.bridge = .active; s.accessories = .allowed
        s.extra = [FakeAddOn.step: .todo]
        let st = SetupPlan.evaluate(role: .sender, s), ids = st.map(\.id)
        XCTAssertEqual(ids.firstIndex(of: FakeAddOn.step)! + 1, ids.firstIndex(of: .localNetwork)!)
        XCTAssertFalse(SetupPlan.needsAttention(role: .sender, s))
        XCTAssertEqual(StepText.title(FakeAddOn.step, role: .sender), "Fake")
        XCTAssertFalse(SetupPlan.steps(for: .receiver).contains(FakeAddOn.step))
    }
}

final class BridgeTests: XCTestCase {
    let order = """
    An asterisk (*) denotes that a network service is disabled.
    (1) USB 10/100/1000 LAN
    (Hardware Port: USB 10/100/1000 LAN, Device: en7)

    (*) Thunderbolt Bridge
    (Hardware Port: Thunderbolt Bridge, Device: bridge0)

    (3) Wi-Fi
    (Hardware Port: Wi-Fi, Device: en0)
    """
    let ports = """
    Hardware Port: Wi-Fi
    Device: en0
    Ethernet Address: aa:bb:cc:dd:ee:ff

    Hardware Port: Thunderbolt Bridge
    Device: bridge0
    Ethernet Address: 02:00:00:00:00:00
    """

    func testParsesServiceAndPort() {
        XCTAssertEqual(Bridge.service(order, device: "bridge0"), Bridge.Service(name: "Thunderbolt Bridge", enabled: false))
        XCTAssertEqual(Bridge.service(order, device: "en0"), Bridge.Service(name: "Wi-Fi", enabled: true))
        XCTAssertNil(Bridge.service(order, device: "bridge1"))
        XCTAssertEqual(Bridge.hardwarePort(ports, device: "bridge0"), "Thunderbolt Bridge")
        XCTAssertNil(Bridge.hardwarePort(ports, device: "bridge1"))
        XCTAssertTrue(Bridge.ipv6Off("IP address: 169.254.1.2\nIPv6: Off\n"))
        XCTAssertFalse(Bridge.ipv6Off("IPv6: Automatic\nIPv6 IP address: none"))
    }

    func testClassifyAndRepair() {
        let on = Bridge.Service(name: "TB", enabled: true)
        XCTAssertEqual(Bridge.classify(hardwarePort: nil, service: nil, ipv6Off: false, linkActive: false), .noHardware)
        XCTAssertEqual(Bridge.classify(hardwarePort: "Thunderbolt Bridge", service: nil, ipv6Off: false, linkActive: false), .serviceMissing)
        XCTAssertEqual(Bridge.classify(hardwarePort: "x", service: .init(name: "TB", enabled: false), ipv6Off: false, linkActive: true), .serviceDisabled)
        XCTAssertEqual(Bridge.classify(hardwarePort: "x", service: on, ipv6Off: true, linkActive: true), .ipv6Off)
        XCTAssertEqual(Bridge.classify(hardwarePort: "x", service: on, ipv6Off: false, linkActive: true), .active)
        XCTAssertEqual(Bridge.classify(hardwarePort: "x", service: on, ipv6Off: false, linkActive: false), .inactive)

        let ns = "/usr/sbin/networksetup"
        XCTAssertEqual(Bridge.repairCommands(.serviceMissing, hardwarePort: "Thunderbolt Bridge", service: nil),
                       [[ns, "-createnetworkservice", "Thunderbolt Bridge", "Thunderbolt Bridge"], [ns, "-setv6automatic", "Thunderbolt Bridge"]])
        XCTAssertEqual(Bridge.repairCommands(.serviceDisabled, hardwarePort: "x", service: on).first, [ns, "-setnetworkserviceenabled", "TB", "on"])
        XCTAssertEqual(Bridge.repairCommands(.ipv6Off, hardwarePort: "x", service: on), [[ns, "-setv6automatic", "TB"]])
        XCTAssertEqual(Bridge.repairCommands(.active, hardwarePort: "x", service: on), [])
    }
}

final class AdminTests: XCTestCase {
    func testQuotingSurvivesHostileNames() {
        XCTAssertEqual(AdminScript.quote("it's"), "'it'\\''s'")
        let sh = AdminScript.shell([["/bin/echo", "a b", "c\"d"], ["/usr/bin/true"]])
        XCTAssertEqual(sh, "'/bin/echo' 'a b' 'c\"d' && '/usr/bin/true'")
        let script = AdminScript.appleScript(sh, prompt: "Panelin5K \"x\"")
        XCTAssertEqual(script, #"do shell script "'/bin/echo' 'a b' 'c\"d' && '/usr/bin/true'" with prompt "Panelin5K \"x\"" with administrator privileges"#)
    }

    func testShellRunsWhatItSays() throws {
        // The quoted command line, run by /bin/sh, must pass the exact arguments through.
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("p5k admin '\(UUID().uuidString)")
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/bin/sh")
        p.arguments = ["-c", AdminScript.shell([["/bin/mkdir", "-p", dir.path], ["/usr/bin/touch", dir.appendingPathComponent("ok").path]])]
        try p.run(); p.waitUntilExit()
        XCTAssertEqual(p.terminationStatus, 0)
        XCTAssertTrue(FileManager.default.fileExists(atPath: dir.appendingPathComponent("ok").path))
        try? FileManager.default.removeItem(at: dir)
    }

}

final class RoleStoreTests: XCTestCase {
    func testMigrationAndLegacyImport() {
        let name = "p5k-test-\(UUID().uuidString)", oldName = name + "-old"
        let d = UserDefaults(suiteName: name)!, old = UserDefaults(suiteName: oldName)!
        defer { d.removePersistentDomain(forName: name); old.removePersistentDomain(forName: oldName) }
        let store = RoleStore(defaults: d)
        XCTAssertNil(store.migratedRole())
        d.set(true, forKey: "onboardingDone")
        XCTAssertEqual(store.migratedRole(), .sender)
        store.role = .receiver
        XCTAssertEqual(store.migratedRole(), .receiver)

        old.set("ABC", forKey: "receiverID"); old.set("Studio", forKey: "name"); old.set("x", forKey: "unrelated")
        d.set("Kept", forKey: "name")
        store.importLegacyReceiverSettings(from: old)
        XCTAssertEqual(d.string(forKey: "receiverID"), "ABC")
        XCTAssertEqual(d.string(forKey: "name"), "Kept", "never overwrites")
        XCTAssertNil(d.string(forKey: "unrelated"))
        old.set("DEF", forKey: "receiverID"); d.removeObject(forKey: "receiverID")
        store.importLegacyReceiverSettings(from: old)
        XCTAssertNil(d.string(forKey: "receiverID"), "imports once")
    }
}

final class LegalTextTests: XCTestCase {
    func testBlocks() {
        let t = LegalText("# Title\n\nOne\ntwo\n- a\n  b\n- c\n\n```\nMIT\n\nx\ny\n```\nRequired Notice: A\nRequired Notice: B\n#no heading")
        XCTAssertEqual(t.blocks, [.heading(1, "Title"), .paragraph("One two"), .bullet("a b"), .bullet("c"), .quote("MIT"), .quote("x y"),
                                  .paragraph("Required Notice: A"), .paragraph("Required Notice: B"), .paragraph("#no heading")])
    }
    func testInlineKeepsOnlyWebLinks() {
        XCTAssertNil(LegalText.inline("[x](#anchor)").runs.first?.link)
        XCTAssertNotNil(LegalText.inline("<https://example.com>").runs.first?.link)
        XCTAssertEqual(String(LegalText.inline("**DRAFT** [TO DECIDE: x]").characters), "DRAFT [TO DECIDE: x]")
    }

    func testForwardButtonSaysSkipOnlyForUnfinishedRequiredSteps() {
        XCTAssertEqual(SetupPlan.forwardTitle(StepStatus(id: .screenRecording, state: .todo, required: true)), "Skip")
        XCTAssertEqual(SetupPlan.forwardTitle(StepStatus(id: .screenRecording, state: .done, required: true)), "Continue")
        XCTAssertEqual(SetupPlan.forwardTitle(StepStatus(id: .thunderboltBridge, state: .waiting, required: true)), "Continue")
        XCTAssertEqual(SetupPlan.forwardTitle(StepStatus(id: .thunderboltBridge, state: .unavailable("no port"), required: true)), "Continue")
        XCTAssertEqual(SetupPlan.forwardTitle(StepStatus(id: .accessibility, state: .optional, required: false)), "Continue")
        XCTAssertEqual(SetupPlan.forwardTitle(StepStatus(id: .loginItem, state: .todo, required: false)), "Continue")
        XCTAssertEqual(SetupPlan.forwardTitle(StepStatus(id: .role, state: .todo, required: true)), "Continue")
    }

    func testGuideResumesAfterTheStepThatIsDoneNow() {
        let pages = [StepStatus(id: .role, state: .done, required: true),
                     StepStatus(id: .thunderboltBridge, state: .done, required: true),
                     StepStatus(id: .screenRecording, state: .done, required: true),
                     StepStatus(id: .accessibility, state: .optional, required: false)]
        XCTAssertEqual(SetupPlan.resumePage(pages, savedStep: "screenRecording"), 3)
        XCTAssertEqual(SetupPlan.resumePage(pages, savedStep: "accessibility"), 3)
        XCTAssertEqual(SetupPlan.resumePage(pages, savedStep: "gone"), 0)
        var waiting = pages; waiting[2] = StepStatus(id: .screenRecording, state: .todo, required: true)
        XCTAssertEqual(SetupPlan.resumePage(waiting, savedStep: "screenRecording"), 2)
    }
}

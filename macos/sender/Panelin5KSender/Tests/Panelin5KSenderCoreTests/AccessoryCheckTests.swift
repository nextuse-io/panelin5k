// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
import XCTest
@testable import Panelin5KSenderCore

final class AccessoryCheckTests: XCTestCase {
    typealias P = AccessoryCheck.Port
    let all = ["CC", "USB2", "USB3", "CIO", "DisplayPort"]

    func testBlockedWhileCableWaitsForApproval() {
        // MacBook 2026-11-25, "Ask" setting, cable to the iMac in port 1.
        let ports = [P(name: "Port-USB-C@1", connected: true, authorizationRequired: true, supported: all, provisioned: ["CC", "USB3", "USB2"]),
                     P(name: "Port-USB-C@2", connected: false, authorizationRequired: false, supported: all, provisioned: ["CC"])]
        XCTAssertEqual(AccessoryCheck.classify(ports: ports, bridgeActive: false), .blocked(port: "Port-USB-C@1"))
    }

    func testAllowedWhenBridgeIsUp() {
        // Same MacBook after "Always": the port still says AuthorizationRequired, but CIO is provisioned.
        let ports = [P(name: "Port-USB-C@2", connected: true, authorizationRequired: true, supported: all, provisioned: ["CC", "CIO"])]
        XCTAssertEqual(AccessoryCheck.classify(ports: ports, bridgeActive: true), .allowed)
        // Bridge not up yet (iMac still starting): macOS already lets Thunderbolt through, so the setting is fine.
        // This used to be "unknown" and left the setup step waiting with the setting on "Always".
        XCTAssertEqual(AccessoryCheck.classify(ports: ports, bridgeActive: false), .allowed)
    }

    func testThunderboltActiveCountsAsAllowed() {
        let ports = [P(name: "Port-USB-C@2", connected: true, authorizationRequired: false, supported: all,
                       provisioned: ["CC", "USB2"], active: ["CC", "CIO"])]
        XCTAssertEqual(AccessoryCheck.classify(ports: ports, bridgeActive: false), .allowed)
    }

    func testBlockedPortWinsOverAnotherAllowedOne() {
        // An approved Thunderbolt dock in one port does not mean the iMac's cable in the other is let through.
        let ports = [P(name: "Port-USB-C@1", connected: true, authorizationRequired: true, supported: all, provisioned: ["CC", "CIO"]),
                     P(name: "Port-USB-C@2", connected: true, authorizationRequired: true, supported: all, provisioned: ["CC", "USB3", "USB2"])]
        XCTAssertEqual(AccessoryCheck.classify(ports: ports, bridgeActive: false), .blocked(port: "Port-USB-C@2"))
    }

    func testApprovedNonThunderboltDeviceIsNotBlocked() {
        // MacBook Air 2026-12-24: BenQ USB-C monitor in port 2, approved, no Thunderbolt in the device
        let monitor = P(name: "Port-USB-C@2", connected: true, authorizationRequired: true, supported: all,
                        provisioned: ["CC", "USB2", "DisplayPort"], active: ["CC", "USB2", "DisplayPort"], authorization: "Authorized")
        XCTAssertEqual(AccessoryCheck.classify(ports: [monitor], bridgeActive: false), .unknown)
        // after a replug the same monitor said "No Action": its DisplayPort mode still shows it is a display
        var replugged = monitor; replugged.authorization = "No Action"
        XCTAssertEqual(AccessoryCheck.classify(ports: [replugged], bridgeActive: false), .unknown)
        // the iMac's cable waiting in the other port is still found
        let imac = P(name: "Port-USB-C@1", connected: true, authorizationRequired: true, supported: all,
                     provisioned: ["CC", "USB3", "USB2"], authorization: "No Action")
        XCTAssertEqual(AccessoryCheck.classify(ports: [monitor, imac], bridgeActive: false), .blocked(port: "Port-USB-C@1"))
    }

    func testUnpluggedPortWithOldProvisioningDoesNotCount() {
        let ports = [P(name: "Port-USB-C@4", connected: false, authorizationRequired: true, supported: all, provisioned: ["CC", "CIO"])]
        XCTAssertEqual(AccessoryCheck.classify(ports: ports, bridgeActive: false), .unknown)
    }

    func testUnknownWithoutCableOrWithoutRestriction() {
        XCTAssertEqual(AccessoryCheck.classify(ports: [], bridgeActive: false), .unknown)
        // Mac mini: no accessory security, USB-only after a restart is a different problem (needs a replug).
        let mini = [P(name: "Port-USB-C@4", connected: true, authorizationRequired: false, supported: all, provisioned: ["CC", "USB3", "USB2"])]
        XCTAssertEqual(AccessoryCheck.classify(ports: mini, bridgeActive: false), .unknown)
        // SD card slots need authorization too but have no Thunderbolt.
        let sd = [P(name: "Port-SD Card@1", connected: true, authorizationRequired: true, supported: ["SD"], provisioned: ["SD"])]
        XCTAssertEqual(AccessoryCheck.classify(ports: sd, bridgeActive: false), .unknown)
    }

    func testLiveCheckRuns() {
        _ = AccessoryCheck.ports()
        _ = AccessoryCheck.current()
    }
}

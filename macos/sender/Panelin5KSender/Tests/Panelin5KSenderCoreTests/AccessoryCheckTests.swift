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

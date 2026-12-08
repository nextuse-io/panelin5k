// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
import Network
import XCTest
@testable import Panelin5KProtocol

/// interfaces are found by BSD name without NWPathMonitor.
final class InterfaceTests: XCTestCase {
    func testLoopbackIsFound() {
        XCTAssertTrue(NetInterface.isUp("lo0"))
        XCTAssertEqual(NetInterface.named("lo0")?.name, "lo0")
    }

    func testMissingInterfaceIsNil() {
        XCTAssertFalse(NetInterface.isUp("nope0"))
        XCTAssertNil(NetInterface.named("nope0"))
        XCTAssertNil(NetInterface.named(""))
    }
}

/// The shared key table: every key the receiver forwards comes back as the same key on the sender.
final class HIDKeysTests: XCTestCase {
    func testRoundTrip() {
        for (k, u) in HIDKeys.macToHID { XCTAssertEqual(HIDKeys.hidToMac[u], k, "kVK \(k) -> HID \(u)") }
        XCTAssertEqual(HIDKeys.macToHID[0], 0x04)      // a
        XCTAssertEqual(HIDKeys.macToHID[36], 0x28)     // return
        XCTAssertEqual(HIDKeys.macToHID[10], 0x64)     // ISO key next to left shift (German < >)
        XCTAssertEqual(HIDKeys.macToHID[105], 0x68)    // F13
        XCTAssertEqual(HIDKeys.macToHID[55], 0xE3)     // left command
    }
}

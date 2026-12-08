// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
import XCTest
@testable import Panelin5KSenderCore

final class InputInjectorTests: XCTestCase {
    func testHIDToMacVirtualKeys() {
        XCTAssertEqual(InputInjector.macKey(forHID: 0x04), 0)      // a
        XCTAssertEqual(InputInjector.macKey(forHID: 0x1D), 6)      // z
        XCTAssertEqual(InputInjector.macKey(forHID: 0x27), 29)     // 0
        XCTAssertEqual(InputInjector.macKey(forHID: 0x28), 36)     // return
        XCTAssertEqual(InputInjector.macKey(forHID: 0x3A), 122)    // F1
        XCTAssertEqual(InputInjector.macKey(forHID: 0x52), 126)    // up arrow
        XCTAssertEqual(InputInjector.macKey(forHID: 0xE3), 55)     // left GUI = Command
        XCTAssertEqual(InputInjector.macKey(forHID: 0x62), 82)     // keypad 0
        XCTAssertNil(InputInjector.macKey(forHID: 0x01))
    }

    func testEveryLetterAndDigitMapsToADistinctKey() {
        let keys = (0x04...0x27).compactMap { InputInjector.macKey(forHID: $0) }
        XCTAssertEqual(keys.count, 36)
        XCTAssertEqual(Set(keys).count, 36)
    }
}

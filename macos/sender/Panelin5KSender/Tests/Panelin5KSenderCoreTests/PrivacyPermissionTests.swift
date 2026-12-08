// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
@testable import Panelin5KSenderCore
import XCTest

final class PrivacyPermissionTests: XCTestCase {
    func testResetsOnlyThisApp() {
        XCTAssertEqual(PrivacyPermission.resetArguments(.screenRecording, bundleID: "a.b"), ["reset", "ScreenCapture", "a.b"])
        XCTAssertEqual(PrivacyPermission.resetArguments(.accessibility, bundleID: "a.b"), ["reset", "Accessibility", "a.b"])
    }
    func testNeverResetsEveryApp() {
        XCTAssertNil(PrivacyPermission.resetArguments(.screenRecording, bundleID: nil))
        XCTAssertNil(PrivacyPermission.resetArguments(.screenRecording, bundleID: ""))
        XCTAssertFalse(PrivacyPermission.screenRecording.reset(bundleID: nil))
    }
}

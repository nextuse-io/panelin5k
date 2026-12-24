// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
@testable import Panelin5KSetup
import XCTest

final class RemovalTests: XCTestCase {
    let home = "/Users/test"
    private func world(_ files: Set<String>, bundles: [String: String] = [:], keychain: Set<String> = [],
                       emptyDrop: Bool = true, login: Bool = false, running: String = "/Applications/Panelin5K.app") -> Leftovers.World {
        Leftovers.World(home: home, exists: { files.contains($0) }, isEmptyFolder: { _ in emptyDrop },
                        bundleID: { bundles[$0] }, keychainHas: { keychain.contains($0) }, loginItemOn: login,
                        dropFolder: "/Users/test/Desktop/Panelin5K Drop", runningApp: running)
    }

    func testFindsEverythingOfThisAndOlderVersions() {
        let lib = home + "/Library"
        let files: Set<String> = ["/Applications/Panelin5K.app", "/Applications/PanelLink.app", "\(home)/Applications/Panelin5K-free.app",
                                  "\(lib)/Logs/Panelin5K", "\(lib)/Caches/app.panelin5k.sender",
                                  "\(lib)/Application Support/Panelin5K", "\(lib)/Application Support/Panelin5K Receiver",
                                  "\(lib)/Preferences/app.panelin5k.sender.plist", "\(lib)/Preferences/app.panelin5k.receiver.plist",
                                  "/Users/test/Desktop/Panelin5K Drop"]
        let bundles = ["/Applications/Panelin5K.app": "app.panelin5k.sender", "/Applications/PanelLink.app": "app.panellink.sender",
                       "\(home)/Applications/Panelin5K-free.app": "app.panelin5k.sender"]
        let found = Set(Leftovers.scan(world(files, bundles: bundles, keychain: ["app.panelin5k.psk"], login: true), keepSettings: false))
        XCTAssertTrue(found.isSuperset(of: [
            .app("/Applications/Panelin5K.app"), .app("/Applications/PanelLink.app"), .app("\(home)/Applications/Panelin5K-free.app"),
            .loginItem, .privacy, .path("\(lib)/Logs/Panelin5K"), .path("\(lib)/Caches/app.panelin5k.sender"),
            .path("\(lib)/Application Support/Panelin5K"), .path("\(lib)/Application Support/Panelin5K Receiver"),
            .preferences("app.panelin5k.sender"), .preferences("app.panelin5k.receiver"), .keychain("app.panelin5k.psk"),
            .emptyFolder("/Users/test/Desktop/Panelin5K Drop")]))
    }

    func testKeepSettingsLeavesPairingsAndPreferences() {
        let lib = home + "/Library"
        let files: Set<String> = ["\(lib)/Logs/Panelin5K", "\(lib)/Application Support/Panelin5K", "\(lib)/Preferences/app.panelin5k.sender.plist"]
        let found = Leftovers.scan(world(files, keychain: ["app.panelin5k.psk"]), keepSettings: true)
        XCTAssertEqual(Set(found), [.privacy, .path("\(lib)/Logs/Panelin5K")])
    }

    func testNeverTouchesTheUsersFilesOrOtherApps() {
        // a drop folder with files in it stays; an app with our name but another bundle id is not ours
        let files: Set<String> = ["/Users/test/Desktop/Panelin5K Drop", "/Applications/Panelin5K.app"]
        let found = Leftovers.scan(world(files, bundles: ["/Applications/Panelin5K.app": "com.example.other"], emptyDrop: false), keepSettings: false)
        XCTAssertEqual(found, [.privacy])
    }

    func testRunningCopyElsewhereIsFoundAndAddOnNamesCount() {
        let files: Set<String> = ["/Users/test/Downloads/Panelin5K.app", "/Applications/Extra.app"]
        let bundles = ["/Users/test/Downloads/Panelin5K.app": "app.panelin5k.sender", "/Applications/Extra.app": "app.panelin5k.sender"]
        let found = Leftovers.scan(world(files, bundles: bundles, running: "/Users/test/Downloads/Panelin5K.app"),
                                   keepSettings: false, extraApps: ["Extra.app"])
        XCTAssertTrue(found.contains(.app("/Users/test/Downloads/Panelin5K.app")))
        XCTAssertTrue(found.contains(.app("/Applications/Extra.app")))
    }

    func testAdminCommandsAndSweepAreQuoted() {
        let cmds = Leftovers.adminCommands(apps: ["/Applications/Panelin5K.app"], addOn: [["/bin/rm", "-rf", "/x"]])
        XCTAssertEqual(cmds.first, ["/bin/rm", "-rf", "/x"])
        XCTAssertTrue(cmds.contains(["/usr/bin/tccutil", "reset", "All", "app.panelin5k.sender"]))
        XCTAssertEqual(cmds.last, ["/bin/rm", "-rf", "/Applications/Panelin5K.app"])
        let line = Leftovers.afterQuitSweep(pid: 42, paths: ["/Users/o'neil/Library/Logs/Panelin5K"], domains: ["app.panelin5k.sender"])
        XCTAssertTrue(line.contains("kill -0 42"))
        XCTAssertTrue(line.contains("'/Users/o'\\''neil/Library/Logs/Panelin5K'"))
        XCTAssertTrue(line.contains("defaults delete 'app.panelin5k.sender'"))
        let withHome = Leftovers.afterQuitSweep(pid: 42, paths: [], domains: ["app.panelin5k.sender"], home: "/Users/t")
        XCTAssertTrue(withHome.hasSuffix("/bin/rm -f '/Users/t/Library/Preferences/app.panelin5k.sender.plist'"))
    }

    func testDescriptionsUseTilde() {
        XCTAssertEqual(Leftover.path("/Users/test/Library/Logs/Panelin5K").describe(home: home), "~/Library/Logs/Panelin5K")
    }
}

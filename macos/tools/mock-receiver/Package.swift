// swift-tools-version:5.10
// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// panelin5k-mock-receiver — protocol-validating Panelin5K receiver for testing senders without the iMac.
import PackageDescription

let package = Package(
    name: "Panelin5KMockReceiver",
    platforms: [.macOS(.v14)],
    dependencies: [.package(path: "../../../macos/sender/Panelin5KProtocol")],
    targets: [
        .executableTarget(name: "panelin5k-mock-receiver", dependencies: ["Panelin5KProtocol"],
                          linkerSettings: [.linkedFramework("Network"), .linkedFramework("ImageIO")]),
    ]
)

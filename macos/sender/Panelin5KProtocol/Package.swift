// swift-tools-version:5.10
// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
import PackageDescription

let package = Package(
    name: "Panelin5KProtocol",
    platforms: [.macOS(.v13)],
    products: [
        .library(name: "Panelin5KProtocol", targets: ["Panelin5KProtocol"]),
        .library(name: "Panelin5KPanel", targets: ["Panelin5KPanel"]),
        .library(name: "Panelin5KFiles", targets: ["Panelin5KFiles"]),
    ],
    targets: [
        .target(name: "Panelin5KProtocol"),
        // Shared look of the two menu bar panels.
        .target(name: "Panelin5KPanel", linkerSettings: [.linkedFramework("SwiftUI")]),
        // File exchange engine and its settings (docs/file-exchange.md): shared by the sender and the macOS receiver.
        .target(name: "Panelin5KFiles", dependencies: ["Panelin5KProtocol"], linkerSettings: [.linkedFramework("AppKit"), .linkedFramework("SwiftUI"), .linkedFramework("UserNotifications")]),
        .testTarget(name: "Panelin5KFilesTests", dependencies: ["Panelin5KFiles"]),
        .testTarget(name: "Panelin5KProtocolTests", dependencies: ["Panelin5KProtocol"]),
    ]
)

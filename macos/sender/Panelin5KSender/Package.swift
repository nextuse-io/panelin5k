// swift-tools-version:5.10
// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Panelin5K macOS sender. Panelin5KSenderUI is the sender's menu; the app itself
// (one Panelin5K.app for both roles) is macos/app/Panelin5K.
// macOS 13 like the receiver, so one app can carry both roles; the app offers the sender role from macOS 14 on.
import PackageDescription

let package = Package(
    name: "Panelin5KSender",
    platforms: [.macOS(.v13)],
    products: [
        .library(name: "Panelin5KSenderCore", targets: ["Panelin5KSenderCore"]),
        .executable(name: "panelin5k-send", targets: ["panelin5k-send"]),
        .library(name: "Panelin5KSenderUI", targets: ["Panelin5KSenderUI"]),
    ],
    dependencies: [.package(path: "../Panelin5KProtocol")],
    targets: [
        .target(name: "CGVirtualDisplayPrivate", publicHeadersPath: "include",
                linkerSettings: [.linkedFramework("CoreGraphics")]),
        .target(name: "Panelin5KSenderCore",
                dependencies: ["Panelin5KProtocol", .product(name: "Panelin5KFiles", package: "Panelin5KProtocol"), "CGVirtualDisplayPrivate"],
                linkerSettings: [.linkedFramework("Metal"), .linkedFramework("ScreenCaptureKit"),
                                 .linkedFramework("Network"), .linkedFramework("AppKit"),
                                 .linkedFramework("CoreVideo"), .linkedFramework("Security")]),
        .executableTarget(name: "panelin5k-send", dependencies: ["Panelin5KSenderCore"],
                          linkerSettings: [.linkedFramework("QuartzCore")]),
        .target(name: "Panelin5KSenderUI", dependencies: ["Panelin5KSenderCore", .product(name: "Panelin5KPanel", package: "Panelin5KProtocol")],
                          linkerSettings: [.linkedFramework("SwiftUI")]),
        .testTarget(name: "Panelin5KSenderCoreTests", dependencies: ["Panelin5KSenderCore", "CGVirtualDisplayPrivate"]),
    ]
)

// swift-tools-version:5.10
// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Panelin5K.app: one app for both roles. The role (Sender or Receiver) is
// chosen on first run and decides which menu, permissions and services run. Panelin5KSetup holds the role,
// the setup steps and their checks (fakeable, unit-tested); Panelin5KApp is the SwiftUI shell and Panelin5K
// its entry point.
// Deployment target macOS 13 (an iMac18,3 tops out at Ventura); the sender role needs macOS 14.
import PackageDescription

let package = Package(
    name: "Panelin5K",
    platforms: [.macOS(.v13)],
    products: [
        .executable(name: "Panelin5K", targets: ["Panelin5K"]),
        .library(name: "Panelin5KApp", targets: ["Panelin5KApp"]),
        .library(name: "Panelin5KSetup", targets: ["Panelin5KSetup"]),
    ],
    dependencies: [
        .package(path: "../../sender/Panelin5KProtocol"),
        .package(path: "../../sender/Panelin5KSender"),
        .package(path: "../../receiver/Panelin5KReceiver"),
    ],
    targets: [
        .target(name: "Panelin5KSetup",
                dependencies: [.product(name: "Panelin5KSenderCore", package: "Panelin5KSender"),
                               .product(name: "Panelin5KPanel", package: "Panelin5KProtocol")],
                linkerSettings: [.linkedFramework("ServiceManagement"), .linkedFramework("ApplicationServices")]),
        .target(name: "Panelin5KApp",
                dependencies: ["Panelin5KSetup", .product(name: "Panelin5KPanel", package: "Panelin5KProtocol"),
                               .product(name: "Panelin5KSenderUI", package: "Panelin5KSender"),
                               .product(name: "Panelin5KReceiverUI", package: "Panelin5KReceiver")],
                linkerSettings: [.linkedFramework("SwiftUI")]),
        .executableTarget(name: "Panelin5K", dependencies: ["Panelin5KApp"]),
        .testTarget(name: "Panelin5KSetupTests", dependencies: ["Panelin5KSetup"]),
    ]
)

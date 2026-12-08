// swift-tools-version:5.10
// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Panelin5K receiver for macOS (docs/macos-receiver.md): the counterpart of linux/receiver.
// Panelin5KReceiverCore is display-free (network, pairing, reassembly, stats); Panelin5KReceiverUI renders with
// Metal and is hosted by Panelin5K.app (macos/app/Panelin5K) when the role is Receiver.
// macOS 13 so an Intel iMac on its last supported macOS (iMac18,3: Ventura) can run it.
import PackageDescription

let package = Package(
    name: "Panelin5KReceiver",
    platforms: [.macOS(.v13)],
    products: [
        .library(name: "Panelin5KReceiverCore", targets: ["Panelin5KReceiverCore"]),
        .library(name: "Panelin5KReceiverUI", targets: ["Panelin5KReceiverUI"]),
        .executable(name: "Panelin5KReceiver", targets: ["Panelin5KReceiverApp"]),
    ],
    dependencies: [.package(path: "../../sender/Panelin5KProtocol")],
    targets: [
        .target(name: "Panelin5KReceiverCore", dependencies: ["Panelin5KProtocol", .product(name: "Panelin5KFiles", package: "Panelin5KProtocol")],
                linkerSettings: [.linkedFramework("Network"), .linkedFramework("CoreAudio"),
                                 .linkedFramework("AVFoundation"), .linkedFramework("IOKit")]),
        .target(name: "Panelin5KReceiverUI", dependencies: ["Panelin5KReceiverCore", .product(name: "Panelin5KPanel", package: "Panelin5KProtocol"), .product(name: "Panelin5KFiles", package: "Panelin5KProtocol")],
                linkerSettings: [.linkedFramework("Metal"), .linkedFramework("QuartzCore"),
                                 .linkedFramework("AppKit"), .linkedFramework("SwiftUI"),
                                 .linkedFramework("CoreVideo")]),
        // Receiver-only binary for development and loopback tests; users get Panelin5K.app (macos/app).
        .executableTarget(name: "Panelin5KReceiverApp", dependencies: ["Panelin5KReceiverUI"]),
        .testTarget(name: "Panelin5KReceiverCoreTests", dependencies: ["Panelin5KReceiverCore"]),
    ]
)

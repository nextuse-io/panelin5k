// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Receiver-only binary for development and loopback tests (command-line settings, see
// Panelin5KReceiverUI/ReceiverUI.swift). Users get the receiver through Panelin5K.app (role Receiver).
import Panelin5KReceiverUI
import SwiftUI

struct Panelin5KReceiverApp: App {
    @StateObject private var model = ReceiverModel()
    var body: some Scene {
        MenuBarExtra {
            ControlPanel().environmentObject(model)
        } label: {
            Image(systemName: model.menuIcon)
        }
        .menuBarExtraStyle(.window)
    }
}

Panelin5KReceiverApp.main()

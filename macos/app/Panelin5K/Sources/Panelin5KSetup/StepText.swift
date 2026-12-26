// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// What the setup window says for each step and state (shared by the first-run guide and Settings).
import Foundation
import Panelin5KPanel

public enum StepText {
    public static func title(_ id: StepID, role: Role?) -> String {
        switch id {
        case .role: return "What should this Mac do?"
        case .moveToApplications: return "Move Panelin5K to Applications"
        case .accessories: return "Allow accessories to connect"
        case .thunderboltBridge: return "Thunderbolt Bridge"
        case .screenRecording: return "Allow Screen Recording"
        case .accessibility: return role == .receiver ? "Shortcuts to the other computer (optional)" : "Keyboard and mouse from the iMac (optional)"
        case .localNetwork: return role == .receiver ? "Connect the other computer" : "Connect the iMac"
        case .pairing: return "Pair"
        case .fileExchange: return "File exchange (optional)"
        case .loginItem: return "Start at login (optional)"
        default: return SetupPlan.addOn?.title(id) ?? ""
        }
    }

    public static func detail(_ st: StepStatus, role: Role?, _ s: SetupSnapshot) -> String {
        if case .unavailable(let why) = st.state { return why }
        let done = st.state == .done
        switch st.id {
        case .role:
            return role.map { "This Mac: \($0.title.lowercased()). You can change it in Settings." } ?? "Choose once; you can change it later in Settings."
        case .moveToApplications:
            return done ? "Panelin5K runs from Applications."
                : "Panelin5K is running from the disk image. Drag it into the Applications folder, eject the disk image and open it from there; otherwise macOS forgets its permissions."
        case .accessories:
            switch s.accessories {
            case .allowed: return "Allowed: the Thunderbolt link is up."
            case .blocked: return "macOS is holding the Thunderbolt cable back until you approve it, so the other Mac cannot be found. In System Settings → Privacy & Security, set \"Allow accessories to connect\" to \"Always\", then unplug and replug the cable. (Greyed out means your organisation manages it.)"
            case .unknown: return done ? "The Thunderbolt link is up."
                : "Connect the Thunderbolt cable to check. On Mac laptops, System Settings → Privacy & Security → \"Allow accessories to connect\" must allow it (\"Always\" works); otherwise macOS uses the cable for USB only."
            }
        case .thunderboltBridge:
            switch s.bridge {
            case .active: return "Up: the cable carries the network Panelin5K uses."
            case .inactive: return "Set up correctly. It comes up when the cable is connected and the other Mac is on."
            case .serviceMissing: return "The \"Thunderbolt Bridge\" network service was removed, so the cable carries no network. Panelin5K can add it again (asks for your password)."
            case .serviceDisabled: return "The \"Thunderbolt Bridge\" network service is turned off. Panelin5K can turn it on (asks for your password)."
            case .ipv6Off: return "IPv6 is off on Thunderbolt Bridge; Panelin5K needs it (link-local addresses). Panelin5K can set it to Automatic (asks for your password)."
            case .noHardware: return ""
            }
        case .screenRecording:
            return done ? "Allowed. Panelin5K can capture the iMac's virtual display."
                : "Panelin5K sends the picture of the iMac's display, so macOS asks for Screen Recording. Click Allow, turn \(AppInfo.name) on in the list, then click Quit & Reopen. An entry left by an older copy is removed first, because macOS does not apply it to this one."
        case .accessibility where role == .receiver:
            return done ? "Allowed. While this keyboard controls the other computer, its shortcuts (Cmd+Space, Cmd+Tab, …) go there too; Ctrl+Left and Ctrl+Right still switch this Mac's Spaces."
                : "Only needed if you control the other computer with this keyboard: without it, macOS keeps shortcuts like Cmd+Space and Cmd+Tab for this Mac. macOS lists \(AppInfo.name) under Accessibility; turn it on."
        case .accessibility:
            return done ? "Allowed. The iMac's keyboard and mouse can control this Mac (Ctrl+Alt+Shift+Esc on the iMac)."
                : "Only needed to control this Mac with the iMac's keyboard and mouse. macOS lists \(AppInfo.name) under Accessibility; turn it on."
        case .localNetwork:
            if done { return role == .receiver ? "A computer has connected over the cable." : "Found the iMac on the cable." }
            return role == .receiver
                ? "Panelin5K now starts waiting for the other computer. Plug in the Thunderbolt cable and start Panelin5K there. When macOS asks to find devices on your local network, click Allow."
                : "Plug the Thunderbolt cable into both Macs and start Panelin5K on the iMac. When macOS asks to find devices on your local network, click Allow. If nothing shows up after a cold start, replug the cable."
        case .pairing:
            if done { return "Paired. It reconnects by itself." }
            return role == .receiver
                ? "The first time, this screen switches to full screen and shows a 6-digit code: type it on the other computer. Once paired, the setup is finished."
                : "Click the iMac in the menu bar; the first time, type the 6-digit code that the iMac shows."
        case .fileExchange:
            let other = role == .receiver ? "the other computer" : "the iMac"
            if !s.filesEnabled { return "File exchange is off. Turn it on to hand files over to \(other) by dropping them in a folder." }
            return done ? "On. Files you drop in the Panelin5K Drop folder on your Desktop appear on \(other), and the other way round."
                : "Files you drop in a folder on your Desktop (Panelin5K Drop) appear on \(other), and the other way round. Create the folder now: macOS asks once to let Panelin5K use your Desktop."
        case .loginItem:
            switch s.loginItem {
            case .enabled: return role == .receiver ? "Panelin5K starts when you log in and waits for the other computer." : "Panelin5K starts when you log in and reconnects to the iMac by itself."
            case .requiresApproval: return "macOS needs your approval in System Settings → General → Login Items."
            case .off: return "Starts Panelin5K in the menu bar when you log in."
            }
        default:
            return SetupPlan.addOn?.detail(st) ?? ""
        }
    }
}

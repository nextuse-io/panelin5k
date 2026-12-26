// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// While the iMac's keyboard controls the sender, which keys stay with this Mac. Everything goes to the sender, so
// a shortcut acts on the system whose screen is showing (Cmd+Space opens the sender's search, not Spotlight), except
// Ctrl+Left and Ctrl+Right: they switch this Mac's Spaces, the way out of the receiver's full-screen Space.
// Modifier keys alone are forwarded and also left to this Mac, so a Ctrl held for Ctrl+arrow still counts here.

public enum KeyRouting {
    /// kVK_LeftArrow, kVK_RightArrow.
    static let spaceKeys: Set<UInt16> = [123, 124]

    /// Keys macOS uses as Ctrl+Left / Ctrl+Right ("Move left/right a space" in Mission Control's shortcuts).
    public static func staysLocal(keyCode: UInt16, control: Bool, command: Bool, option: Bool) -> Bool {
        spaceKeys.contains(keyCode) && control && !command && !option
    }
}

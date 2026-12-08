// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// USB HID keyboard usages (page 7) and macOS virtual key codes (kVK_*), both ways (PROTOCOL.md §5.5). Key codes name
// physical keys, so the sender's own keyboard layout decides what is typed. Used by the sender's injector (HID -> key)
// and the macOS receiver's forwarder (key -> HID).
import Foundation

public enum HIDKeys {
    public static let pageKeyboard = 7
    public static let pageConsumer = 12

    /// HID usage to virtual key code.
    public static let hidToMac: [Int: UInt16] = {
        var m: [Int: UInt16] = [:]
        let letters: [UInt16] = [0, 11, 8, 2, 14, 3, 5, 4, 34, 38, 40, 37, 46, 45, 31, 35, 12, 15, 1, 17, 32, 9, 13, 7, 16, 6]
        for (i, k) in letters.enumerated() { m[0x04 + i] = k }                       // a...z
        let digits: [UInt16] = [18, 19, 20, 21, 23, 22, 26, 28, 25, 29]
        for (i, k) in digits.enumerated() { m[0x1E + i] = k }                        // 1...9, 0
        let misc: [Int: UInt16] = [
            0x28: 36, 0x29: 53, 0x2A: 51, 0x2B: 48, 0x2C: 49, 0x2D: 27, 0x2E: 24, 0x2F: 33, 0x30: 30, 0x31: 42,
            0x32: 42, 0x33: 41, 0x34: 39, 0x35: 50, 0x36: 43, 0x37: 47, 0x38: 44, 0x39: 57,
            0x46: 105, 0x47: 107, 0x48: 113, 0x49: 114, 0x4A: 115, 0x4B: 116, 0x4C: 117, 0x4D: 119, 0x4E: 121,
            0x4F: 124, 0x50: 123, 0x51: 125, 0x52: 126,
            0x53: 71, 0x54: 75, 0x55: 67, 0x56: 78, 0x57: 69, 0x58: 76, 0x63: 65, 0x64: 10, 0x67: 81,
            0xE0: 59, 0xE1: 56, 0xE2: 58, 0xE3: 55, 0xE4: 62, 0xE5: 60, 0xE6: 61, 0xE7: 54,
        ]
        m.merge(misc) { a, _ in a }
        let fkeys: [UInt16] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111]
        for (i, k) in fkeys.enumerated() { m[0x3A + i] = k }                         // F1...F12
        for (i, k) in ([105, 107, 113, 106, 64, 79, 80, 90] as [UInt16]).enumerated() { m[0x68 + i] = k }   // F13...F20
        let keypad: [UInt16] = [83, 84, 85, 86, 87, 88, 89, 91, 92, 82]
        for (i, k) in keypad.enumerated() { m[0x59 + i] = k }                         // keypad 1...9, 0
        return m
    }()

    /// Virtual key code to HID usage. Where two usages share a key, the lower wins (0x31 and 0x32 are both kVK 42),
    /// except F13-F15: on a Mac keyboard those keys are F13-F15, not print screen, scroll lock and pause.
    public static let macToHID: [UInt16: Int] = {
        var m: [UInt16: Int] = [:]
        for (u, k) in hidToMac.sorted(by: { $0.key < $1.key }) where m[k] == nil { m[k] = u }
        m[105] = 0x68; m[107] = 0x69; m[113] = 0x6A
        return m
    }()

    /// Modifier keys: virtual key code to the device-dependent flag bit that says it is down (NX_DEVICE*KEYMASK).
    public static let modifierBits: [UInt16: UInt] = [
        59: 0x01, 62: 0x2000,   // left, right control
        56: 0x02, 60: 0x04,     // left, right shift
        55: 0x08, 54: 0x10,     // left, right command
        58: 0x20, 61: 0x40,     // left, right option
    ]
}

// SPDX-License-Identifier: GPL-3.0-only
// SPDX-FileCopyrightText: 2026 Joachim Seidl
// Entry point of Panelin5K.app. Everything lives in the Panelin5KApp library.
import Panelin5KApp

@main
enum Main {
    @MainActor static func main() { Panelin5KApp.run() }
}

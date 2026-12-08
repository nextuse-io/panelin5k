// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import qs.Commons
import qs.Commons as Commons
import qs.Ui

// The panel's button: bordered, caption size, in the bar's colours. Put them in a P5Buttons row so
// every caption has room.
Button {
  property QtObject bar: null
  bordered: true
  fontSize: Style.font.caption
  foreground: bar ? bar.foreground : Commons.Color.foreground
  fontFamily: bar ? bar.fontFamily : Style.font.family
}

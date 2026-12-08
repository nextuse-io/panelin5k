// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import qs.Commons
import qs.Ui

// One titled group of controls in the panel: a separator, a small-caps heading, then its rows.
// Hidden as a whole (no stray heading) when `visible` is false.
Column {
  id: root
  property QtObject bar: null
  property string title: ""
  default property alias rows: body.data
  spacing: Style.space(6)

  PanelSeparator { foreground: root.bar.foreground }
  PanelSectionHeader {
    text: root.title.toUpperCase()
    foreground: root.bar.foreground
    fontFamily: root.bar.fontFamily
  }
  Column {
    id: body
    width: root.width
    spacing: Style.space(6)
  }
}

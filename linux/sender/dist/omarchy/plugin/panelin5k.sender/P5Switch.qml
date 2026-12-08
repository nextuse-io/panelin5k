// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import qs.Commons
import qs.Commons as Commons
import qs.Ui

// A labelled on/off row: the switch is lit and the knob on the right when on, and `description`
// says in words what is on or off. Click anywhere on the row. An accent bar on the left edge marks
// a row that is on, so it reads at a glance whatever the theme does with the switch.
Toggle {
  property QtObject bar: null
  width: parent ? parent.width : implicitWidth
  foreground: bar ? bar.foreground : Commons.Color.foreground
  fontFamily: bar ? bar.fontFamily : Style.font.family
  titleSize: Style.font.body
  descriptionSize: Style.font.caption

  Rectangle {
    visible: parent.checked
    width: Style.space(4)
    anchors.top: parent.top
    anchors.bottom: parent.bottom
    anchors.left: parent.left
    color: Commons.Color.accent
  }
}

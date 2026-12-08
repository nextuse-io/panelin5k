// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import qs.Commons

// Buttons in two equal columns, each as wide as half the panel, so no caption is squeezed. A button
// that is not visible leaves no gap; an odd one out spans the full width.
Grid {
  id: root
  columns: 2
  spacing: Style.space(6)
  readonly property real cell: (width - spacing) / 2
  readonly property int shown: {
    var n = 0
    for (var i = 0; i < children.length; i++) if (children[i].visible) n++
    return n
  }
  onShownChanged: relayout()
  onWidthChanged: relayout()
  Component.onCompleted: relayout()
  function relayout() {
    var vis = []
    for (var i = 0; i < children.length; i++) if (children[i].visible) vis.push(children[i])
    for (var j = 0; j < vis.length; j++) {
      var last = j === vis.length - 1
      vis[j].width = (last && vis.length % 2 === 1) ? width : cell
    }
  }
}

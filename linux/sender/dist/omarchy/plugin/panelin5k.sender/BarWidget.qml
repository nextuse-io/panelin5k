// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Ui

// Panelin5K sender in the Omarchy bar. All state comes from `panelin5k-send ctl subscribe` (a JSON line on
// every change and once a second); all actions are `panelin5k-send ctl` commands.
// Left or right click: the panel (Connect/Disconnect, Start/Stop sender are buttons in it).
// Middle click: enter the pairing code. Scroll: the iMac's brightness.
BarWidget {
  id: root
  moduleName: "panelin5k.sender"

  // Absolute path, set by the installer (the shell's PATH may not include ~/.local/bin).
  readonly property string bin: "@BIN@"
  property var st: ({ state: "stopped" })
  readonly property string state: st && st.state ? st.state : "stopped"
  readonly property bool opened: panelLoader.item ? panelLoader.item.opened === true : false

  function sh(args) { root.bar.run(root.bin + " ctl " + args) }
  // Asks for another drop folder in a floating terminal; used from the next connection.
  function folderPrompt() { root.bar.run("omarchy-launch-floating-terminal-with-presentation '" + root.bin + " ctl files folder --ask; read -n 1 -s -r -p \"Press any key\"'") }
  function pairPrompt() { root.bar.run("omarchy-launch-floating-terminal-with-presentation '" + root.bin + " ctl pair'") }
  function num(v, digits) { return (typeof v === "number") ? v.toFixed(digits) : "-" }
  // Latency in frames of a 60 Hz display (already rounded to 0.1 by the sender); milliseconds only in debug mode.
  function frames(v) { return (typeof v === "number") ? ((v % 1 === 0 ? v.toFixed(0) : v.toFixed(1)) + (v === 1 ? " frame" : " frames")) : "-" }
  function pct(v) { return (typeof v === "number") ? Math.round(v * 100) + "%" : "-" }
  function receiverName() { return st && st.receiver && st.receiver.name ? st.receiver.name : "the iMac" }
  function summary() {
    if (state === "stopped") return "Panelin5K: the sender is not running"
    if (state === "off") return "Panelin5K: sending is off" + (st.detail ? " (" + st.detail + ")" : "")
    if (state === "pairing") return "Panelin5K: type the code shown on " + (st.pairing ? st.pairing.receiver : receiverName())
    if (state === "connecting") return "Panelin5K: connecting to " + receiverName()
    if (state === "connected") {
      var s = st.stats || {}
      return "Panelin5K: " + receiverName() + " (" + (st.output || "?") + ")\n" + num(s.fps, 0) + " frames/s, "
        + num(s.gbit_s, 2) + " Gbit/s\nLatency " + frames(s.latency_frames)
        + (s.debug ? " (debug: " + num(s.e2e_ms_p50, 1) + " ms typical, " + num(s.e2e_ms_p95, 1) + " ms worst)" : "")
    }
    return "Panelin5K: looking for an iMac" + (st.detail ? "\n" + st.detail : "")
  }

  function open() { if (panelLoader.item) panelLoader.item.open() }
  function close() { if (panelLoader.item) panelLoader.item.close() }
  function toggle() { if (panelLoader.item) panelLoader.item.toggle() }
  function injectPanel() {
    var target = panelLoader.item
    if (!target) return
    target.bar = root.bar
    target.anchorItem = button
    target.hostWidget = root
  }

  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight
  onBarChanged: injectPanel()

  Process {
    id: sub
    running: true
    command: [root.bin, "ctl", "subscribe"]
    stdout: SplitParser {
      onRead: function(line) {
        try { root.st = JSON.parse(line) } catch (e) {}
      }
    }
    onExited: function(code) { root.st = ({ state: "stopped" }); retry.start() }
  }

  Timer { id: retry; interval: 2000; onTriggered: sub.running = true }

  Loader {
    id: panelLoader
    active: true
    source: Qt.resolvedUrl("Panel.qml")
    visible: false
    onLoaded: { root.injectPanel(); Qt.callLater(root.injectPanel) }
  }

  WidgetButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    text: root.state === "pairing" ? "󰍹 code?" : "󰍹"
    active: root.state === "connected" || root.state === "pairing"
    dimmed: root.state === "off" || root.state === "stopped"
    tooltipText: root.summary() + "\nClick: panel · scroll: iMac brightness"
    onPressed: function(b) {
      if (b === Qt.MiddleButton) root.pairPrompt()
      else root.toggle()
    }
    onWheelMoved: function(delta) { if (root.state === "connected") root.sh(delta > 0 ? "brightness +5%" : "brightness -5%") }
  }
}

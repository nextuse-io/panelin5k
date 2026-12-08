// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Ui

// Panelin5K receiver in the Omarchy bar. All state comes from `panelin5k-ctl subscribe` (the
// receiver's control socket, a JSON line on every change and once a second); all actions are
// `panelin5k-ctl` commands. Left or right click: this panel (receiving on/off is a button in it). Middle click:
// the Panelin5K Control app. Scroll: the iMac's brightness (the same backlight as the keys).
BarWidget {
  id: root
  moduleName: "panelin5k.control"

  // Set by the installer if panelin5k-ctl is not on the shell's PATH.
  readonly property string ctl: "panelin5k-ctl"
  property var st: ({ state: "stopped" })
  readonly property string state: st && st.state ? st.state : "stopped"
  readonly property bool opened: panelLoader.item ? panelLoader.item.opened === true : false

  // Asks for another drop folder in a floating terminal (the answer is a path); the receiver changes it at once.
  function folderPrompt() { root.bar.run("omarchy-launch-floating-terminal-with-presentation '" + root.ctl + " files folder --ask; read -n 1 -s -r -p \"Press any key\"'") }
  function sh(args) { root.bar.run(root.ctl + " " + args) }
  function code() {
    var c = st && st.pairing ? String(st.pairing.code || "") : ""
    return c.length === 6 ? c.slice(0, 3) + " " + c.slice(3) : c
  }
  function num(v, digits) { return (typeof v === "number") ? v.toFixed(digits) : "-" }
  function pct(v) { return (typeof v === "number") ? Math.round(v * 100) + "%" : "-" }
  function summary() {
    if (state === "stopped") return "Panelin5K: the receiver is not running"
    if (state === "off") return "Panelin5K: receiving is off"
    if (state === "pairing") return "Panelin5K: pairing with " + (st.pairing ? st.pairing.sender : "?") + ", code " + code()
    if (state === "connected")
      return "Panelin5K: " + (st.sender ? st.sender.name : "?") + "\n" + num(st.refresh_hz, 2) + " Hz, "
        + num(st.updates_per_s, 0) + " updates/s\nLatency " + num(st.recv_to_present_ms_p50, 1) + " / "
        + num(st.recv_to_present_ms_p95, 1) + " ms (p50/p95)"
    return "Panelin5K: waiting for a Mac"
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
    command: [root.ctl, "subscribe"]
    stdout: SplitParser {
      onRead: function(line) {
        try { root.st = JSON.parse(line) } catch (e) {}
      }
    }
    // Not running (or stopped): show that and try again.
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
    text: root.state === "pairing" ? " " + root.code() : ""
    active: root.state === "connected" || root.state === "pairing"
    dimmed: root.state === "off" || root.state === "stopped"
    tooltipText: root.summary() + "\nClick: panel · middle-click: Control app · scroll: brightness"
    onPressed: function(b) {
      if (b === Qt.MiddleButton) root.bar.run("panelin5k-control")
      else root.toggle()
    }
    onWheelMoved: function(delta) { root.sh(delta > 0 ? "brightness +5%" : "brightness -5%") }
  }
}

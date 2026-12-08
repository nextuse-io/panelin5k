// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import qs.Commons
import qs.Ui

// The Panelin5K sender popup: state and numbers, then the iMac's levels, the connection and the file
// exchange in separate groups, like the macOS menu. Same actions as the Omarchy menu entry;
// everything goes through `panelin5k-send ctl` on the host widget.
Panel {
  id: root
  moduleName: "panelin5k.sender"
  manageIpc: false

  property var anchorItem: null
  property var hostWidget: null
  readonly property var st: hostWidget ? hostWidget.st : ({ state: "stopped" })
  readonly property string state: st && st.state ? st.state : "stopped"
  readonly property bool up: state !== "stopped"

  // The iMac's levels as the receiver last reported them (-1: not known yet). While the user drags, the slider shows
  // its own value (opt*); it is dropped when the receiver's echo arrives.
  readonly property real brightness: (st && typeof st.brightness === "number") ? st.brightness : -1
  readonly property real volume: (st && st.volume && typeof st.volume.value === "number") ? st.volume.value : -1
  readonly property bool muted: !!(st && st.volume && st.volume.muted)
  readonly property bool live: state === "connected"
  // The iMac's keyboard and mouse driving this desktop: allowed (the switch, default on) and in use right now.
  readonly property bool inputAllowed: !(st && st.input && st.input.allowed === false)
  readonly property bool inputActive: !!(st && st.input && st.input.active)
  // File exchange: the drop folder, on/off from the next connection; locked when the sender runs with --no-files.
  readonly property bool filesOn: !!(st && st.files && st.files.on)
  readonly property bool folderLocked: !!(st && st.files && st.files.folder_locked)
  readonly property bool filesLocked: !!(st && st.files && st.files.locked)
  property real optB: -1
  property real optV: -1
  property real sendB: -1
  property real sendV: -1
  onBrightnessChanged: optB = -1
  onVolumeChanged: optV = -1

  // `ctl brightness|volume` starts a process each time: while dragging send at most every 90 ms, and the final value on release.
  function level(kind, v, final) {
    if (!hostWidget) return
    if (kind === "brightness") { optB = v; sendB = v } else { optV = v; sendV = v }
    if (final) flushLevel(kind)
    else if (!levelTimer.running) levelTimer.start()
  }
  function flushLevel(kind) {
    var v = kind === "brightness" ? sendB : sendV
    if (v < 0 || !hostWidget) return
    if (kind === "brightness") sendB = -1; else sendV = -1
    hostWidget.sh(kind + " " + Math.round(v * 100) + "%")
  }
  Timer { id: levelTimer; interval: 90; onTriggered: { root.flushLevel("brightness"); root.flushLevel("volume") } }

  // [label, value] pairs for the status block.
  function rows() {
    if (!hostWidget) return []
    var h = hostWidget
    var s = []
    var x = st.stats || {}
    if (state === "connected") {
      s.push(["Receiver", h.receiverName()])
      s.push(["Display", (st.output || "?") + " · " + (st.display ? st.display.w + "x" + st.display.h : "?") + " @ " + h.num(x.refresh_hz, 2) + " Hz"])
      s.push(["Frames", h.num(x.fps, 0) + "/s · " + h.num(x.gbit_s, 2) + " Gbit/s"])
      var au = st.audio_stats
      if (au) s.push(["Audio", (!au.on ? "off" : (au.packets_s > 0 ? "sending, " + au.packets_s + " packets/s" : "nothing playing on this desktop")) + (au.on && root.muted ? " (muted on the iMac)" : "")])
      s.push(["Latency", h.frames(x.latency_frames)])
      if (x.debug) s.push(["Debug", h.num(x.e2e_ms_p50, 1) + " ms typical, " + h.num(x.e2e_ms_p95, 1) + " ms worst"])
    } else if (state === "pairing") {
      s.push(["Pairing", "Type the 6-digit code shown on " + (st.pairing ? st.pairing.receiver : h.receiverName())])
    } else if (state === "connecting") {
      s.push(["Status", "Connecting to " + h.receiverName() + "…"])
    } else if (state === "off") {
      s.push(["Status", "Sending is off" + (st.detail ? ": " + st.detail : "")])
    } else if (state === "searching") {
      s.push(["Status", "Looking for an iMac on the Thunderbolt cable" + (st.detail ? ": " + st.detail : "")])
    } else {
      s.push(["Status", "The sender is not running"])
    }
    return s
  }

  KeyboardPanel {
    id: panel
    anchorItem: root.anchorItem
    owner: root.hostWidget || root
    bar: root.bar
    open: root.opened
    focusTarget: keyCatcher
    contentWidth: panel.fittedContentWidth(Style.space(340))
    contentHeight: panel.fittedContentHeight(content.implicitHeight)

    PanelKeyCatcher {
      id: keyCatcher
      anchors.fill: parent
      onCloseRequested: root.close()

      Column {
        id: content
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        spacing: Style.space(10)

        // Title and state
        Row {
          width: parent.width
          spacing: Style.space(8)
          Text {
            id: icon
            text: "󰍹"
            color: root.bar.foreground
            font.family: root.bar.fontFamily
            font.pixelSize: Style.font.title
          }
          Text {
            id: title
            width: parent.width - icon.width - stateText.width - parent.spacing * 2
            text: "Panelin5K Sender"
            elide: Text.ElideRight
            color: root.bar.foreground
            font.family: root.bar.fontFamily
            font.pixelSize: Style.font.title
            font.bold: true
          }
          Text {
            id: stateText
            anchors.baseline: title.baseline
            text: root.state.toUpperCase()
            color: root.live || root.state === "pairing" ? root.bar.foreground : Qt.darker(root.bar.foreground, 1.6)
            font.family: root.bar.fontFamily
            font.pixelSize: Style.font.caption
            font.bold: true
          }
        }

        // Status
        Column {
          width: parent.width
          spacing: Style.space(3)
          Repeater {
            model: root.rows()
            Row {
              width: content.width
              spacing: Style.space(8)
              Text {
                id: key
                width: Style.space(70)
                text: modelData[0]
                color: Qt.darker(root.bar.foreground, 1.5)
                font.family: root.bar.fontFamily
                font.pixelSize: Style.font.bodySmall
              }
              Text {
                width: parent.width - key.width - parent.spacing
                text: modelData[1]
                wrapMode: Text.Wrap
                color: root.bar.foreground
                font.family: root.bar.fontFamily
                font.pixelSize: Style.font.bodySmall
              }
            }
          }
        }

        P5Section {
          width: parent.width
          bar: root.bar
          title: "Connection"
          visible: root.up
          P5Switch {
            bar: root.bar
            label: "Connect automatically"
            description: root.st.autoconnect === false ? "Off: connect from here" : "On: connects when the iMac is found"
            checked: root.st.autoconnect !== false
            onClicked: if (root.hostWidget) root.hostWidget.sh("autoconnect toggle")
          }
          P5Buttons {
            width: parent.width
            P5Button {
              bar: root.bar
              text: root.st.sending ? "Disconnect" : "Connect"
              onClicked: if (root.hostWidget) root.hostWidget.sh(root.st.sending ? "disconnect" : "connect")
            }
            P5Button {
              bar: root.bar
              visible: root.state === "pairing"
              text: "Enter code…"
              onClicked: { if (root.hostWidget) root.hostWidget.pairPrompt(); root.close() }
            }
          }
        }

        P5Section {
          width: parent.width
          bar: root.bar
          title: "iMac screen and sound"
          visible: root.live

          Column {
            width: parent.width
            spacing: Style.space(4)

            Row {
              width: parent.width
              Text {
                width: parent.width - brightnessPct.implicitWidth
                text: "Brightness"
                color: root.bar.foreground
                font.family: root.bar.fontFamily
                font.pixelSize: Style.font.bodySmall
              }
              Text {
                id: brightnessPct
                text: root.hostWidget ? root.hostWidget.pct(root.optB >= 0 ? root.optB : root.brightness) : "-"
                color: root.bar.foreground
                font.family: root.bar.fontFamily
                font.pixelSize: Style.font.bodySmall
              }
            }
            PanelSlider {
              bar: root.bar
              width: parent.width
              minimum: 0.02
              maximum: 1
              step: 0.05
              value: root.optB >= 0 ? root.optB : Math.max(0, root.brightness)
              enabled: root.live && root.brightness >= 0
              opacity: enabled ? 1.0 : 0.4
              onMoved: function(v) { root.level("brightness", v, false) }
              onReleased: function(v) { root.level("brightness", v, true) }
            }
          }

          Column {
            width: parent.width
            spacing: Style.space(4)

            Row {
              width: parent.width
              Text {
                width: parent.width - volumePct.implicitWidth
                text: root.muted ? "Volume (muted on the iMac)" : "Volume"
                color: root.bar.foreground
                font.family: root.bar.fontFamily
                font.pixelSize: Style.font.bodySmall
              }
              Text {
                id: volumePct
                text: root.hostWidget ? root.hostWidget.pct(root.optV >= 0 ? root.optV : root.volume) : "-"
                color: root.bar.foreground
                font.family: root.bar.fontFamily
                font.pixelSize: Style.font.bodySmall
              }
            }
            PanelSlider {
              bar: root.bar
              width: parent.width
              minimum: 0
              maximum: 1
              step: 0.05
              value: root.optV >= 0 ? root.optV : Math.max(0, root.volume)
              enabled: root.live && root.volume >= 0
              opacity: !enabled ? 0.4 : (root.muted ? 0.5 : 1.0)
              onMoved: function(v) { root.level("volume", v, false) }
              onReleased: function(v) { root.level("volume", v, true) }
              onRightClicked: if (root.hostWidget) root.hostWidget.sh("volume toggle-mute")
            }
          }

          P5Buttons {
            width: parent.width
            P5Button {
              bar: root.bar
              visible: root.volume >= 0
              text: root.muted ? "Unmute iMac" : "Mute iMac"
              onClicked: if (root.hostWidget) root.hostWidget.sh("volume toggle-mute")
            }
          }
        }

        P5Section {
          width: parent.width
          bar: root.bar
          title: "Keyboard and mouse"
          visible: root.up
          P5Switch {
            bar: root.bar
            label: "iMac keyboard and mouse"
            description: !root.inputAllowed ? "Off: the iMac cannot control this computer"
                         : (root.inputActive ? "On: the iMac's keyboard and mouse are controlling this computer"
                         : "On: on the iMac, press Ctrl+Alt+Shift+Esc to take control")
            checked: root.inputAllowed
            onClicked: if (root.hostWidget) root.hostWidget.sh("input toggle")
          }
        }

        P5Section {
          width: parent.width
          bar: root.bar
          title: "Files"
          visible: root.up
          P5Switch {
            bar: root.bar
            label: "File exchange"
            description: root.filesLocked ? "Off: this sender runs with --no-files"
                         : (root.filesOn ? "On: " + (root.st.files.drop_folder || "") : "Off: applies from the next connection")
            checked: root.filesOn
            enabled: !root.filesLocked
            opacity: enabled ? 1.0 : 0.5
            onClicked: if (root.hostWidget) root.hostWidget.sh("files toggle")
          }
          P5Buttons {
            width: parent.width
            P5Button {
              bar: root.bar
              text: "Open folder"
              onClicked: if (root.hostWidget) root.hostWidget.sh("files open")
            }
            P5Button {
              bar: root.bar
              visible: !root.folderLocked
              text: "Change folder…"
              onClicked: { if (root.hostWidget) root.hostWidget.folderPrompt(); root.close() }
            }
          }
        }

        P5Section {
          width: parent.width
          bar: root.bar
          title: "Panelin5K"
          P5Buttons {
            width: parent.width
            P5Button {
              bar: root.bar
              visible: !root.up
              text: "Start sender"
              onClicked: root.bar.run("systemctl --user start panelin5k-sender.service")
            }
            P5Button {
              bar: root.bar
              visible: root.up
              text: "Stop sender"
              onClicked: root.bar.run("systemctl --user stop panelin5k-sender.service")
            }
            P5Button {
              bar: root.bar
              text: "Show log…"
              onClicked: { root.bar.run("omarchy-launch-floating-terminal-with-presentation 'journalctl --user -u panelin5k-sender.service -n 200 -f'"); root.close() }
            }
          }
        }
      }
    }
  }
}

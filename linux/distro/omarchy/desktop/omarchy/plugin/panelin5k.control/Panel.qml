// SPDX-License-Identifier: GPL-3.0-only
import QtQuick
import qs.Commons
import qs.Ui

// The Panelin5K popup: state and numbers, then the receiver's switches in groups (receiver, keyboard
// and mouse, files), like the macOS menu. Same actions as the Omarchy menu entry and Panelin5K
// Control; everything goes through `panelin5k-ctl` on the host widget.
Panel {
  id: root
  moduleName: "panelin5k.control"
  manageIpc: false

  property var anchorItem: null
  property var hostWidget: null
  readonly property var st: hostWidget ? hostWidget.st : ({ state: "stopped" })
  readonly property string state: st && st.state ? st.state : "stopped"
  readonly property bool up: state !== "stopped"

  readonly property bool connected: state === "connected"
  readonly property bool filesOn: !!(st && st.files && st.files.on)
  readonly property bool inputAvailable: !!(st && st.input && st.input.available)
  readonly property bool inputOn: !!(st && st.input && st.input.on)

  // [label, value] pairs for the status block.
  function rows() {
    if (!hostWidget) return []
    var h = hostWidget
    var s = []
    if (connected) {
      s.push(["Sender", st.sender ? st.sender.name : "?"])
      s.push(["Display", h.num(st.refresh_hz, 2) + " Hz · " + h.num(st.updates_per_s, 1) + " updates/s"])
      s.push(["Latency", h.num(st.recv_to_present_ms_p50, 1) + " / " + h.num(st.recv_to_present_ms_p95, 1) + " ms (p50 / p95)"])
      s.push(["Link", h.num(st.gbit_s, 2) + " Gbit/s"])
      if (st.audio && st.audio.playing) s.push(["Audio", "~" + h.num(st.audio.delay_ms, 0) + " ms delay"])
    } else if (state === "pairing") {
      s.push(["Pairing", (st.pairing ? st.pairing.sender : "?") + " · code " + h.code()])
    } else if (state === "off") {
      s.push(["Status", "Receiving is off: senders are refused"])
    } else if (state === "idle") {
      s.push(["Status", "Waiting for a sender"])
    } else {
      s.push(["Status", "The receiver is not running"])
    }
    if (up) {
      s.push(["Brightness", h.pct(st.brightness)])
      s.push(["Volume", h.pct(st.volume ? st.volume.value : undefined) + (st.volume && st.volume.muted ? " (muted)" : "")])
      s.push(["Workspace", st.workspace_now ? String(st.workspace_now) : "-"])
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
            text: "\uf120"
            color: root.bar.foreground
            font.family: root.bar.fontFamily
            font.pixelSize: Style.font.title
          }
          Text {
            id: title
            width: parent.width - icon.width - stateText.width - parent.spacing * 2
            text: "Panelin5K Receiver"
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
            color: root.connected || root.state === "pairing" ? root.bar.foreground : Qt.darker(root.bar.foreground, 1.6)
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
                width: Style.space(84)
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
          title: "Receiver"
          visible: root.up
          P5Switch {
            bar: root.bar
            label: "Receiving"
            description: root.st.receiving ? "On: senders can connect" : "Off: senders are refused"
            checked: !!root.st.receiving
            onClicked: if (root.hostWidget) root.hostWidget.sh("receiving toggle")
          }
          P5Switch {
            bar: root.bar
            label: "Stats overlay"
            description: root.st.overlay ? "On: shown on this screen" : "Off"
            checked: !!root.st.overlay
            onClicked: if (root.hostWidget) root.hostWidget.sh("overlay toggle")
          }
          P5Buttons {
            width: parent.width
            P5Button {
              bar: root.bar
              visible: root.connected
              text: "Disconnect"
              onClicked: if (root.hostWidget) root.hostWidget.sh("disconnect")
            }
          }
        }

        P5Section {
          width: parent.width
          bar: root.bar
          title: "Keyboard and mouse"
          visible: root.inputAvailable
          P5Switch {
            bar: root.bar
            label: "Control the sender"
            description: root.inputOn ? "On: this keyboard and mouse drive the sender (Ctrl+Alt+Shift+Esc gives them back)"
                                      : "Off: use this keyboard and mouse on the sender (or press Ctrl+Alt+Shift+Esc)"
            checked: root.inputOn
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
            description: !root.connected ? "Switch on while a sender is connected"
                         : (root.filesOn ? "On: " + (root.st.files.drop_folder || "") : "Off")
            checked: root.filesOn
            enabled: root.connected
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
              visible: !(root.st.files && root.st.files.folder_locked)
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
              text: "Start receiver"
              onClicked: root.bar.run("systemctl --user start panelin5k-receiver.service")
            }
            P5Button {
              bar: root.bar
              text: "Control app…"
              onClicked: { root.bar.run("panelin5k-control"); root.close() }
            }
          }
        }
      }
    }
  }
}

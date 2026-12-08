--!nonstrict
-- Panelin5K sender popup for the Noctalia shell (CachyOS).
--
-- The same content, groups and actions as the Omarchy panel: state and numbers, then Connection
-- (auto-connect, connect/disconnect, pairing code), the iMac's screen and sound (brightness, volume,
-- mute), Keyboard and mouse, Files (drop folder) and Panelin5K (start/stop the service, the log).
-- A switch is a full-width button: filled with a tick when on, outlined with an empty box when off,
-- and the line under it says in words what on or off means.

local BIN = "@BIN@"

local status = noctalia.state.get("status") or { state = "stopped" }
local opened = false

-- Local slider positions while the user drags. Cleared when the receiver's echo arrives.
local optB = nil
local optV = nil
local lastB = nil
local lastV = nil

local function state()
  if type(status) == "table" and type(status.state) == "string" then
    return status.state
  end
  return "stopped"
end

local function up()
  return state() ~= "stopped"
end

local function live()
  return state() == "connected"
end

local function sending()
  return type(status) == "table" and status.sending == true
end

local function autoconnect()
  return not (type(status) == "table" and status.autoconnect == false)
end

-- File exchange: on/off from the next connection; locked when the sender runs with --no-files.
local function filesOn()
  return type(status) == "table" and type(status.files) == "table" and status.files.on == true
end

-- The iMac's keyboard and mouse driving this desktop: allowed (default on) and in use right now.
local function inputAllowed()
  return not (type(status) == "table" and type(status.input) == "table" and status.input.allowed == false)
end

local function inputActive()
  return type(status) == "table" and type(status.input) == "table" and status.input.active == true
end

local function filesLocked()
  return type(status) == "table" and type(status.files) == "table" and status.files.locked == true
end

local function folderLocked()
  return type(status) == "table" and type(status.files) == "table" and status.files.folder_locked == true
end

local function dropFolder()
  if type(status) == "table" and type(status.files) == "table" and type(status.files.drop_folder) == "string" then
    return status.files.drop_folder
  end
  return ""
end

local function receiverName()
  if type(status) == "table" and type(status.receiver) == "table" and type(status.receiver.name) == "string" then
    return status.receiver.name
  end
  return "the iMac"
end

local function num(v, digits)
  if type(v) == "number" then
    return string.format("%." .. digits .. "f", v)
  end
  return "-"
end

-- Latency in frames of a 60 Hz display (the sender sends it already rounded to 0.1); milliseconds only in debug mode.
local function frames(v)
  if type(v) ~= "number" then return "-" end
  local t = (v == math.floor(v)) and string.format("%d", v) or string.format("%.1f", v)
  return t .. (v == 1 and " frame" or " frames")
end

local function pct(v)
  if type(v) == "number" and v >= 0 then
    return tostring(math.floor(v * 100 + 0.5)) .. "%"
  end
  return "-"
end

local function brightness()
  if type(status) == "table" and type(status.brightness) == "number" then
    return status.brightness
  end
  return -1
end

local function volume()
  if type(status) == "table" and type(status.volume) == "table" and type(status.volume.value) == "number" then
    return status.volume.value
  end
  return -1
end

local function muted()
  return type(status) == "table" and type(status.volume) == "table" and status.volume.muted == true
end

local function displaySize()
  local d = type(status) == "table" and status.display or nil
  if type(d) == "table" and type(d.w) == "number" and type(d.h) == "number" then
    return d.w .. "x" .. d.h
  end
  return "?"
end

local function detailRow(label, value)
  return ui.row({ gap = 8, align = "center" }, {
    ui.label({ text = label, width = 68, fontSize = 11, color = "on_surface_variant", maxLines = 1 }),
    ui.label({ text = value, fontSize = 12, flexGrow = 1, maxLines = 3 }),
  })
end

local function detailRows()
  local rows = {}
  local st = state()
  if st == "connected" then
    local x = type(status.stats) == "table" and status.stats or {}
    table.insert(rows, detailRow("Receiver", receiverName()))
    table.insert(rows, detailRow("Display", (status.output or "?") .. " · " .. displaySize() .. " @ " .. num(x.refresh_hz, 2) .. " Hz"))
    table.insert(rows, detailRow("Frames", num(x.fps, 0) .. "/s · " .. num(x.gbit_s, 2) .. " Gbit/s"))
    local au = type(status.audio_stats) == "table" and status.audio_stats or nil
    if au ~= nil then
      local text
      if not au.on then
        text = "off"
      elseif type(au.packets_s) == "number" and au.packets_s > 0 then
        text = "sending, " .. au.packets_s .. " packets/s"
      else
        text = "nothing playing on this desktop"
      end
      if au.on and muted() then
        text = text .. " (muted on the iMac)"
      end
      table.insert(rows, detailRow("Audio", text))
    end
    table.insert(rows, detailRow("Latency", frames(x.latency_frames)))
    if x.debug then
      table.insert(rows, detailRow("Debug", num(x.e2e_ms_p50, 1) .. " ms typical, " .. num(x.e2e_ms_p95, 1) .. " ms worst"))
    end
  elseif st == "pairing" then
    local who = type(status.pairing) == "table" and status.pairing.receiver or receiverName()
    table.insert(rows, detailRow("Pairing", "Type the 6-digit code shown on " .. who))
  elseif st == "connecting" then
    table.insert(rows, detailRow("Status", "Connecting to " .. receiverName() .. "…"))
  elseif st == "off" then
    local d = type(status.detail) == "string" and (": " .. status.detail) or ""
    table.insert(rows, detailRow("Status", "Sending is off" .. d))
  elseif st == "searching" then
    local d = type(status.detail) == "string" and (": " .. status.detail) or ""
    table.insert(rows, detailRow("Status", "Looking for an iMac on the Thunderbolt cable" .. d))
  else
    table.insert(rows, detailRow("Status", "The sender is not running"))
  end
  return rows
end

-- A titled group: separator, small heading, then its rows.
local function section(title, children)
  local rows = {
    ui.separator({}),
    ui.label({ text = string.upper(title), fontSize = 11, fontWeight = "bold", color = "on_surface_variant" }),
  }
  for _, c in ipairs(children) do
    table.insert(rows, c)
  end
  return ui.column({ gap = 6 }, rows)
end

-- An on/off row: a full-width button (filled and ticked when on, outlined and empty when off) with a line below
-- that says what it means.
local function switchRow(text, on, description, callback)
  return ui.column({ gap = 2 }, {
    ui.button({
      text = text,
      glyph = on and "checkbox" or "square",
      variant = on and "primary" or "outline",
      controlSize = "sm",
      flexGrow = 1,
      onClick = callback,
    }),
    ui.label({ text = description, fontSize = 11, color = "on_surface_variant", maxLines = 3 }),
  })
end

-- Two buttons side by side, each half the width (one alone fills the row).
local function buttonRow(buttons)
  for _, b in ipairs(buttons) do
    b.flexGrow = 1
  end
  return ui.row({ gap = 8 }, buttons)
end

local function levelSection(label, minimum, value, enabled, mutedNote, callback)
  local title = mutedNote and (label .. " (muted on the iMac)") or label
  return ui.column({ gap = 4 }, {
    ui.row({ align = "center", justify = "space_between" }, {
      ui.label({ text = title, fontSize = 12 }),
      ui.label({ text = pct(value), fontSize = 12 }),
    }),
    ui.slider({
      min = minimum,
      max = 1,
      step = 0.05,
      value = math.max(0, value),
      enabled = enabled,
      onChange = callback,
    }),
  })
end

local function groups()
  local g = {}
  if up() then
    local connection = {
      switchRow("Connect automatically", autoconnect(),
        autoconnect() and "On: connects when the iMac is found" or "Off: connect from here", "onToggleAutoconnect"),
    }
    local buttons = {
      ui.button({
        text = sending() and "Disconnect" or "Connect",
        glyph = sending() and "link-off" or "link",
        variant = sending() and "outline" or "primary",
        controlSize = "sm",
        onClick = "onToggleSending",
      }),
    }
    if state() == "pairing" then
      table.insert(buttons, ui.button({
        text = "Enter code…",
        glyph = "keyboard",
        variant = "primary",
        controlSize = "sm",
        onClick = "onEnterCode",
      }))
    end
    table.insert(connection, buttonRow(buttons))
    table.insert(g, section("Connection", connection))
  end

  if live() then
    local b = optB ~= nil and optB or brightness()
    local v = optV ~= nil and optV or volume()
    local screen = {
      levelSection("Brightness", 0.02, b, brightness() >= 0, false, "onBrightness"),
      levelSection("Volume", 0, v, volume() >= 0, muted(), "onVolume"),
    }
    if volume() >= 0 then
      table.insert(screen, buttonRow({
        ui.button({
          text = muted() and "Unmute iMac" or "Mute iMac",
          glyph = muted() and "volume-off" or "volume",
          variant = "outline",
          controlSize = "sm",
          onClick = "onToggleMute",
        }),
      }))
    end
    table.insert(g, section("iMac screen and sound", screen))
  end

  if up() then
    local allowed = inputAllowed()
    local note
    if not allowed then
      note = "Off: the iMac cannot control this computer"
    elseif inputActive() then
      note = "On: the iMac's keyboard and mouse are controlling this computer"
    else
      note = "On: on the iMac, press Ctrl+Alt+Shift+Esc to take control"
    end
    table.insert(g, section("Keyboard and mouse", {
      switchRow("iMac keyboard and mouse", allowed, note, "onToggleInput"),
    }))

    local note2
    if filesLocked() then
      note2 = "Off: this sender runs with --no-files"
    elseif filesOn() then
      note2 = "On: " .. dropFolder()
    else
      note2 = "Off: applies from the next connection"
    end
    local filesButtons = {
      ui.button({ text = "Open folder", glyph = "folder", variant = "outline", controlSize = "sm", onClick = "onOpenDropFolder" }),
    }
    if not folderLocked() then
      table.insert(filesButtons, ui.button({ text = "Change folder…", glyph = "folder-cog", variant = "outline", controlSize = "sm", onClick = "onChangeDropFolder" }))
    end
    table.insert(g, section("Files", {
      switchRow("File exchange", filesOn() and not filesLocked(), note2, "onToggleFiles"),
      buttonRow(filesButtons),
    }))
  end

  local service = {}
  if up() then
    table.insert(service, ui.button({ text = "Stop sender", glyph = "player-stop", variant = "destructive", controlSize = "sm", onClick = "onStopSender" }))
  else
    table.insert(service, ui.button({ text = "Start sender", glyph = "player-play", variant = "primary", controlSize = "sm", onClick = "onStartSender" }))
  end
  table.insert(service, ui.button({ text = "Show log…", glyph = "list", variant = "outline", controlSize = "sm", onClick = "onOpenLog" }))
  table.insert(g, section("Panelin5K", { buttonRow(service) }))
  return g
end

local function render()
  local body = {
    ui.row({ align = "center", gap = 8 }, {
      ui.glyph({ name = "device-desktop-share", size = 20, color = "primary" }),
      ui.label({ text = "Panelin5K Sender", fontSize = 16, fontWeight = "bold", flexGrow = 1 }),
      ui.label({ text = string.upper(state()), fontSize = 11, fontWeight = "bold", color = "on_surface_variant" }),
      ui.button({ glyph = "x", variant = "ghost", controlSize = "sm", tooltip = "Close", onClick = "onClosePanel" }),
    }),
    ui.column({ gap = 3 }, detailRows()),
  }
  for _, g in ipairs(groups()) do
    table.insert(body, g)
  end
  panel.render(ui.column({ gap = 10 }, body))
end

noctalia.state.watch("status", function(value)
  local st = value or { state = "stopped" }
  local b = type(st.brightness) == "number" and st.brightness or nil
  if b ~= lastB then
    optB = nil
    lastB = b
  end
  local v = type(st.volume) == "table" and st.volume.value or nil
  if v ~= lastV then
    optV = nil
    lastV = v
  end
  status = st
  if opened then
    render()
  end
end)

function onOpen(_context)
  opened = true
  status = noctalia.state.get("status") or { state = "stopped" }
  optB = nil
  optV = nil
  render()
end

function onClose()
  opened = false
end

function onBrightness(value)
  local v = tonumber(value) or 0
  optB = v
  noctalia.runAsync(BIN .. " ctl brightness " .. math.floor(v * 100 + 0.5) .. "%")
  render()
end

function onVolume(value)
  local v = tonumber(value) or 0
  optV = v
  noctalia.runAsync(BIN .. " ctl volume " .. math.floor(v * 100 + 0.5) .. "%")
  render()
end

function onToggleSending()
  noctalia.runAsync(BIN .. " ctl " .. (sending() and "disconnect" or "connect"))
end

function onToggleAutoconnect()
  noctalia.runAsync(BIN .. " ctl autoconnect toggle")
end

function onToggleInput()
  noctalia.runAsync(BIN .. " ctl input toggle")
end

function onToggleFiles()
  noctalia.runAsync(BIN .. " ctl files toggle")
end

function onChangeDropFolder()
  noctalia.runInTerminal(BIN .. " ctl files folder --ask; printf '\\nPress Enter to close…'; read -r _")
end

function onOpenDropFolder()
  noctalia.runAsync(BIN .. " ctl files open")
end

function onToggleMute()
  noctalia.runAsync(BIN .. " ctl volume toggle-mute")
end

function onEnterCode()
  noctalia.runInTerminal(BIN .. " ctl pair; printf '\\nPress Enter to close…'; read -r _")
  panel.close()
end

function onStartSender()
  noctalia.runAsync("systemctl --user start panelin5k-sender.service")
end

function onStopSender()
  noctalia.runAsync("systemctl --user stop panelin5k-sender.service || " .. BIN .. " ctl quit")
end

function onOpenLog()
  noctalia.runInTerminal("journalctl --user -u panelin5k-sender.service -n 200 -f")
  panel.close()
end

function onClosePanel()
  panel.close()
end

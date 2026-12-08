--!nonstrict
-- Panelin5K sender bar widget for the Noctalia shell (CachyOS).
--
-- Layout and gestures match the Omarchy bar widget:
--   left click    the panel (connect/disconnect, sliders, start/stop, log)
--   middle click  the pairing prompt
--   scroll        the iMac's brightness while connected
-- The icon is primary while connected or pairing, secondary while looking, and muted when the
-- sender is stopped or sending is off.

local BIN = "@BIN@"

local status = noctalia.state.get("status") or { state = "stopped" }

local function state()
  if type(status) == "table" and type(status.state) == "string" then
    return status.state
  end
  return "stopped"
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

local function summary()
  local st = state()
  if st == "stopped" then
    return "Panelin5K: the sender is not running"
  elseif st == "off" then
    local d = type(status.detail) == "string" and (" (" .. status.detail .. ")") or ""
    return "Panelin5K: sending is off" .. d
  elseif st == "pairing" then
    local who = type(status.pairing) == "table" and status.pairing.receiver or receiverName()
    return "Panelin5K: type the code shown on " .. who
  elseif st == "connecting" then
    return "Panelin5K: connecting to " .. receiverName()
  elseif st == "connected" then
    local s = type(status.stats) == "table" and status.stats or {}
    return "Panelin5K: " .. receiverName() .. " (" .. (status.output or "?") .. ")\n"
      .. num(s.fps, 0) .. " frames/s, " .. num(s.gbit_s, 2) .. " Gbit/s\n"
      .. "Latency " .. frames(s.latency_frames)
      .. (s.debug and (" (debug: " .. num(s.e2e_ms_p50, 1) .. " ms typical, " .. num(s.e2e_ms_p95, 1) .. " ms worst)") or "")
  end
  local d = type(status.detail) == "string" and ("\n" .. status.detail) or ""
  return "Panelin5K: looking for an iMac" .. d
end

local function render()
  local st = state()
  barWidget.setGlyph("device-desktop-share")
  barWidget.setText(st == "pairing" and "code?" or "")
  if st == "connected" or st == "pairing" then
    barWidget.setGlyphColor("primary")
    barWidget.setColor("primary")
  elseif st == "searching" or st == "connecting" then
    -- Normal foreground, like the Omarchy widget: only off/stopped are dimmed.
    barWidget.setGlyphColor("on_surface")
    barWidget.setColor("on_surface")
  else
    barWidget.setGlyphColor("on_surface_variant")
    barWidget.setColor("on_surface_variant")
  end
  barWidget.setTooltip(summary() .. "\nClick: panel · middle: pairing code · scroll: iMac brightness")
end

noctalia.state.watch("status", function(value)
  status = value or { state = "stopped" }
  render()
end)

function update()
  noctalia.setUpdateInterval(1000)
  render()
end

function onClick()
  noctalia.togglePanel("panelin5k/sender:panel")
end

function onRightClick()
  noctalia.togglePanel("panelin5k/sender:panel")
end

function onMiddleClick()
  if state() == "pairing" then
    noctalia.runInTerminal(BIN .. " ctl pair; printf '\\nPress Enter to close…'; read -r _")
  else
    noctalia.notify("Panelin5K", "No pairing in progress. The sender asks for a code the first time it finds an iMac.")
  end
end

function onScroll(axis, steps)
  if axis ~= "vertical" or state() ~= "connected" then
    return
  end
  -- Negative steps scroll up; scrolling up brightens, matching the Omarchy widget.
  local delta = steps < 0 and "+5%" or "-5%"
  noctalia.runAsync(BIN .. " ctl brightness " .. delta)
end

render()

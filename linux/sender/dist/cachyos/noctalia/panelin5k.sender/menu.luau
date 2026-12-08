--!nonstrict
-- Panelin5K sender launcher provider for the Noctalia shell (CachyOS).
--
-- This is the CachyOS equivalent of the Omarchy menu entry: `/p5k` in the launcher, and the
-- actions are also part of the global search. The same entries as the Omarchy menu, with the
-- same conditions (Connect while running and idle, Disconnect while sending, and so on).

local BIN = "@BIN@"

local status = noctalia.state.get("status") or { state = "stopped" }

local function state()
  if type(status) == "table" and type(status.state) == "string" then
    return status.state
  end
  return "stopped"
end

local function sending()
  return type(status) == "table" and status.sending == true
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

local function stateSummary()
  local st = state()
  if st == "connected" then
    local x = type(status.stats) == "table" and status.stats or {}
    return "connected to " .. receiverName() .. " · " .. num(x.fps, 0) .. " fps · " .. frames(x.latency_frames) .. (x.debug and (" (" .. num(x.e2e_ms_p50, 1) .. " ms)") or "")
  elseif st == "pairing" then
    return "pairing · type the code shown on the iMac"
  elseif st == "connecting" then
    return "connecting to " .. receiverName()
  elseif st == "off" then
    return "sending is off"
  elseif st == "searching" then
    return "looking for an iMac on Thunderbolt"
  end
  return "the sender is not running"
end

local function serviceEnabled()
  return noctalia.fileExists(noctalia.expandPath("~/.config/systemd/user/graphical-session.target.wants/panelin5k-sender.service"))
end

local function actions()
  local st = state()
  local rows = {}

  table.insert(rows, {
    id = "panel",
    title = "Open the Panelin5K panel",
    subtitle = "Panelin5K Sender · " .. stateSummary(),
    glyph = "device-desktop-share",
  })

  if st ~= "stopped" then
    table.insert(rows, sending() and {
      id = "disconnect",
      title = "Disconnect",
      subtitle = "Panelin5K · stop sending to " .. receiverName(),
      glyph = "link-off",
    } or {
      id = "connect",
      title = "Connect",
      subtitle = "Panelin5K · send this desktop to " .. receiverName(),
      glyph = "link",
    })
  end

  if st == "pairing" then
    table.insert(rows, {
      id = "pair",
      title = "Enter the pairing code…",
      subtitle = "Panelin5K · type the 6 digits shown on the iMac",
      glyph = "keyboard",
    })
  end

  if st ~= "stopped" then
    table.insert(rows, {
      id = "status",
      title = "Status",
      subtitle = "Panelin5K · " .. stateSummary(),
      glyph = "list",
    })
    table.insert(rows, {
      id = "stop",
      title = "Stop the sender",
      subtitle = "Panelin5K · systemctl --user stop panelin5k-sender.service",
      glyph = "player-stop",
    })
  else
    table.insert(rows, {
      id = "start",
      title = "Start the sender",
      subtitle = "Panelin5K · systemctl --user start panelin5k-sender.service",
      glyph = "player-play",
    })
  end

  if st ~= "stopped" then
    local on = type(status) == "table" and type(status.files) == "table" and status.files.on == true
    table.insert(rows, {
      id = "files",
      title = "Exchange files (drop folder)",
      subtitle = "Panelin5K · " .. (on and "on" or "off") .. ", from the next connection",
      glyph = on and "checkbox" or "square",
    })
    table.insert(rows, {
      id = "folder",
      title = "Change the drop folder…",
      subtitle = "Panelin5K · asks for a path; used from the next connection",
      glyph = "folder-cog",
    })
    table.insert(rows, {
      id = "dropfolder",
      title = "Open the drop folder",
      subtitle = "Panelin5K · files dropped there appear on the iMac",
      glyph = "folder",
    })
  end

  local enabled = serviceEnabled()
  table.insert(rows, {
    id = "autostart",
    title = "Start at login",
    subtitle = "Panelin5K · " .. (enabled and "on" or "off"),
    glyph = enabled and "checkbox" or "square",
  })

  table.insert(rows, {
    id = "forget",
    title = "Forget paired iMacs…",
    subtitle = "Panelin5K · list the stored keys and forget all of them",
    glyph = "trash",
  })
  table.insert(rows, {
    id = "log",
    title = "Open the log",
    subtitle = "Panelin5K · journalctl --user -u panelin5k-sender.service -f",
    glyph = "terminal",
  })
  table.insert(rows, {
    id = "support",
    title = "Support Panelin5K ☕",
    subtitle = "Panelin5K · ko-fi.com/nextuse",
    glyph = "heart",
  })
  return rows
end

function onQuery(text)
  local query = noctalia.string.trim(text or "")
  local results = {}
  for _, row in ipairs(actions()) do
    local score = 0
    if query ~= "" then
      score = noctalia.fuzzyScore(query, row.title .. " " .. row.subtitle)
    end
    if score ~= nil then
      row.score = score
      table.insert(results, row)
    end
  end
  if #results == 0 then
    table.insert(results, {
      id = "",
      title = "No Panelin5K action matches",
      subtitle = "Panelin5K Sender",
      glyph = "device-desktop-share",
    })
  end
  launcher.setResults(text, results)
end

function onActivate(id)
  if id == "panel" then
    noctalia.togglePanel("panelin5k/sender:panel")
  elseif id == "connect" then
    noctalia.runAsync(BIN .. " ctl connect")
  elseif id == "disconnect" then
    noctalia.runAsync(BIN .. " ctl disconnect")
  elseif id == "pair" then
    noctalia.runInTerminal(BIN .. " ctl pair; printf '\\nPress Enter to close…'; read -r _")
  elseif id == "status" then
    noctalia.runInTerminal(BIN .. " ctl status; printf '\\nPress Enter to close…'; read -r _")
  elseif id == "start" then
    noctalia.runAsync("systemctl --user start panelin5k-sender.service")
  elseif id == "stop" then
    noctalia.runAsync("systemctl --user stop panelin5k-sender.service || " .. BIN .. " ctl quit")
  elseif id == "files" then
    noctalia.runAsync(BIN .. " ctl files toggle")
  elseif id == "folder" then
    noctalia.runInTerminal(BIN .. " ctl files folder --ask; printf '\\nPress Enter to close…'; read -r _")
  elseif id == "dropfolder" then
    noctalia.runAsync(BIN .. " ctl files open")
  elseif id == "autostart" then
    noctalia.runAsync("if systemctl --user -q is-enabled panelin5k-sender.service; then systemctl --user disable panelin5k-sender.service; else systemctl --user enable panelin5k-sender.service; fi")
  elseif id == "forget" then
    noctalia.runInTerminal(BIN .. " ctl peers; printf '\\nForget all of them? [y/N] '; read -r a; [ \"$a\" = y ] && " .. BIN .. " ctl forget all")
  elseif id == "log" then
    noctalia.runInTerminal("journalctl --user -u panelin5k-sender.service -n 200 -f")
  elseif id == "support" then
    noctalia.runAsync("xdg-open https://ko-fi.com/nextuse")
  end
end

noctalia.state.watch("status", function(value)
  status = value or { state = "stopped" }
end)

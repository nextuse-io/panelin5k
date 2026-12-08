--!nonstrict
-- Panelin5K sender state service.
--
-- One `panelin5k-send ctl subscribe` stream feeds the widget, the panel and the launcher menu through
-- Noctalia's shared plugin state. The loop reconnects by itself: when the sender is not running, when
-- it is restarted, and after the Thunderbolt session ends.

local BIN = "@BIN@"

local function shquote(s)
  return "'" .. string.gsub(s, "'", "'\\''") .. "'"
end

local function publish(line)
  local st = noctalia.json.decode(line)
  if type(st) == "table" then
    noctalia.state.set("status", st)
    noctalia.state.set("status_at", os.time())
  end
end

noctalia.state.set("status", { state = "stopped", sending = false })

local command = "while :; do " .. shquote(BIN) .. " ctl subscribe || sleep 1; done"
local streaming = false

local function start()
  if streaming then
    return
  end
  streaming = noctalia.runStream(command, publish)
  if not streaming then
    noctalia.log("panelin5k: could not start the ctl subscribe stream")
  end
end

start()

function update()
  noctalia.setUpdateInterval(5000)
  -- runStream only reports whether the process was accepted. If it could not start at load, retry.
  start()
end

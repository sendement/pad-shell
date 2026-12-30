-- One button of the mouse, held (the settings say which): the canvas goes
-- with the hand, the wheel flips the workspaces, the left button carries a
-- window and the right one sizes it, as with Super. A click without any of
-- it is the program's, given back as the button comes up.

local P = padshell
-- (This file is run again on a live session.)
for _, b in ipairs(P.hold_binds or {}) do pcall(b.remove, b) end
for _, s in ipairs(P.hold_subs or {}) do pcall(s.remove, s) end
P.hold_binds, P.hold_subs, P.held = {}, {}, nil
if P.unseen then hl.config({ cursor = { invisible = false } }) end
P.unseen = nil

-- So far (px) before it is meant; how much further than the hand the map
-- goes; from workspace to workspace where there is no canvas; px a ms that
-- are a throw.
local MEANT, GAIN, DESK, THROWN = 6, 1.5, 300, 1.2
-- The canvas counts in px of a touchpad: so many are a screen (canvas.lua).
local WIDE, HIGH = 300, 220
-- As often as can be: a frame of a fast screen (180 Hz: 5.6 ms) shows what
-- the last step left, and with steps of 3 ms had now one of them in it, now
-- two. (With what a step takes itself they are this far apart.)
local TICK, APART = 1, 1.2
-- The hand's own unevenness is spread over so long (ms). The map's shell is
-- told by its socket: every so many steps only.
local EVEN, TOLD = 8, 4
-- Held still for so long (ms): the mouse is gone, its battery flat.
local GONE = 10000
-- This near the screen's edge (px) the pointer goes on from the other side.
local EDGE = 24
-- Buttons a mouse may have but the left and the right one.
local FIRST, LAST = 274, 287

local function tell(what) hl.dispatch(hl.dsp.event("pad-shell-swipe " .. what)) end

-- The workspace beside; past the last one an empty one, but one only.
local function desk(way)
    -- (Leftwards comes the next.)
    if P.desks_held then return tell("step " .. -way) end
    local ws = hl.get_active_workspace()
    if not ws or not ws.id or ws.id <= 0 then return end
    if way < 0 and ws.id == 1 then return end
    if way > 0 and #hl.get_workspace_windows(ws.id) == 0 then
        local more = false
        for _, o in ipairs(hl.get_workspaces()) do more = more or o.id > ws.id end
        if not more then return end
    end
    hl.dispatch(hl.dsp.focus({ workspace = way > 0 and "r+1" or "r-1" }))
end

local function size(m)
    local s = m.scale or 1
    local w, h = m.width / s, m.height / s
    if (m.transform or 0) % 2 == 1 then w, h = h, w end
    return w, h
end

-- What goes with the hand: as fingers on the touchpad would have it. The
-- canvas under the pointer, like paper: `paper`. Else that stays where it is,
-- out of sight.
local function goes()
    local C, m = P.canvas, hl.get_active_monitor()
    if C and m and C.wanted and C.wanted() then
        local w, h = size(m)
        local map = P.desks_held
        local gain = map and GAIN or 1
        local kx, ky = gain * WIDE / w, gain * HIGH / h
        local r = C.ride(THROWN)
        local function e(dx, dy, t) return { delta = { x = dx * kx, y = dy * ky }, time_ms = t } end
        return {
            paper = not map and { x = m.x, y = m.y, w = w, h = h } or nil,
            start = function(t) r.start(e(0, 0, t)) end,
            go = function(dx, dy, t) r.update(e(dx, dy, t)) end,
            finish = function(t) r.finish(e(0, 0, t)) end,
        }
    end
    if P.desks_held then
        return {
            start = function() end,
            go = function(dx) tell(string.format("by %.2f", dx * GAIN * WIDE / 1920)) end,
            finish = function() tell("end 0") end,
        }
    end
    local x = 0
    return {
        start = function() end,
        go = function(dx)
            x = x + dx
            while math.abs(x) >= DESK do
                local way = x > 0 and 1 or -1
                x = x - way * DESK
                desk(-way)
            end
        end,
        finish = function() end,
    }
end

local function unseen(on)
    if P.unseen == on then return end
    P.unseen = on
    hl.config({ cursor = { invisible = on or false } })
end

local function stop(g)
    if g.ride then
        if g.ride.paper and (g.dx ~= 0 or g.dy ~= 0) then g.ride.go(g.dx, g.dy, g.t + EVEN) end
        g.ride.finish(g.t)
    end
    g.ride = nil
    unseen(nil)
end

local up
local function tick(g)
    g.t = g.t + APART
    local C = P.canvas or {}
    -- A window is in hand, or just let go: the pointer is its.
    if g.busy or C.grab or C.haul then
        local q = hl.get_cursor_pos()
        if q then g.x, g.y = q.x, q.y end
        g.last = g.t
        return
    end
    local q = hl.get_cursor_pos()
    if not q then return end
    local dx, dy = q.x - g.x, q.y - g.y
    local paper = g.ride and g.ride.paper
    if g.ride and not paper then
        g.n = (g.n or 0) + 1
        if g.n % TOLD ~= 0 then return end
    end
    if dx == 0 and dy == 0 and not (paper and (g.dx ~= 0 or g.dy ~= 0)) then
        if g.t - g.last > GONE then
            g.used = true
            up()
        end
        return
    end
    g.last = g.t
    if not g.used and math.abs(dx) + math.abs(dy) < MEANT then return end
    g.used = true
    if not g.ride then
        g.ride = goes()
        g.dx, g.dy = 0, 0
        g.ride.start(g.t)
        if not g.ride.paper then unseen(true) end
    end
    local p = g.ride.paper
    if not p then
        g.ride.go(dx, dy, g.t)
        return hl.dispatch(hl.dsp.cursor.move({ x = g.x, y = g.y }))
    end
    -- A part of what is left to go; the last px at once.
    g.dx, g.dy = g.dx + dx, g.dy + dy
    local k = math.abs(g.dx) + math.abs(g.dy) < 1 and 1 or 1 - math.exp(-APART / EVEN)
    local sx, sy = g.dx * k, g.dy * k
    g.dx, g.dy = g.dx - sx, g.dy - sy
    g.ride.go(sx, sy, g.t)
    g.x, g.y = q.x, q.y
    -- There is no edge to come to.
    local x, y = q.x - p.x, q.y - p.y
    local function round(v, long)
        if v < EDGE then return long - 2 * EDGE elseif v > long - EDGE then return 2 * EDGE end
        return v
    end
    local nx, ny = round(x, p.w), round(y, p.h)
    if nx == x and ny == y then return end
    g.x, g.y = math.floor(p.x + nx), math.floor(p.y + ny)
    hl.dispatch(hl.dsp.cursor.move({ x = g.x, y = g.y }))
end

-- With the button down only.
local extra = {}
local function extras(on)
    for _, b in ipairs(extra) do b:set_enabled(on) end
end

local own, chord
-- A game with all of the screen has its buttons to itself.
local function look()
    if not own or P.held then return end
    local w, m, C = hl.get_active_window(), hl.get_active_monitor(), P.canvas
    local game = w and (w.fullscreen or 0) ~= 0 and C and C.is_playing and C.is_playing(w) or m and P.is_game(m)
    if own.game == game then return end
    own.game = game
    for _, b in ipairs(own) do b:set_enabled(not game) end
end

local function down()
    local p = hl.get_cursor_pos()
    if not p then return end
    -- (The one before never came up.)
    if P.held then
        P.held.used = true
        up()
    end
    local g = { x = p.x, y = p.y, t = 1000, last = 1000 }
    P.held = g
    extras(true)
    g.timer = hl.timer(function()
        if P.held == g then tick(g) else g.timer:set_enabled(false) end
    end, { timeout = TICK, type = "repeat" })
end

function up()
    local g = P.held
    if not g then return end
    P.held = nil
    g.timer:set_enabled(false)
    extras(false)
    stop(g)
    look()
    if g.used or chord.mods then return end
    -- Not from within the button's own event: it would not come through.
    local key = chord.key
    hl.timer(function()
        for _, s in ipairs({ "down", "up" }) do hl.dispatch(hl.dsp.send_key_state({ mods = "", key = key, state = s })) end
    end, { timeout = 10, type = "oneshot" })
end

local function bind(keys, what, o)
    local b = hl.bind(keys, what, o)
    P.hold_binds[#P.hold_binds + 1] = b
    return b
end

-- `keys`: "mouse:276", "SUPER + mouse:274"; none: nothing is held.
function P.hold(keys)
    if P.held then
        P.held.timer:set_enabled(false)
        stop(P.held)
        P.held = nil
    end
    for _, b in ipairs(P.hold_binds) do pcall(b.remove, b) end
    P.hold_binds, extra, own, chord = {}, {}, nil, nil
    P.learning = nil
    if not keys or keys == "" or P.theirs(keys) then return end
    local mods, key = keys:match("^(.*)%s*%+%s*(mouse:%d+)$")
    chord = { mods = mods, key = key or keys }
    own = {
        bind(keys, down, { description = "pad-shell: held, the canvas goes with the mouse" }),
        -- Whatever became of the keys and the screen meanwhile.
        bind(chord.key, up, { release = true, ignore_mods = true, locked = true, non_consuming = true, description = "pad-shell: let go" }),
    }
    local function more(k, f, o) extra[#extra + 1] = bind(k, f, o) end
    local any = { ignore_mods = true, description = "pad-shell: workspaces" }
    more("mouse_down", function() if P.held then P.held.used = true desk(-1) end end, any)
    more("mouse_up", function() if P.held then P.held.used = true desk(1) end end, any)
    -- With Super they do so anyway.
    if not (mods or ""):upper():find("SUPER") then
        for _, b in ipairs({ { "mouse:272", hl.dsp.window.drag(), "hand_carries" }, { "mouse:273", hl.dsp.window.resize(), "hand_sizes" } }) do
            more(b[1], function()
                local g = P.held
                if not g then return end
                g.used, g.busy = true, true
                stop(g)
            end, { non_consuming = true, ignore_mods = true, description = "pad-shell: a window in hand" })
            more(b[1], b[2], { mouse = true, ignore_mods = true, description = "pad-shell: a window by the mouse" })
            more(b[1], function()
                local C = P.canvas
                if P.held and C and C[b[3]] then C[b[3]]() end
            end, { non_consuming = true, ignore_mods = true, description = "pad-shell: on the canvas" })
        end
    end
    extras(false)
    for _, b in ipairs({ "mouse:272", "mouse:273" }) do
        bind(b, function() if P.held then P.held.busy = nil end end, { release = true, non_consuming = true, ignore_mods = true, description = "pad-shell: out of the hand" })
    end
    look()
end

-- The next button pressed is told of: "pad-shell-swipe hold 276".
function P.learn_hold()
    P.hold(nil)
    local all = {}
    P.learning = all
    for n = FIRST, LAST do
        local b = hl.bind("mouse:" .. n, function()
            if P.learning ~= all then return end
            P.learning = nil
            tell("hold " .. n)
        end, { ignore_mods = true, description = "pad-shell: which button" })
        P.hold_binds[#P.hold_binds + 1] = b
    end
    -- Nobody pressed any: as it was.
    hl.timer(function() if P.learning == all then P.learning = nil tell("hold 0") end end, { timeout = 8000, type = "oneshot" })
end

for _, e in ipairs({ "window.active", "window.fullscreen", "workspace.active", "monitor.focused" }) do
    P.hold_subs[#P.hold_subs + 1] = hl.on(e, look)
end

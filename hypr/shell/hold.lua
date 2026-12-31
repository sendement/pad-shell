-- One button of the mouse, held (the settings say which): the canvas goes
-- with the hand, the wheel goes to its map and there nearer and further, the
-- left button carries a window and the right one sizes it, as with Super. A
-- click without any of it is the program's, given back as the button comes up.

local P = padshell
-- (This file is run again on a live session.)
for _, b in ipairs(P.hold_binds or {}) do pcall(b.remove, b) end
for _, s in ipairs(P.hold_subs or {}) do pcall(s.remove, s) end
P.hold_binds, P.hold_subs, P.held = {}, {}, nil
if P.unseen then hl.config({ cursor = { invisible = false } }) end
P.unseen = nil
if P.every then hl.config({ binds = { scroll_event_delay = P.every } }) end
P.every = nil

-- So far (px) before it is meant; how much further than the hand the map
-- goes; from workspace to workspace where there is no canvas; px a ms that
-- are a throw.
local MEANT, GAIN, DESK, THROWN = 6, 1.5, 300, 1.2
-- After a click of the right button the canvas keeps still for so long (ms),
-- or until the hand went so far (px): the other click of a double one.
local REST, RESTS = 40, 520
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

-- With the button down only.
local extra = {}
local function extras(on, chord)
    -- One that has the full screen loses it as Hyprland begins to size it.
    local ws = on and hl.get_active_workspace()
    local full = ws and ws.has_fullscreen
    for _, b in ipairs(extra) do
        local plain = b[2] == "plain" or b[2] == "size"
        b[1]:set_enabled(on and not (plain and chord.super) and not (b[2] == "size" and full))
    end
end

-- Hyprland lets the wheel past its binds for a while after each (300 ms): a
-- wheel that spins freely would scroll the window beneath meanwhile.
local function every(on)
    if (P.every or false) == on then return end
    if on then P.every = hl.get_config("binds.scroll_event_delay") or 300 end
    hl.config({ binds = { scroll_event_delay = on and 0 or P.every } })
    if not on then P.every = nil end
end

-- The map hears the wheel itself, by how much it turned, and is told that it
-- is in the hand; on the canvas the binds have it.
local function whose(g)
    local C = P.canvas
    local map = P.desks_held and C and C.wanted and C.wanted() or false
    if g.map == map then return end
    g.map = map
    for _, b in ipairs(extra) do if b[2] == "wheel" then b[1]:set_enabled(not map) end end
    if map or g.told then tell("hand " .. (map and 1 or 0)) end
    g.told = map
end

local up
local function tick(g)
    g.t = g.t + APART
    whose(g)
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
        if g.t - g.last > (g.map and 3 * GONE or GONE) then
            g.used = true
            up()
        end
        return
    end
    g.last = g.t
    -- A click of the right button is over, another may follow: the canvas
    -- does not go off with the little the hand moves meanwhile.
    if g.rest then
        if g.t < g.rest and math.abs(dx) + math.abs(dy) < REST then return end
        g.x, g.y, g.rest = q.x, q.y, nil
        return
    end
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

-- Each button that is held somewhere: { chord, binds }; and the one here now.
local sets, here = {}, nil
-- The button: `base`; in games over the whole screen `games`, in one of them
-- `of[class]`: "" as before it, "none" the game's.
local base, games, of = "", "", {}

local function wanted()
    local w, m, C = hl.get_active_window(), hl.get_active_monitor(), P.canvas
    -- There the pad has it all.
    if m and P.is_game(m) then return nil end
    local mine = w and C and C.is_playing and C.is_playing(w) and ((w.fullscreen or 0) ~= 0 or of[w.class]) and w.class
    local k = mine and (of[mine] or games) or ""
    if k == "" then k = base end
    return k ~= "none" and k or nil
end

local function look()
    if P.held or P.learning then return end
    local s = sets[wanted() or ""]
    if s == here then return end
    if here then for _, b in ipairs(here) do b:set_enabled(false) end end
    here = s
    if s then for _, b in ipairs(s) do b:set_enabled(true) end end
end

-- A game may have taken the mouse, and its pointer stands: the shell takes
-- the keyboard for as long (src/free.rs), and it lets go. Not for a click.
local CLICK = 120
local function freed(g)
    local w, C = hl.get_active_window(), P.canvas
    if not w or not C or not C.is_playing or not C.is_playing(w) then return end
    hl.timer(function()
        if P.held ~= g or g.used or P.desks_held then return end
        g.free = true
        tell("free 1")
    end, { timeout = CLICK, type = "oneshot" })
end

local function down()
    local p = hl.get_cursor_pos()
    if not p or not here then return end
    -- (The one before never came up.)
    if P.held then
        P.held.used = true
        up()
    end
    local g = { x = p.x, y = p.y, t = 1000, last = 1000, chord = here.chord }
    P.held = g
    extras(true, g.chord)
    if P.canvas and P.canvas.wanted and P.canvas.wanted() then every(true) end
    whose(g)
    g.timer = hl.timer(function()
        if P.held == g then tick(g) else g.timer:set_enabled(false) end
    end, { timeout = TICK, type = "repeat" })
    freed(g)
end

function up()
    local g = P.held
    if not g then return end
    P.held = nil
    g.timer:set_enabled(false)
    extras(false)
    every(false)
    if g.told then tell("hand 0") end
    if g.free then tell("free 0") end
    stop(g)
    look()
    if g.used or g.chord.mods then return end
    -- Not from within the button's own event: it would not come through.
    -- (Nor before the game has the keyboard again.)
    local key = g.chord.key
    hl.timer(function()
        for _, s in ipairs({ "down", "up" }) do hl.dispatch(hl.dsp.send_key_state({ mods = "", key = key, state = s })) end
    end, { timeout = g.free and 150 or 10, type = "oneshot" })
end

-- The wheel meanwhile: away from the hand further off, from the canvas to
-- its map (and there on: src/switcher/map.rs); towards it nearer.
-- ("mouse_up" is the wheel's top going away from the hand.)
-- Where there is no canvas: from workspace to workspace.
local OPENS = 600
local function wheel(way)
    local g, C = P.held, P.canvas
    if not g then return end
    g.used, g.last = true, g.t
    if not (C and C.wanted and C.wanted()) then return desk(-way) end
    if P.desks_held or way > 0 or not P.run or (g.opened and g.t - g.opened < OPENS) then return end
    g.opened = g.t
    stop(g)
    hl.exec_cmd(P.run .. "switcher")
end

local function bind(keys, what, o)
    local b = hl.bind(keys, what, o)
    P.hold_binds[#P.hold_binds + 1] = b
    return b
end

local function add(keys)
    if keys == "" or keys == "none" or sets[keys] or P.theirs(keys) then return end
    local mods, key = keys:match("^(.*)%s*%+%s*(mouse:%d+)$")
    local chord = { mods = mods, key = key or keys }
    chord.super = (mods or ""):upper():find("SUPER") ~= nil
    local s = {
        chord = chord,
        bind(keys, down, { description = "pad-shell: held, the canvas goes with the mouse" }),
    }
    -- Whatever became of the keys and the screen meanwhile.
    bind(chord.key, function() if P.held and P.held.chord == chord then up() end end,
        { release = true, ignore_mods = true, locked = true, non_consuming = true, description = "pad-shell: let go" })
    s[1]:set_enabled(false)
    sets[keys] = s
end

-- `keys`: "mouse:276", "SUPER + mouse:274"; "": nothing is held. `play`,
-- `each`: in games, and in some of them (above).
function P.hold(keys, play, each)
    if P.held then
        P.held.timer:set_enabled(false)
        if P.held.free then tell("free 0") end
        if P.held.told then tell("hand 0") end
        every(false)
        stop(P.held)
        P.held = nil
    end
    for _, b in ipairs(P.hold_binds) do pcall(b.remove, b) end
    P.hold_binds, extra, sets, here = {}, {}, {}, nil
    P.learning = nil
    base, games, of = keys or "", play or "", each or {}
    add(base)
    add(games)
    for _, k in pairs(of) do add(k) end
    if not next(sets) then return end
    local function more(k, f, o, kind) extra[#extra + 1] = { bind(k, f, o), kind } end
    local any = { ignore_mods = true, description = "pad-shell: the map, nearer and further" }
    more("mouse_down", function() wheel(1) end, any, "wheel")
    more("mouse_up", function() wheel(-1) end, any, "wheel")
    -- With Super they do so anyway: these are for the rest.
    for _, b in ipairs({ { "mouse:272", hl.dsp.window.drag(), "hand_carries" }, { "mouse:273", hl.dsp.window.resize(), "hand_sizes" } }) do
        more(b[1], function()
            local g = P.held
            if not g then return end
            g.used, g.busy = true, true
            stop(g)
        end, { non_consuming = true, ignore_mods = true, description = "pad-shell: a window in hand" }, "plain")
        more(b[1], b[2], { mouse = true, ignore_mods = true, description = "pad-shell: a window by the mouse" }, b[1] == "mouse:273" and "size" or "plain")
        more(b[1], function()
            local C = P.canvas
            if P.held and C and C[b[3]] then C[b[3]]() end
        end, { non_consuming = true, ignore_mods = true, description = "pad-shell: on the canvas" }, "plain")
    end
    extras(false)
    for _, b in ipairs({ "mouse:272", "mouse:273" }) do
        bind(b, function()
            local g = P.held
            if not g then return end
            g.busy = nil
            if b == "mouse:273" then g.rest = g.t + RESTS end
        end, { release = true, non_consuming = true, ignore_mods = true, description = "pad-shell: out of the hand" })
    end
    look()
end

-- The next button pressed is told of: "pad-shell-swipe hold 276", with whose
-- it is to be ("games").
function P.learn_hold(whose)
    P.hold(nil)
    local to = whose and " " .. whose or ""
    local all = { whose = whose }
    P.learning = all
    for n = FIRST, LAST do
        local b = hl.bind("mouse:" .. n, function()
            if P.learning ~= all then return end
            P.learning = nil
            tell("hold " .. n .. to)
        end, { ignore_mods = true, description = "pad-shell: which button" })
        P.hold_binds[#P.hold_binds + 1] = b
    end
    -- Nobody pressed any: as it was.
    hl.timer(function() if P.learning == all then P.learning = nil tell("hold 0" .. to) end end, { timeout = 8000, type = "oneshot" })
end

for _, e in ipairs({ "window.active", "window.fullscreen", "workspace.active", "monitor.focused" }) do
    P.hold_subs[#P.hold_subs + 1] = hl.on(e, look)
end

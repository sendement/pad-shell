-- The canvas (a setting of the PC profile): each workspace is an endless
-- plane of cells as big as the screen, the screen looks at it from above.
-- A cell holds a window or several side by side; a new one gets a cell of its
-- own by the one looked at, the others stay where they are.
--
-- A layout of Hyprland's own kind, put on the PC profile's monitors by a
-- workspace rule: the windows are really there, beyond the screen's edges.

local P = padshell
P.canvas = P.canvas or { on = false, desks = {}, rules = {} }
local C = P.canvas
local LAYOUT = "canvas"

-- A cell more than there are windows, that far the screen goes.
local BEYOND = 1
-- px of the touchpad for a screen's width, as Hyprland's own workspace swipe,
-- and for its height.
local WAY, WAY_UP = 300, 220
-- Let go faster than this (px of the touchpad a ms) it goes on to a cell;
-- so near a cell (of the screen) it is drawn to it.
local FAST, DRAWN = 0.35, 0.12
-- Where floating windows wait that would show on another monitor.
local AWAY = -20000

---------------------------------------------------------------- what is where

-- A workspace's: where the screen is (px), the cells { x, y, wins = {
-- addresses }, r = { shares } }, floating windows put away, those that left
-- the tiles and may be back.
local function desk(id)
    local d = C.desks[id]
    if not d then
        d = { cam = { x = 0, y = 0 }, cells = {}, parked = {}, left = {} }
        C.desks[id] = d
    end
    return d
end

local function cell_at(d, x, y)
    for _, c in ipairs(d.cells) do
        if c.x == x and c.y == y then return c end
    end
end

local function cell_of(d, address)
    for _, c in ipairs(d.cells) do
        for i, a in ipairs(c.wins) do
            if a == address then return c, i end
        end
    end
end

local function put_in(d, address, x, y, first)
    local c = cell_at(d, x, y)
    if not c then
        c = { x = x, y = y, wins = {}, r = {} }
        d.cells[#d.cells + 1] = c
    end
    table.insert(c.wins, first and 1 or #c.wins + 1, address)
end

local function take_out(d, address)
    local c, i = cell_of(d, address)
    if not c then return end
    table.remove(c.wins, i)
    if #c.wins == 0 then
        for n, o in ipairs(d.cells) do
            if o == c then table.remove(d.cells, n) break end
        end
    end
end

-- The free cell nearest to this one: to the right rather than below, then to
-- the left, then above.
local function free_near(d, x, y)
    if not cell_at(d, x, y) then return x, y end
    local best, bx, by
    for r = 1, 40 do
        for dy = -r, r do
            for dx = -r, r do
                if math.max(math.abs(dx), math.abs(dy)) == r and not cell_at(d, x + dx, y + dy) then
                    local side = (dy == 0 and dx > 0) and 0 or (dx == 0 and dy > 0) and 1 or (dy == 0) and 2 or (dx == 0) and 3 or 4
                    local far = (math.abs(dx) + math.abs(dy)) * 10 + side
                    if not best or far < best then best, bx, by = far, x + dx, y + dy end
                end
            end
        end
        if best then return bx, by end
    end
    return x, y
end

-- A monitor's size as windows see it.
local function size(m)
    local w, h = m.width / m.scale, m.height / m.scale
    if (m.transform or 0) % 2 == 1 then w, h = h, w end
    return w, h
end

local function round(v) return math.floor(v + 0.5) end

local function find(address)
    for _, w in ipairs(hl.get_windows()) do
        if w.address == address then return w end
    end
end

local function windows(id)
    local all = {}
    for _, w in ipairs(hl.get_workspace_windows(id)) do all[#all + 1] = w end
    return all
end

---------------------------------------------------------------- kept over a reload of the config

local file = (os.getenv("XDG_RUNTIME_DIR") or "/tmp") .. "/pad-shell-canvas-" .. (os.getenv("HYPRLAND_INSTANCE_SIGNATURE") or "")
local function save()
    local out = {}
    for id, d in pairs(C.desks) do
        out[#out + 1] = string.format("cam %d %.1f %.1f", id, d.cam.x, d.cam.y)
        for _, c in ipairs(d.cells) do
            for _, a in ipairs(c.wins) do out[#out + 1] = string.format("win %d %d %d %s", id, c.x, c.y, a) end
            for i, r in pairs(c.r) do out[#out + 1] = string.format("part %d %d %d %d %.4f", id, c.x, c.y, i, r) end
        end
        -- For the map (src/switcher/map.rs): the room of a cell, each tile's
        -- place on the plane.
        if d.area and d.sw then
            local a = d.area
            out[#out + 1] = string.format("area %d %.1f %.1f %.1f %.1f", id, a.x, a.y, a.w, a.h)
            for _, c in ipairs(d.cells) do
                for i, b in ipairs(C.tiles(c, a.w, a.h)) do
                    out[#out + 1] = string.format("tile %d %d %d %.1f %.1f %.1f %.1f %s", id, c.x, c.y, a.x + c.x * d.sw + b.x, a.y + c.y * d.sh + b.y, b.w, b.h, c.wins[i])
                end
            end
        end
        for a, p in pairs(d.parked) do out[#out + 1] = string.format("away %d %.1f %.1f %s", id, p.x, p.y, a) end
    end
    local f = io.open(file, "w")
    if not f then return end
    f:write(table.concat(out, "\n"), "\n")
    f:close()
end
C.save = save
local function save_soon()
    if C.saving then return end
    C.saving = hl.timer(function()
        C.saving = nil
        save()
    end, { timeout = 400, type = "oneshot" })
end

local function load_kept()
    local f = io.open(file, "r")
    if not f then return end
    for line in f:lines() do
        local v = {}
        for s in line:gmatch("%S+") do v[#v + 1] = s end
        local id = tonumber(v[2])
        if id and v[4] then
            local d, x, y = desk(math.floor(id)), tonumber(v[3]), tonumber(v[4])
            if v[1] == "cam" then
                d.cam = { x = x, y = y }
            elseif v[1] == "win" and v[5] then
                put_in(d, v[5], math.floor(x), math.floor(y))
            elseif v[1] == "part" and v[6] then
                local c = cell_at(d, math.floor(x), math.floor(y))
                if c then c.r[math.floor(tonumber(v[5]))] = tonumber(v[6]) end
            elseif v[1] == "away" and v[5] then
                d.parked[v[5]] = { x = x, y = y }
            end
        end
    end
    f:close()
end
if not C.read then
    C.read = true
    pcall(load_kept)
end

---------------------------------------------------------------- the layout

local function sides(v)
    if type(v) == "table" then return { l = v.left or 0, t = v.top or 0, r = v.right or 0, b = v.bottom or 0 } end
    v = tonumber(v) or 0
    return { l = v, t = v, r = v, b = v }
end

-- The windows of a cell in the room of one screen, the usual tiles: the first
-- beside the rest, those the same the other way, and so on.
local function tiles(c, w, h)
    local g, o = sides(hl.get_config("general.gaps_in")), sides(hl.get_config("general.gaps_out"))
    local x, y = o.l, o.t
    w, h = w - o.l - o.r, h - o.t - o.b
    local out, n = {}, #c.wins
    for i = 1, n do
        if i == n then
            out[i] = { x = x, y = y, w = w, h = h }
        elseif i % 2 == 1 then
            local a = (w - g.l - g.r) * (c.r[i] or 0.5)
            out[i] = { x = x, y = y, w = a, h = h }
            x, w = x + a + g.l + g.r, w - a - g.l - g.r
        else
            local a = (h - g.t - g.b) * (c.r[i] or 0.5)
            out[i] = { x = x, y = y, w = w, h = a }
            y, h = y + a + g.t + g.b, h - a - g.t - g.b
        end
    end
    return out
end

C.tiles = tiles

-- One that was tiled here, floated or was dragged, and is back: to the cell
-- under the pointer that holds it, or under its middle.
local function back_to(d, w, m, sw, sh)
    local x, y = w.at.x + w.size.x / 2, w.at.y + w.size.y / 2
    local p = hl.get_cursor_pos()
    if p and p.x >= w.at.x and p.x < w.at.x + w.size.x and p.y >= w.at.y and p.y < w.at.y + w.size.y then x, y = p.x, p.y end
    return math.floor((x - m.x + d.cam.x) / sw), math.floor((y - m.y + d.cam.y) / sh)
end

-- While the map is up those out of sight wait in a corner of the screen,
-- a bit of them on it: Hyprland gives no picture of one that is all beyond
-- the edge. The corner is one where they are on no other monitor.
local BIT = 2
local function corner(m, w, h)
    local sw, sh = size(m)
    local l, r, t, b = m.x - w + BIT, m.x + sw - BIT, m.y - h + BIT, m.y + sh - BIT
    for _, p in ipairs({ { r, b }, { l, b }, { r, t }, { l, t } }) do
        local free = true
        for _, o in ipairs(hl.get_monitors()) do
            if o.name ~= m.name then
                local ow, oh = size(o)
                if p[1] < o.x + ow and p[1] + w > o.x and p[2] < o.y + oh and p[2] + h > o.y then free = false end
            end
        end
        if free then return p[1], p[2] end
    end
    return r, b
end

local function lay(ctx)
    local a, id, m = ctx.area, nil, nil
    for _, t in ipairs(ctx.targets) do
        local ws = t.window and t.window.workspace
        if ws and ws.id then
            id, m = ws.id, ws.monitor
            break
        end
    end
    if not id then return end
    local d = desk(id)
    local sw, sh = a.w, a.h
    if m then sw, sh = size(m) end
    d.sw, d.sh = sw, sh
    d.area = { x = m and a.x - m.x or 0, y = m and a.y - m.y or 0, w = a.w, h = a.h }
    local here = {}
    for _, t in ipairs(ctx.targets) do
        if t.window then here[t.window.address] = t end
    end
    -- Gone, or no longer a tile.
    -- (Told of one by one when the config is read again: one still tiled
    -- on this workspace keeps its cell.)
    for i = #d.cells, 1, -1 do
        for _, address in ipairs({ table.unpack(d.cells[i].wins) }) do
            local w = not here[address] and find(address)
            if not here[address] and not (w and w.mapped and not w.floating and w.workspace and w.workspace.id == id) then
                take_out(d, address)
                d.left[address] = w and w.mapped and w.floating or nil
            end
        end
    end
    if #d.cells == 0 then d.cam = { x = 0, y = 0 } end
    for _, t in ipairs(ctx.targets) do
        local w = t.window
        if w and not cell_of(d, w.address) then
            local want = d.want and d.want[w.address]
            if want then
                d.want[w.address] = nil
                put_in(d, w.address, want.x, want.y)
            elseif d.left[w.address] and m then
                put_in(d, w.address, back_to(d, w, m, sw, sh))
            else
                put_in(d, w.address, free_near(d, round(d.cam.x / sw), round(d.cam.y / sh)))
            end
            d.left[w.address] = nil
            save_soon()
            -- A floating one made a tile keeps the focus: nothing tells of it.
            local address = w.address
            hl.timer(function()
                local now = hl.get_active_window()
                if now and now.address == address then C.show(address, false) end
            end, { timeout = 1, type = "oneshot" })
        end
    end
    for _, c in ipairs(d.cells) do
        for i, b in ipairs(tiles(c, a.w, a.h)) do
            local t = here[c.wins[i]]
            if t then
                local x, y = a.x + c.x * sw - d.cam.x + b.x, a.y + c.y * sh - d.cam.y + b.y
                if C.mapped and m and (x >= m.x + sw or y >= m.y + sh or x + b.w <= m.x or y + b.h <= m.y) then x, y = corner(m, b.w, b.h) end
                t:place({ x = x, y = y, w = b.w, h = b.h })
            end
        end
    end
end
C.lay = lay
if not C.registered then
    C.registered = true
    hl.layout.register(LAYOUT, {
        recalculate = function(ctx) C.lay(ctx) end,
        layout_msg = function(ctx, msg)
            if msg ~= "look" then return "canvas: unknown message" end
            C.lay(ctx)
            return true
        end,
    })
end

---------------------------------------------------------------- the screen over it

-- The monitor, its workspace's plane: only where the canvas is on.
local function here(on)
    local m = on or hl.get_active_monitor()
    local ws = m and m.active_workspace
    if not C.on or not ws or not ws.id or m.active_special_workspace or ws.tiled_layout ~= "lua:" .. LAYOUT then return end
    return desk(ws.id), m, ws
end

-- While the fingers hold it nothing is to lag behind them.
local function still(on)
    if C.quick and C.stiff ~= on then C.quick:set_enabled(on) end
    if on and not C.quick then C.quick = hl.window_rule({ name = "pad-shell-canvas", match = { class = ".*" }, no_anim = true }) end
    C.stiff = on
end

-- For what is done at once and not by the fingers. The rule is looked at with
-- the next frame, not as a window is moved: it stays a little longer.
local function still_a_bit()
    still(true)
    if C.easing then C.easing:set_enabled(false) end
    C.easing = hl.timer(function()
        C.easing = nil
        if not C.riding then still(false) end
    end, { timeout = 80, type = "oneshot" })
end

local function floats(ws)
    local out = {}
    for _, w in ipairs(windows(ws.id)) do
        if w.floating and w.mapped and not w.pinned and (w.fullscreen or 0) == 0 then out[#out + 1] = w end
    end
    return out
end

local function move_to(address, x, y)
    hl.dispatch(hl.dsp.window.move({ x = round(x), y = round(y), window = "address:" .. address }))
end

-- Where the floating ones are on the plane.
local function lift(d, ws)
    local up = {}
    for _, w in ipairs(floats(ws)) do
        local p = d.parked[w.address]
        up[#up + 1] = {
            address = w.address, w = w.size.x, h = w.size.y,
            x = p and p.x or w.at.x + d.cam.x, y = p and p.y or w.at.y + d.cam.y, away = p ~= nil,
        }
    end
    return up
end

local function in_view(d, m, f, cam)
    local sw, sh = size(m)
    local x, y = f.x - cam.x, f.y - cam.y
    return x < m.x + sw and x + f.w > m.x and y < m.y + sh and y + f.h > m.y
end

-- The screen there (px), the floating ones along.
local function look(d, m, x, y, up)
    local was = d.cam
    d.cam = { x = x, y = y }
    hl.dispatch(hl.dsp.layout("look"))
    for _, f in ipairs(up) do
        if in_view(d, m, f, d.cam) or in_view(d, m, f, was) then
            move_to(f.address, f.x - x, f.y - y)
            f.away = false
            d.parked[f.address] = nil
        elseif not f.away then
            move_to(f.address, f.x - x, f.y - y)
        end
    end
    save_soon()
end

-- With another monitor there, what floats out of sight would show on it.
local function park(id)
    local ws = hl.get_workspace(id)
    local m = ws and ws.monitor
    if not m or #hl.get_monitors() < 2 or C.riding or C.mapped or not C.desks[id] then return end
    local d = desk(id)
    still_a_bit()
    for _, f in ipairs(lift(d, ws)) do
        if not f.away and not in_view(d, m, f, d.cam) then
            d.parked[f.address] = { x = f.x, y = f.y }
            move_to(f.address, AWAY, AWAY)
        end
    end
    save_soon()
end
local function park_soon(id)
    if C.parking then C.parking:set_enabled(false) end
    C.parking = hl.timer(function() park(id) end, { timeout = 900, type = "oneshot" })
end

-- How much of it is on the screen, 0..1.
local function seen(w, m)
    local sw, sh = size(m)
    local x = math.min(w.at.x + w.size.x, m.x + sw) - math.max(w.at.x, m.x)
    local y = math.min(w.at.y + w.size.y, m.y + sh) - math.max(w.at.y, m.y)
    if x <= 0 or y <= 0 then return 0 end
    return x * y / math.max(w.size.x * w.size.y, 1)
end

-- Fly to a place.
local function fly(d, m, ws, x, y)
    if math.abs(d.cam.x - x) < 0.5 and math.abs(d.cam.y - y) < 0.5 then return end
    local up = lift(d, ws)
    -- Those put away come from where they belong.
    still(true)
    for _, f in ipairs(up) do
        if f.away and in_view(d, m, f, { x = x, y = y }) then move_to(f.address, f.x - d.cam.x, f.y - d.cam.y) end
    end
    still(false)
    look(d, m, x, y, up)
    park_soon(ws.id)
end

-- The window in focus is out of sight: keys would go where nobody looks. The
-- first one typed brings the screen to it.
local show, insist

local function lost(on)
    C.lost = on or nil
end

-- The screen came to rest: the focus to what is on it.
local function settle(d, m, ws)
    lost(false)
    local now = hl.get_active_window()
    if now and now.workspace and now.workspace.id == ws.id and seen(now, m) >= 0.5 then return end
    local best, much
    for _, w in ipairs(windows(ws.id)) do
        local s = w.mapped and not w.hidden and seen(w, m) or 0
        if s > 0.05 and (not best or s > much + 0.02 or (s > much - 0.02 and w.focus_history_id < best.focus_history_id)) then best, much = w, s end
    end
    if not best then return lost(now ~= nil) end
    if now and now.address == best.address then return end
    local at = hl.get_cursor_pos()
    C.quiet = best.address
    hl.dispatch(hl.dsp.focus({ window = "address:" .. best.address }))
    C.quiet = nil
    if at then hl.dispatch(hl.dsp.cursor.move({ x = at.x, y = at.y })) end
end

-- To a window of this plane.
local function show_at(d, m, ws, w, sure)
    local sw, sh = size(m)
    local address = w.address
    local c = cell_of(d, address)
    if c then
        if not sure and seen(w, m) >= 0.5 then return end
        return fly(d, m, ws, c.x * sw, c.y * sh)
    end
    if not w.floating then return end
    local p = d.parked[address]
    if not p and seen(w, m) >= 0.5 then return end
    local x, y = p and p.x or w.at.x + d.cam.x, p and p.y or w.at.y + d.cam.y
    fly(d, m, ws, math.floor((x + w.size.x / 2 - m.x) / sw) * sw, math.floor((y + w.size.y / 2 - m.y) / sh) * sh)
end

-- The screen to this window; `sure`: also if it is in sight, but askew.
show = function(address, sure)
    local w = find(address)
    local d, m, ws = here(w and w.workspace and w.workspace.monitor)
    if not d or C.riding or C.mapped or w.workspace.id ~= ws.id or w.pinned then return end
    lost(false)
    -- Hyprland puts the pointer on what it gives the focus to: beyond the
    -- edge that may be another monitor.
    local act = hl.get_active_monitor()
    if act and act.name ~= m.name then
        C.quiet = address
        hl.dispatch(hl.dsp.focus({ monitor = m.name }))
        show_at(d, m, ws, w, sure)
        hl.dispatch(hl.dsp.focus({ window = "address:" .. address }))
        C.quiet = nil
        return
    end
    show_at(d, m, ws, w, sure)
end
C.show = show

-- Windows fly by under the pointer, and one of them may take the focus from
-- the one it was given to.
function insist(address)
    C.meant = address
    hl.timer(function()
        local now = hl.get_active_window()
        if C.meant ~= address or not now or now.address == address or not find(address) then return end
        C.quiet = address
        hl.dispatch(hl.dsp.focus({ window = "address:" .. address }))
        C.quiet = nil
    end, { timeout = 60, type = "oneshot" })
end

-- Modifiers alone type nothing, with Super or Ctrl it is a shortcut.
local MODS = { [37] = "ctrl", [105] = "ctrl", [133] = "super", [134] = "super", [50] = "", [62] = "", [64] = "", [66] = "", [108] = "", [135] = "" }
C.held = {}
local function on_key(code, _, state)
    local mod = MODS[code]
    if mod then C.held[code] = state == 1 and mod ~= "" or nil return end
    if not C.lost or state ~= 1 or next(C.held) then return end
    lost(false)
    local w = hl.get_active_window()
    local address = w and w.address
    if address then hl.timer(function() show(address, true) end, { timeout = 1, type = "oneshot" }) end
end

-- Hyprland's reasons for a focus: the pointer came over it (1), a click (16):
-- it is in sight, nothing moves. Keys and `focus` (2, 4): right to it.
local function on_active(w, why)
    if not C.on or not w or C.riding or C.mapped then return end
    local ok, address = pcall(function() return w.address end)
    if not ok or not address or address == C.quiet then return end
    why = tonumber(why) or 0
    if why & 17 ~= 0 then return lost(false) end
    -- Not from within Hyprland's own event.
    hl.timer(function()
        local sure = why & 6 ~= 0
        show(address, sure)
        -- The pointer was put on it while it was beyond the edge.
        local w, p = sure and find(address), hl.get_cursor_pos()
        local m = w and w.workspace and w.workspace.monitor
        if not m or not p or not here(m) or hl.get_config("cursor.no_warps") == true or seen(w, m) < 0.5 then return end
        if p.x < w.at.x or p.x >= w.at.x + w.size.x or p.y < w.at.y or p.y >= w.at.y + w.size.y then
            hl.dispatch(hl.dsp.cursor.move({ x = round(w.at.x + w.size.x / 2), y = round(w.at.y + w.size.y / 2) }))
        end
        if sure then insist(address) end
    end, { timeout = 1, type = "oneshot" })
end

---------------------------------------------------------------- the map (src/switcher/map.rs)

-- The screen there at once, under the map that has flown there already.
function C.leap(id, x, y)
    local ws = hl.get_workspace(id)
    local d, m, on = here(ws and ws.monitor)
    if not d or on.id ~= id then return end
    still_a_bit()
    look(d, m, x, y, lift(d, on))
    park_soon(id)
end

-- Lay out a workspace, also one that is not on screen: a tile made bigger by
-- nothing does it.
local function relay(id)
    for _, w in ipairs(windows(id)) do
        if not w.floating and w.mapped and (w.fullscreen or 0) == 0 then
            return hl.dispatch(hl.dsp.window.resize({ x = 0, y = 0, relative = true, window = "address:" .. w.address }))
        end
    end
end

-- A window put down on it: into the cell, a floating one with its corner
-- there (px of the plane, from the monitor's own).
function C.put(address, id, x, y, fx, fy)
    local w = find(address)
    local d = w and desk(id)
    if not d then return end
    local there = w.workspace and w.workspace.id == id
    if not w.floating then
        if there then
            take_out(d, address)
            put_in(d, address, x, y)
        else
            d.want = d.want or {}
            d.want[address] = { x = x, y = y }
        end
    end
    if not there then hl.dispatch(hl.dsp.window.move({ workspace = id, window = "address:" .. address, follow = false })) end
    if w.floating then
        local ws = hl.get_workspace(id)
        local m = ws and ws.monitor
        if m then
            d.parked[address] = nil
            move_to(address, fx + m.x - d.cam.x, fy + m.y - d.cam.y)
            park_soon(id)
        end
    end
    relay(id)
    if w.floating and C.mapped then C.map(true) end
    save()
end

-- The map is up, or gone: see `corner`.
function C.map(on)
    if not on and not C.mapped then return end
    C.mapped = on or nil
    still_a_bit()
    local alone = #hl.get_monitors() < 2
    for id, d in pairs(C.desks) do
        local ws = hl.get_workspace(id)
        local m = ws and ws.monitor
        if m and ws.tiled_layout == "lua:" .. LAYOUT then
            relay(id)
            for _, f in ipairs(lift(d, ws)) do
                if not in_view(d, m, f, d.cam) then
                    d.parked[f.address] = { x = f.x, y = f.y }
                    if on then
                        move_to(f.address, corner(m, f.w, f.h))
                    elseif alone then
                        d.parked[f.address] = nil
                        move_to(f.address, f.x - d.cam.x, f.y - d.cam.y)
                    else
                        move_to(f.address, AWAY, AWAY)
                    end
                end
            end
        end
    end
    save_soon()
    if on then return end
    local d, m, ws = here()
    if d then settle(d, m, ws) end
end

---------------------------------------------------------------- the fingers

local function bounds(d)
    local x0, x1, y0, y1
    for _, c in ipairs(d.cells) do
        x0, x1 = math.min(x0 or c.x, c.x), math.max(x1 or c.x, c.x)
        y0, y1 = math.min(y0 or c.y, c.y), math.max(y1 or c.y, c.y)
    end
    if not x0 then return 0, 0, 0, 0 end
    return x0 - BEYOND, x1 + BEYOND, y0 - BEYOND, y1 + BEYOND
end
local function clamp(v, a, b) return math.max(a, math.min(b, v)) end

-- Four fingers any way: the screen goes with them; let go while they move it
-- goes on to the next cell, else it stays there.
-- With the map up they go over it.
function C.ride()
    local r
    local over = false
    local function tell(e) hl.dispatch(hl.dsp.event(string.format("pad-shell-swipe move %.2f %.2f", e.delta.x, e.delta.y))) end
    local function go(e)
        if over then return tell(e) end
        if not r then return end
        local t = tonumber(e.time_ms) or (r.t + 8)
        local dt = clamp(t - r.t, 1, 100)
        r.t = t
        local k = math.min(dt / 40, 1)
        r.vx, r.vy = r.vx + (e.delta.x / dt - r.vx) * k, r.vy + (e.delta.y / dt - r.vy) * k
        local x0, x1, y0, y1 = bounds(r.d)
        r.x = clamp(r.x - e.delta.x * r.k, x0 * r.sw, x1 * r.sw)
        r.y = clamp(r.y - e.delta.y * r.ky, y0 * r.sh, y1 * r.sh)
        look(r.d, r.m, r.x, r.y, r.up)
    end
    return {
        start = function(e)
            over = P.desks_held
            if over then return tell(e) end
            local d, m, ws = here()
            r = nil
            if not d or #d.cells == 0 then return end
            local w = ws.fullscreen_window
            if ws.has_fullscreen and w then
                -- A game or a video has the screen; a window only made as big
                -- as it is one of the cells again.
                if (w.fullscreen or 0) ~= 1 then return end
                hl.dispatch(hl.dsp.window.fullscreen({ mode = "maximized", action = "unset", window = "address:" .. w.address }))
            end
            local sw, sh = size(m)
            C.riding = true
            still(true)
            r = {
                d = d, m = m, ws = ws, sw = sw, sh = sh, k = sw / WAY, ky = sh / WAY_UP, up = lift(d, ws),
                x = d.cam.x, y = d.cam.y, fx = d.cam.x, fy = d.cam.y, vx = 0, vy = 0, t = tonumber(e.time_ms) or 0,
            }
            go(e)
        end,
        update = go,
        finish = function(e)
            if over then
                over = false
                return hl.dispatch(hl.dsp.event("pad-shell-swipe end 0"))
            end
            if not r then return end
            local d, m, ws, sw, sh = r.d, r.m, r.ws, r.sw, r.sh
            -- Held still before they came off.
            local t = e and tonumber(e.time_ms)
            if t and t - r.t > 80 then r.vx, r.vy = 0, 0 end
            local x, y = r.x / sw, r.y / sh
            local vx, vy = -r.vx, -r.vy
            local x0, x1, y0, y1 = bounds(d)
            if math.max(math.abs(vx), math.abs(vy)) >= FAST then
                -- The way they went at least the next cell, the other way the
                -- nearest.
                local function on(at, from, v)
                    if v > 0 then return math.max(round(at + 0.25), math.floor(from + 0.02) + 1) end
                    return math.min(round(at - 0.25), math.ceil(from - 0.02) - 1)
                end
                if math.abs(vx) > math.abs(vy) then x, y = on(x, r.fx / sw, vx), round(y) else x, y = round(x), on(y, r.fy / sh, vy) end
            else
                if math.abs(x - round(x)) < DRAWN then x = round(x) end
                if math.abs(y - round(y)) < DRAWN then y = round(y) end
            end
            x, y = clamp(x, x0, x1), clamp(y, y0, y1)
            still(false)
            look(d, m, x * sw, y * sh, r.up)
            r, C.riding = nil, nil
            settle(d, m, ws)
            park_soon(ws.id)
        end,
    }
end

---------------------------------------------------------------- the keys

-- The screen first: Hyprland puts the pointer where the window is.
local function to(address)
    C.quiet = address
    show(address, true)
    hl.dispatch(hl.dsp.focus({ window = "address:" .. address }))
    C.quiet = nil
    insist(address)
    return true
end

local WAYS = { left = { -1, 0 }, right = { 1, 0 }, up = { 0, -1 }, down = { 0, 1 } }

-- The one of the cell's windows beside its `i`th that way.
local function beside(c, i, way, w, h)
    local all = tiles(c, w, h)
    local a, best, n = all[i], nil, nil
    for j, b in ipairs(all) do
        if j ~= i then
            local far, over
            if way[1] ~= 0 then
                far = way[1] > 0 and b.x - (a.x + a.w) or a.x - (b.x + b.w)
                over = math.min(a.y + a.h, b.y + b.h) - math.max(a.y, b.y)
            else
                far = way[2] > 0 and b.y - (a.y + a.h) or a.y - (b.y + b.h)
                over = math.min(a.x + a.w, b.x + b.w) - math.max(a.x, b.x)
            end
            if far >= -1 and over > 0 and (not best or far < best) then best, n = far, j end
        end
    end
    return n
end

-- To the window that way. False: no canvas here.
function C.focus(name)
    if C.mapped then return true end
    local d, m, ws = here()
    if not d then return false end
    local way, sw, sh = WAYS[name], size(m)
    local now = hl.get_active_window()
    if now and (not now.workspace or now.workspace.id ~= ws.id or seen(now, m) < 0.05) then now = nil end
    local cx, cy = round(d.cam.x / sw), round(d.cam.y / sh)
    local c, i
    if now then c, i = cell_of(d, now.address) end
    if c then
        cx, cy = c.x, c.y
        local j = beside(c, i, way, sw, sh)
        if j then
            return to(c.wins[j])
        end
    end
    -- The nearest cell that way, those straight ahead before those aside.
    local best, cell
    for _, o in ipairs(d.cells) do
        local dx, dy = o.x - cx, o.y - cy
        local ahead = dx * way[1] + dy * way[2]
        local aside = math.abs(dx * way[2]) + math.abs(dy * way[1])
        if ahead > 0 then
            local far = ahead + aside * 2 + (aside > ahead and 1000 or 0)
            if not best or far < best then best, cell = far, o end
        end
    end
    if not cell then return true end
    -- Into it from the side one comes from.
    local all, pick = tiles(cell, sw, sh), 1
    for j, b in ipairs(all) do
        local p = all[pick]
        if (way[1] < 0 and b.x + b.w > p.x + p.w + 1) or (way[2] < 0 and b.y + b.h > p.y + p.h + 1) then pick = j end
    end
    return to(cell.wins[pick])
end

-- The window in focus a place that way: past the ones it shares the cell
-- with, then to the cell beside, together with what is there.
function C.carry(name)
    if C.mapped then return true end
    local d, m = here()
    local now = d and hl.get_active_window()
    if not now or now.floating then return false end
    local c, i = cell_of(d, now.address)
    if not c then return false end
    local way, sw, sh = WAYS[name], size(m)
    local j = beside(c, i, way, sw, sh)
    if j then
        c.wins[i], c.wins[j] = c.wins[j], c.wins[i]
    else
        local x, y = c.x + way[1], c.y + way[2]
        take_out(d, now.address)
        put_in(d, now.address, x, y, way[1] > 0 or way[2] > 0)
    end
    save_soon()
    hl.dispatch(hl.dsp.layout("look"))
    show(now.address, true)
    return true
end

-- The border between the windows of a cell, px.
function C.resize(dx, dy)
    if C.mapped then return true end
    local d, m = here()
    local now = d and hl.get_active_window()
    if not now or now.floating then return false end
    local c, i = cell_of(d, now.address)
    if not c then return false end
    local sw, sh = size(m)
    for _, by in ipairs({ { dx, 1, sw }, { dy, 0, sh } }) do
        if by[1] ~= 0 then
            for s = math.min(i, #c.wins - 1), 1, -1 do
                if s % 2 == by[2] then
                    -- Those within it share what is left of the screen.
                    local room = by[3] / 2 ^ ((s - 1) // 2)
                    c.r[s] = clamp((c.r[s] or 0.5) + by[1] / room, 0.15, 0.85)
                    break
                end
            end
        end
    end
    save_soon()
    hl.dispatch(hl.dsp.layout("look"))
    return true
end

---------------------------------------------------------------- on and off

-- Floating ones out of sight where there is no canvas any more.
local function bring_back()
    for _, ws in ipairs(hl.get_workspaces()) do
        local d, m = ws.id and C.desks[ws.id], ws.monitor
        if d and m and ws.tiled_layout ~= "lua:" .. LAYOUT then
            local sw, sh = size(m)
            for _, w in ipairs(floats(ws)) do
                if seen(w, m) < 0.05 then move_to(w.address, m.x + math.max((sw - w.size.x) / 2, 0), m.y + math.max((sh - w.size.y) / 2, 0)) end
            end
            C.desks[ws.id] = nil
        end
    end
end

-- Another number for a workspace (profiles.lua): its plane goes along.
function C.renumber(id, to)
    if C.desks[id] then C.desks[to], C.desks[id] = C.desks[id], nil end
end

-- The PC profile's monitors have it, the others not (profiles.lua tells which).
function C.look()
    for _, m in ipairs(hl.get_monitors()) do
        local on, rule = C.on and not P.is_game(m), C.rules[m.name]
        if rule then
            rule:set_enabled(on)
        elseif on then
            C.rules[m.name] = hl.workspace_rule({ workspace = "m[" .. m.name .. "]", layout = "lua:" .. LAYOUT, gaps_in = 0, gaps_out = 0 })
        end
    end
    if C.fingers then C.fingers() end
    if next(C.desks) then hl.timer(bring_back, { timeout = 150, type = "oneshot" }) end
end

-- The fingers are the canvas's: it is on for the monitor in focus.
function C.wanted()
    local m = hl.get_active_monitor()
    return C.on and m ~= nil and not P.is_game(m)
end

function C.set(on)
    C.on = on and true or false
    C.look()
end

for _, s in ipairs(C.subs or {}) do s:remove() end
C.subs = {
    hl.on("window.active", on_active),
    hl.on("window.close", function(w)
        local ok, address = pcall(function() return w.address end)
        if not ok or not address then return end
        for _, d in pairs(C.desks) do d.left[address], d.parked[address] = nil, nil end
    end),
    hl.on("window.move_to_workspace", function(w)
        local ok, address, id = pcall(function() return w.address, w.workspace and w.workspace.id end)
        if not ok or not address then return end
        for n, d in pairs(C.desks) do
            if n ~= id then d.left[address], d.parked[address] = nil, nil end
        end
    end),
    hl.on("monitor.focused", function() if C.fingers then C.fingers() end end),
    hl.on("config.unload", save),
    hl.on("window.destroy", function(w)
        local ok, address = pcall(function() return w.address end)
        if not ok or not address then return end
        for _, d in pairs(C.desks) do take_out(d, address) end
        save_soon()
    end),
    hl.on("input.keyboard.key", on_key),
}
C.look()
-- The shell that had the map up is gone.
C.map(false)

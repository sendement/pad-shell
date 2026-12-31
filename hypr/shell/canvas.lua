-- The canvas (a setting of the PC profile): each workspace is an endless
-- plane, the screen looks at it from above. Windows of any size lie on it,
-- none over another. Free: each stays where it was put. Sticky: they keep
-- together in an island, a new one goes by the one it was opened from and the
-- others make way. Where to: pack.lua.
--
-- A layout of Hyprland's own kind, put on the PC profile's monitors by a
-- workspace rule: the windows are really there, beyond the screen's edges.

local P = padshell
P.canvas = P.canvas or { on = false, sticky = false, desks = {}, rules = {}, sizes = {}, known = {} }
local C = P.canvas
C.own, C.taken = C.own or {}, C.taken or {}
-- Games that were tiles as the config was read again: Hyprland floats them
-- anew, their places wait for them (`take`).
C.kept = C.kept or {}
-- Those that have the full screen, by address: { x, y, w, h } where they were
-- without it, `tiles` and `cam` how all lay before. See "the full screen".
C.full = C.full or {}
-- Those made as big as the screen's room, and how they were (`C.unfold`).
C.wide = C.wide or {}
local K = P.pack
local LAYOUT = "canvas"

-- How dear it is for the others to move as a window comes, goes or is put
-- elsewhere, and while one is made bigger or smaller.
local CALM, CALMER = 0.9, 4
-- An edge so near (px) to a size that goes well is drawn to it; a window put
-- down so near to another, to its side.
local DRAW, NEAR = 28, 70
local SMALLEST = { w = 240, h = 160 }
-- px of the touchpad for a screen's width, as Hyprland's own workspace swipe,
-- and for its height.
local WAY, WAY_UP = 300, 220
-- Let go faster than this (px of the touchpad a ms) it goes on to a window;
-- a window's side so near the screen's (of the screen) is drawn to it.
local FAST, DRAWN = 0.35, 0.08
-- Where floating windows wait that would show on another monitor.
local AWAY = -20000

---------------------------------------------------------------- what is where

-- A workspace's: where the screen is (px), the tiles { a = address, x, y, w,
-- h }, floating windows put away, those that left the tiles and may be back.
local function desk(id)
    local d = C.desks[id]
    if not d then
        d = { cam = { x = 0, y = 0 }, tiles = {}, parked = {}, left = {} }
        C.desks[id] = d
    end
    return d
end

local function tile_of(d, address)
    for i, r in ipairs(d.tiles) do
        if r.a == address then return r, i end
    end
end

local function take_out(d, address)
    local r, i = tile_of(d, address)
    if r then table.remove(d.tiles, i) end
    return r
end

local function without(all, address)
    local out = {}
    for _, r in ipairs(all) do
        if r.a ~= address then out[#out + 1] = r end
    end
    return out
end

-- The shape its windows gather in, by the screen's own.
local function form(d) return K.shaped(C.shape, d.room.w / d.room.h) end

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
        if d.room then out[#out + 1] = string.format("room %d %.1f %.1f %.1f %.1f %.1f", id, d.room.x, d.room.y, d.room.w, d.room.h, d.room.g) end
        for _, r in ipairs(d.tiles) do out[#out + 1] = string.format("tile %d %.1f %.1f %.1f %.1f %s", id, r.x, r.y, r.w, r.h, r.a) end
        for _, r in ipairs(d.tiles) do
            local f = C.full[r.a]
            if f then out[#out + 1] = string.format("full %d %.1f %.1f %.1f %.1f %s", id, f.x or r.x, f.y or r.y, f.w, f.h, r.a) end
            f = C.wide[r.a]
            if f then out[#out + 1] = string.format("wide %d %.1f %.1f %.1f %.1f %s", id, f.x, f.y, f.w, f.h, r.a) end
        end
        for a, p in pairs(d.parked) do out[#out + 1] = string.format("away %d %.1f %.1f %s", id, p.x, p.y, a) end
    end
    for a in pairs(C.taken) do out[#out + 1] = "taken 0 0 " .. a end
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

local function keep_games()
    for _, d in pairs(C.desks) do
        for _, r in ipairs(d.tiles) do
            if C.taken[r.a] or C.full[r.a] then C.kept[r.a] = true end
        end
    end
end

local function load_kept()
    local f = io.open(file, "r")
    if not f then return end
    for line in f:lines() do
        local v = {}
        for s in line:gmatch("%S+") do v[#v + 1] = s end
        local id = tonumber(v[2])
        if v[1] == "taken" and v[4] then
            C.taken[v[4]] = true
        elseif id and v[4] then
            local d, n = desk(math.floor(id)), {}
            for i = 3, #v do n[i] = tonumber(v[i]) end
            if v[1] == "cam" then
                d.cam = { x = n[3], y = n[4] }
            elseif v[1] == "room" and n[7] then
                d.room = { x = n[3], y = n[4], w = n[5], h = n[6], g = n[7] }
            elseif v[1] == "tile" and (#v == 7 or #v == 9) then
                -- (Nine words: of the time there were cells.)
                local i = #v - 4
                d.tiles[#d.tiles + 1] = { a = v[#v], x = n[i], y = n[i + 1], w = n[i + 2], h = n[i + 3] }
                C.known[v[#v]] = { w = n[i + 2], h = n[i + 3] }
            elseif v[1] == "full" and v[7] then
                C.full[v[7]] = { x = n[3], y = n[4], w = n[5], h = n[6] }
            elseif v[1] == "wide" and v[7] then
                C.wide[v[7]] = { x = n[3], y = n[4], w = n[5], h = n[6], wide = true }
            elseif v[1] == "away" and v[5] then
                d.parked[v[5]] = { x = n[3], y = n[4] }
            end
        end
    end
    f:close()
    keep_games()
end

-- The sizes programs were given by hand, of the screen's room: kept for good.
local sizes = (os.getenv("XDG_STATE_HOME") or (os.getenv("HOME") or "") .. "/.local/state") .. "/pad-shell/canvas-sizes"
local function load_sizes()
    local f = io.open(sizes, "r")
    if not f then return end
    for line in f:lines() do
        local w, h, class = line:match("^(%S+) (%S+) (.+)$")
        w, h = tonumber(w), tonumber(h)
        if w and h then C.sizes[class] = { w = w, h = h } end
    end
    f:close()
end

-- Window `address` has the size its program is to have from now on.
local function remember(d, address)
    local r, w = tile_of(d, address), find(address)
    if not r or C.full[address] then return end
    C.known[address] = { w = r.w, h = r.h }
    local class, o = w and w.class or "", d.room
    if class == "" or class:find("\n") or not o then return end
    C.sizes[class] = { w = (r.w + o.g) / (o.w + o.g), h = (r.h + o.g) / (o.h + o.g) }
    local f = io.open(sizes, "w")
    if not f then return end
    for c, s in pairs(C.sizes) do f:write(string.format("%.4f %.4f %s\n", s.w, s.h, c)) end
    f:close()
end

if not C.read then
    C.read = true
    pcall(load_kept)
    pcall(load_sizes)
end

---------------------------------------------------------------- the layout

local function sides(v)
    if type(v) == "table" then return { l = v.left or 0, t = v.top or 0, r = v.right or 0, b = v.bottom or 0 } end
    v = tonumber(v) or 0
    return { l = v, t = v, r = v, b = v }
end

-- What windows have of the screen, and the gap between two.
local function room_of(a, m)
    local g, o = sides(hl.get_config("general.gaps_in")), sides(hl.get_config("general.gaps_out"))
    return { x = a.x - (m and m.x or 0) + o.l, y = a.y - (m and m.y or 0) + o.t, w = a.w - o.l - o.r, h = a.h - o.t - o.b, g = g.l + g.r }
end

-- The room is another (a dock, the gaps, another monitor): what filled half
-- of it still does.
local function fit(d, new, sw, sh)
    local old = d.room
    d.room, d.screen = new, { w = sw, h = sh }
    if not old or (old.x == new.x and old.y == new.y and old.w == new.w and old.h == new.h and old.g == new.g) then return end
    local kx, ky = (new.w + new.g) / (old.w + old.g), (new.h + new.g) / (old.h + old.g)
    local function scale(r)
        r.x, r.w = new.x + (r.x - old.x) * kx, (r.w + old.g) * kx - new.g
        r.y, r.h = new.y + (r.y - old.y) * ky, (r.h + old.g) * ky - new.g
    end
    -- How all was before one of them grew.
    local function before(f, a)
        if f.x then scale(f) end
        for _, all in ipairs({ f.tiles or {}, f.after or {} }) do
            for _, q in ipairs(all) do
                scale(q)
                if q.a ~= a and C.full[q.a] then q.w, q.h = sw, sh end
            end
        end
        if f.cam then f.cam = { x = f.cam.x * kx, y = f.cam.y * ky } end
    end
    local on
    for _, r in ipairs(d.tiles) do
        local f = C.full[r.a]
        if C.wide[r.a] then before(C.wide[r.a], r.a) end
        if f then
            -- As big as the screen, whatever has a side of it.
            if math.abs(r.x - d.cam.x) < 1 and math.abs(r.y - d.cam.y) < 1 then on = r end
            r.x, r.y = new.x + (r.x - old.x) * kx, new.y + (r.y - old.y) * ky
            r.w, r.h = sw, sh
            before(f, r.a)
        else
            scale(r)
            C.known[r.a] = { w = r.w, h = r.h }
        end
    end
    d.cam = { x = d.cam.x * kx, y = d.cam.y * ky }
    for i, r in ipairs(d.tiles) do
        if C.full[r.a] and not C.sticky then
            local others = {}
            for j, q in ipairs(d.tiles) do if j ~= i then others[#others + 1] = q end end
            r.x, r.y = K.spare(r, others, new.g)
        end
    end
    if on then d.cam = { x = on.x, y = on.y } end
    return true
end

-- The others keep the order they were in: Hyprland's is of no matter.
local function set(d, all) d.tiles = all end

-- `r` held at its place among `others`: where all of them go. The first of
-- them is `r`.
local function arranged(d, r, others)
    local g = d.room.g
    if #others == 0 then return { r } end
    if not C.sticky then
        r.x, r.y = K.drawn(r, others, g, NEAR)
        r.x, r.y = K.spare(r, others, g)
        return { r, table.unpack(others) }
    end
    r.x, r.y = K.slot(r, others, g)
    local cx, cy = K.middle(others)
    return form(d).island({ r, table.unpack(others) }, g, CALM, cx, cy)
end

-- Those with the full screen have its size in whatever room, and so lie over
-- their neighbours, or apart from them, once the room is another. Not at once:
-- as the shell starts again its bar is gone for a moment, and all comes back to
-- where it was by itself.
C.tidying = C.tidying or {}
local function tidy(id)
    if C.tidying[id] then C.tidying[id]:set_enabled(false) end
    C.tidying[id] = hl.timer(function()
        C.tidying[id] = nil
        local d = C.desks[id]
        if not C.on or not d or not d.room or #d.tiles < 2 then return end
        if C.riding or C.mapped or C.grab or C.haul or next(C.kept) then return tidy(id) end
        local g, first, full = d.room.g, nil, false
        for _, r in ipairs(d.tiles) do
            if C.full[r.a] then
                full = true
                if math.abs(r.x - d.cam.x) < 1 and math.abs(r.y - d.cam.y) < 1 then first = r end
            end
        end
        if not full or not (K.over(d.tiles, g) or (C.sticky and not K.whole(d.tiles, g))) then return end
        -- What is looked at stays where it is.
        first = first or tile_of(d, d.now)
        local all = first and { first, table.unpack(without(d.tiles, first.a)) } or K.from_middle(d.tiles)
        if C.sticky then
            set(d, form(d).island(all, g, CALM))
        else
            local out = {}
            for _, r in ipairs(all) do
                r.x, r.y = K.spare(r, out, g)
                out[#out + 1] = r
            end
            set(d, out)
        end
        C.relay(id)
        save_soon()
    end, { timeout = 900, type = "oneshot" })
end

-- One is gone: the rest closes up.
local function close_up(d)
    if C.sticky and d.room and #d.tiles > 0 then set(d, form(d).island(K.from_middle(d.tiles), d.room.g, CALM)) end
end

-- How big a new one is: as its program was left last, a game as it came,
-- else half of the screen, all of a small or a tall one.
local function first_size(d, w)
    local o, s = d.room, C.sizes[w.class or ""]
    if s then return math.max((o.w + o.g) * s.w - o.g, SMALLEST.w), math.max((o.h + o.g) * s.h - o.g, SMALLEST.h) end
    local own = C.own[w.address]
    if own then return math.min(own.w, o.w), math.min(own.h, o.h) end
    if o.w < 1100 then return o.w, o.h end
    if o.w < o.h then return o.w, (o.h - o.g) / 2 end
    return (o.w - o.g) / 2, o.h
end

-- The tile a new one is opened from: the one in focus till now.
local function parent(d, address)
    local r = d.now ~= address and tile_of(d, d.now) or tile_of(d, d.was)
    if r then return r end
    local o, best = d.room, nil
    local x, y = d.cam.x + o.x + o.w / 2, d.cam.y + o.y + o.h / 2
    for _, q in ipairs(d.tiles) do
        local far = math.abs(q.x + q.w / 2 - x) + math.abs(q.y + q.h / 2 - y)
        if not best or far < best then r, best = q, far end
    end
    return r
end

local function add(d, w, m)
    local address, o = w.address, d.room
    local known, want, left = C.known[address], d.want and d.want[address], d.left[address]
    local r = { a = address }
    if known then r.w, r.h = known.w, known.h else r.w, r.h = first_size(d, w) end
    if C.full[address] then r.w, r.h = d.screen.w, d.screen.h end
    if want then
        d.want[address] = nil
        r.x, r.y = want.x, want.y
        set(d, arranged(d, r, d.tiles))
    elseif left and m then
        -- Floated or dragged, and back: where it is held now.
        r.x = w.at.x + w.size.x / 2 - m.x + d.cam.x - r.w / 2
        r.y = w.at.y + w.size.y / 2 - m.y + d.cam.y - r.h / 2
        local h = C.haul
        set(d, arranged(d, r, h and h.a == address and h.d == d and h.others or d.tiles))
    elseif #d.tiles == 0 then
        r.x, r.y = o.x, o.y
        d.cam = { x = -(o.w - r.w) / 2, y = -(o.h - r.h) / 2 }
        set(d, { r })
    else
        local p = parent(d, address)
        r.x, r.y = form(d).child(r.w, r.h, p, d.tiles, o.g, not C.sticky)
        if C.sticky then
            local cx, cy = K.middle(d.tiles)
            set(d, form(d).island({ r, p, table.unpack(without(d.tiles, p.a)) }, o.g, CALM, cx, cy, 2))
        else
            d.tiles[#d.tiles + 1] = r
        end
    end
    d.left[address] = nil
    if not C.full[address] then C.known[address] = { w = r.w, h = r.h } end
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

---------------------------------------------------------------- the full screen

-- What has the full screen is a tile as big as the monitor, among the others.
-- The screen right over it, it has it from Hyprland too (nothing else is
-- drawn); as soon as the screen moves it is but a tile (`lend`), and goes on
-- believing it has it all: a window keeps what its program was told apart
-- from what is so.
local function is_full(w)
    return w.fullscreen == 2 or w.fullscreen_client == 2 or C.taking == w.address
end

local function state(address, on)
    hl.dispatch(hl.dsp.window.fullscreen_state({ internal = on and 2 or 0, client = 2, action = "set", window = "address:" .. address }))
end

local function copies(all)
    local out = {}
    for i, r in ipairs(all) do out[i] = K.copy(r) end
    return out
end

-- `r` made so big round its middle, the others make way; tells how all was.
local function grow(d, r, sw, sh)
    local f = { x = r.x, y = r.y, w = r.w, h = r.h, tiles = copies(d.tiles), cam = { x = d.cam.x, y = d.cam.y } }
    local others = without(d.tiles, r.a)
    r.x, r.y, r.w, r.h = r.x + (r.w - sw) / 2, r.y + (r.h - sh) / 2, sw, sh
    if #others == 0 then return f end
    if C.sticky then
        local cx, cy = K.middle(d.tiles)
        set(d, form(d).island({ r, table.unpack(others) }, d.room.g, CALM, cx, cy))
    else
        r.x, r.y = K.spare(r, others, d.room.g)
    end
    return f
end

local function swell(d, r) C.full[r.a] = grow(d, r, d.screen.w, d.screen.h) end

-- As all lay before, if they are the same ones still; else only smaller.
-- Tells where the screen was.
local function back(d, r, f)
    local same = f.tiles and #f.tiles == #d.tiles
    for _, q in ipairs(same and f.tiles or {}) do
        local n = tile_of(d, q.a)
        if not n or (q.a ~= r.a and (math.abs(n.w - q.w) > 1 or math.abs(n.h - q.h) > 1)) then same = false end
    end
    -- One made wide stays so for long: what was put elsewhere since stays there.
    for _, q in ipairs(same and f.after or {}) do
        local n = tile_of(d, q.a)
        if not n or math.abs(n.x - q.x) > 1 or math.abs(n.y - q.y) > 1 then same = false end
    end
    if same then
        set(d, f.tiles)
        return f.cam
    end
    if f.wide then f.x, f.y = r.x + (r.w - f.w) / 2, r.y + (r.h - f.h) / 2 end
    r.x, r.y, r.w, r.h = f.x or r.x, f.y or r.y, f.w, f.h
    if not C.sticky then r.x, r.y = K.spare(r, without(d.tiles, r.a), d.room.g) end
    C.known[r.a] = { w = f.w, h = f.h }
    if C.sticky and #d.tiles > 1 then
        local cx, cy = K.middle(d.tiles)
        set(d, form(d).island({ r, table.unpack(without(d.tiles, r.a)) }, d.room.g, CALM, cx, cy))
    end
end

local function shrink(d, r)
    local f = C.full[r.a]
    C.full[r.a] = nil
    return back(d, r, f)
end

-- Its program went over to the full screen, or left it.
local function changes(d, id, w, sure)
    local r = tile_of(d, w.address)
    if not r or C.kept[r.a] or (C.haul and C.haul.a == r.a) then return end
    local on, was = is_full(w), C.full[r.a] ~= nil
    if on == was then
        if on then
            C.full[r.a].held = w.fullscreen == 2
            C.full[r.a].leaves = nil
        end
        return
    end
    -- A game sees its window go from the corner and fights for it: leaves the
    -- full screen and asks for it again, with every step, and the last word may
    -- be either. (Wine takes a window that is not over the monitor for one
    -- without the full screen.) So an X11 one is heard only with the screen
    -- right over it, and has it again there (`rest`); of the others only what
    -- lasts is meant.
    local f = C.full[r.a]
    local over = f and f.held and not C.riding and math.abs(r.x - d.cam.x) <= 0.6 and math.abs(r.y - d.cam.y) <= 0.6
    if f and not over and w.xwayland then
        if not C.resting then C.rest() end
        return
    end
    if f and not sure and (C.riding or not f.held) then
        if not f.leaves then
            f.leaves = true
            C.leaving(id, r.a, f)
        end
        return
    end
    local address, cam, float = r.a, nil, was and C.full[r.a].float
    if on then swell(d, r) else cam = shrink(d, r) end
    save_soon()
    hl.timer(function()
        local o = find(address)
        if not o then return end
        if float then return C.floated(id, address, float) end
        C.turned(id, address, cam)
    end, { timeout = 1, type = "oneshot" })
end

-- Looked at twice more; one that asked for it again is not leaving.
function C.leaving(id, address, f)
    local seen = 0
    local t
    t = hl.timer(function()
        local d, w = C.desks[id], find(address)
        if not d or not w or C.full[address] ~= f or is_full(w) then
            f.leaves = nil
            return t:set_enabled(false)
        end
        if C.riding or C.mapped or C.grab or C.haul then return end
        seen = seen + 1
        if seen < 2 then return end
        t:set_enabled(false)
        f.leaves = nil
        changes(d, id, w, true)
        C.relay(id)
    end, { timeout = 200, type = "repeat" })
end

-- The only tile of a workspace made to float: the layout is told of no
-- window then, and so not of which workspace.
local function let_loose()
    for _, d in pairs(C.desks) do
        local r = #d.tiles == 1 and d.tiles[1]
        local w = r and find(r.a)
        if w and w.mapped and w.floating and not C.kept[r.a] then
            take_out(d, r.a)
            d.left[r.a] = true
            C.loose = { d = d, a = r.a, r = r, others = {} }
            save_soon()
        end
    end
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
    if not id then return let_loose() end
    local d = desk(id)
    local sw, sh = a.w, a.h
    if m then sw, sh = size(m) end
    if fit(d, room_of(a, m), sw, sh) then tidy(id) end
    local here = {}
    for _, t in ipairs(ctx.targets) do
        if t.window then here[t.window.address] = t end
    end
    -- Gone, or no longer a tile.
    -- (Told of one by one when the config is read again: one still tiled
    -- on this workspace keeps its place.)
    local gone
    for i = #d.tiles, 1, -1 do
        local address = d.tiles[i].a
        local w = not here[address] and find(address)
        if not here[address] and not (w and C.kept[address]) and not (w and w.mapped and not w.floating and w.workspace and w.workspace.id == id) then
            local r = take_out(d, address)
            d.left[address] = w and w.mapped and w.floating or nil
            -- (Taken by the mouse, maybe: `haul`.)
            if d.left[address] then C.loose = { d = d, a = address, r = r, others = { table.unpack(d.tiles) } } end
            gone = true
        end
    end
    if gone then
        close_up(d)
        save_soon()
    end
    for _, t in ipairs(ctx.targets) do
        local w = t.window
        if w and not tile_of(d, w.address) then
            add(d, w, m)
            save_soon()
            -- A floating one made a tile keeps the focus: nothing tells of it.
            local address = w.address
            hl.timer(function()
                local now = hl.get_active_window()
                if now and now.address == address then C.show(address, true) end
            end, { timeout = 1, type = "oneshot" })
        end
    end
    for _, t in ipairs(ctx.targets) do
        if t.window then changes(d, id, t.window) end
    end
    local mx, my = m and m.x or 0, m and m.y or 0
    local b = tonumber(hl.get_config("general.border_size")) or 0
    for _, r in ipairs(d.tiles) do
        local t = here[r.a]
        if t then
            local x, y = mx + r.x - d.cam.x, my + r.y - d.cam.y
            if C.mapped and m and (x >= mx + sw or y >= my + sh or x + r.w <= mx or y + r.h <= my) then x, y = corner(m, r.w, r.h) end
            -- Its border around the screen, not in it: its size stays.
            local o = C.full[r.a] and b or 0
            t:place({ x = x - o, y = y - o, w = r.w + 2 * o, h = r.h + 2 * o })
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

-- The one that has the full screen gives it back, and stays where it is.
local function lend(d, ws)
    local w = ws and ws.has_fullscreen and ws.fullscreen_window
    local r = w and w.fullscreen == 2 and C.full[w.address] and tile_of(d, w.address)
    if not r then return false end
    d.cam = { x = r.x, y = r.y }
    C.full[r.a].held = false
    state(r.a, false)
    return true
end

-- The screen came to rest over one that is to have all of it: so it has.
local rest
function rest(ms)
    if not next(C.full) then return end
    if C.resting then C.resting:set_enabled(false) end
    C.resting = hl.timer(function()
        C.resting = nil
        if C.riding or C.mapped or C.grab or C.haul then return end
        local d, m = here()
        local w = d and hl.get_active_window()
        local r = w and C.full[w.address] and tile_of(d, w.address)
        if not r or not (is_full(w) or w.xwayland) or w.fullscreen == 2 or w.floating or math.abs(r.x - d.cam.x) > 0.6 or math.abs(r.y - d.cam.y) > 0.6 then return end
        if not w.workspace or w.workspace.id ~= m.active_workspace.id then return end
        state(r.a, true)
    end, { timeout = ms or 320, type = "oneshot" })
end
C.rest = rest

-- The screen there (px), the floating ones along.
local function look(d, m, x, y, up)
    local full = m.active_workspace and m.active_workspace.fullscreen_window
    local r = full and tile_of(d, full.address)
    if r and (math.abs(r.x - x) > 0.6 or math.abs(r.y - y) > 0.6) then lend(d, m.active_workspace) end
    rest()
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

-- The screen came to rest: the focus to what is on it, `want` if it was
-- meant.
local function settle(d, m, ws, want)
    lost(false)
    local now = hl.get_active_window()
    if not want and now and now.workspace and now.workspace.id == ws.id and seen(now, m) >= 0.5 then return end
    local best, much = want and find(want), 2
    for _, w in ipairs(best and {} or windows(ws.id)) do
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

-- Where the screen has to be to have all of `r` in it, from `cam` no further
-- than need be; of one that is too big its beginning. (map.rs: `reveal`.)
local function reveal(d, r, cam)
    if r.a and C.full[r.a] then return r.x, r.y end
    local o = d.room
    local function way(at, long, from, have, now)
        local lo, hi = at + long - from - have, at - from
        if lo > hi then return hi end
        return math.max(lo, math.min(hi, now))
    end
    return way(r.x, r.w, o.x, o.w, cam.x), way(r.y, r.h, o.y, o.h, cam.y)
end

-- To a window of this plane.
local function show_at(d, m, ws, w, sure)
    if not d.room then return end
    local r, p = tile_of(d, w.address), d.parked[w.address]
    if not r and not w.floating then return end
    if not p and seen(w, m) >= 0.5 and not (sure and r) then return end
    r = r or { x = (p and p.x or w.at.x + d.cam.x) - m.x, y = (p and p.y or w.at.y + d.cam.y) - m.y, w = w.size.x, h = w.size.y }
    fly(d, m, ws, reveal(d, r, d.cam))
end

-- The screen to this window; `sure`: also if it is in sight, but askew.
show = function(address, sure)
    local w = find(address)
    -- (Closed as soon as it had the focus.)
    if not w or not w.workspace then return end
    local d, m, ws = here(w.workspace.monitor)
    if not d or C.riding or C.mapped or C.haul or C.grab or w.workspace.id ~= ws.id or w.pinned then return end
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
    if not C.on or not w then return end
    local ok, address, id = pcall(function() return w.address, w.workspace and w.workspace.id end)
    if not ok or not address then return end
    -- Where there is no canvas it does as Hyprland would have.
    local ws = w.workspace
    if C.under == 2 and id and not w.floating and w.fullscreen == 0 and ws.has_fullscreen and ws.tiled_layout ~= "lua:" .. LAYOUT and ws.fullscreen_window then
        local over = ws.fullscreen_window.address
        hl.timer(function()
            local o = find(over)
            if o and (o.fullscreen or 0) ~= 0 then
                hl.dispatch(hl.dsp.window.fullscreen({ mode = o.fullscreen == 1 and "maximized" or "fullscreen", action = "unset", window = "address:" .. over }))
            end
        end, { timeout = 1, type = "oneshot" })
    end
    local d = id and C.desks[id]
    -- (A game moved away asks for the focus it has: no reason to go back.)
    if d and d.now == address and C.full[address] then return rest() end
    if d and d.now ~= address then d.was, d.now = d.now, address end
    rest()
    if C.riding or C.mapped or C.grab or C.haul or address == C.quiet then return end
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

-- After it too, of one that floats again: the tiles and the screen as they
-- were before it came among them.
function C.floated(id, address, before)
    still_a_bit()
    hl.dispatch(hl.dsp.window.float({ action = "toggle", window = "address:" .. address }))
    local d, ws = C.desks[id], hl.get_workspace(id)
    if not d or not ws or not ws.monitor or #before.tiles ~= #d.tiles then return end
    for _, q in ipairs(before.tiles) do
        local n = tile_of(d, q.a)
        if not n or math.abs(n.w - q.w) > 1 or math.abs(n.h - q.h) > 1 then return end
    end
    set(d, before.tiles)
    local d2, m, now = here(ws.monitor)
    if d2 and now.id == id and not C.riding and not C.mapped then look(d, m, before.cam.x, before.cam.y, {}) else d.cam = before.cam end
end

-- After `changes`: the screen right over it, or back to where it was.
function C.turned(id, address, cam)
    local d, ws, w = C.desks[id], hl.get_workspace(id), find(address)
    local r = d and tile_of(d, address)
    if not r or not ws or not ws.monitor then return end
    local on = C.full[address] ~= nil
    if on and w.fullscreen ~= 2 and w.focus_history_id ~= 0 then return end
    if not on and w.focus_history_id ~= 0 then return C.relay(id) end
    local x, y = r.x, r.y
    if not on then x, y = reveal(d, r, cam or d.cam) end
    local d2, m, now = here(ws.monitor)
    if d2 and now.id == id and not C.riding and not C.mapped then
        if on and w.fullscreen == 2 then still_a_bit() end
        look(d, m, x, y, lift(d, ws))
        park_soon(id)
    else
        d.cam = { x = x, y = y }
    end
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

C.relay = relay

-- A window at x, y of a plane: who is where then. (Its corner, px from the
-- monitor's own; `others`: as they lie without it.)
local function held_at(address, id, x, y)
    local d, w = C.desks[id], find(address)
    if not d or not d.room or not w then return end
    local r, s = { a = address, x = x, y = y }, C.known[address]
    if s then r.w, r.h = s.w, s.h else r.w, r.h = first_size(d, w) end
    if C.full[address] then r.w, r.h = d.screen.w, d.screen.h end
    return arranged(d, r, without(d.tiles, address)), d, w
end

local function told(all)
    local out = {}
    for _, r in ipairs(all or {}) do out[#out + 1] = string.format("%s %.1f %.1f %.1f %.1f", r.a, r.x, r.y, r.w, r.h) end
    return table.concat(out, ";")
end

-- For the map: how they would lie, nothing is done yet.
function C.try(address, id, x, y) return told((held_at(address, id, x, y))) end

-- A window put down on it, a floating one just there.
function C.put(address, id, x, y)
    local w = find(address)
    local d = w and desk(id)
    if not d then return end
    local from = w.workspace and w.workspace.id
    local there = from == id
    if w.floating then
        if not there then hl.dispatch(hl.dsp.window.move({ workspace = id, window = "address:" .. address, follow = false })) end
        local ws = hl.get_workspace(id)
        local m = ws and ws.monitor
        if m then
            d.parked[address] = nil
            move_to(address, x + m.x - d.cam.x, y + m.y - d.cam.y)
            park_soon(id)
        end
        if C.mapped then C.map(true) end
    elseif there then
        local all = held_at(address, id, x, y)
        if all then set(d, all) end
    else
        d.want = d.want or {}
        d.want[address] = { x = x, y = y }
        hl.dispatch(hl.dsp.window.move({ workspace = id, window = "address:" .. address, follow = false }))
        relay(from)
    end
    relay(id)
    save()
end

-- The edges of a tile elsewhere: `e` = { l = , t = , r = , b = } on the
-- plane, those that move. `base`: how all lay before; `reach`: drawn from so
-- far to what goes well.
local function sized(d, address, base, e, reach)
    if C.full[address] then return end
    local o, r, others = d.room, nil, {}
    for _, q in ipairs(base) do
        if q.a == address then r = K.copy(q) else others[#others + 1] = q end
    end
    if not r then return end
    for _, n in ipairs({ "l", "r", "t", "b" }) do
        local v = e[n]
        if v then
            local flat = n == "l" or n == "r"
            if reach then v = K.stop(r, n, v, others, o.g, flat and o.w or o.h, reach) end
            if not C.sticky then v = K.wall(r, n, v, others, o.g) end
            if n == "l" then
                v = math.min(v, r.x + r.w - SMALLEST.w)
                r.x, r.w = v, r.x + r.w - v
            elseif n == "r" then
                r.w = math.max(v - r.x, SMALLEST.w)
            elseif n == "t" then
                v = math.min(v, r.y + r.h - SMALLEST.h)
                r.y, r.h = v, r.y + r.h - v
            else
                r.h = math.max(v - r.y, SMALLEST.h)
            end
        end
    end
    if not C.sticky or #others == 0 then return { r, table.unpack(others) } end
    local cx, cy = K.middle(base)
    return form(d).island({ r, table.unpack(others) }, o.g, CALMER, cx, cy)
end

-- For the map: an edge or a corner there, `done`: and so it stays.
function C.size(address, id, e, reach, done)
    local d = C.desks[id]
    if not d or not d.room then return "" end
    local all = sized(d, address, d.tiles, e, reach)
    if done and all then
        set(d, all)
        relay(id)
        remember(d, address)
        save()
    end
    return told(all)
end

-- The map is up, or gone: see `corner`.
function C.map(on)
    if not on and not C.mapped then return end
    still_a_bit()
    for id, d in pairs(on and C.desks or {}) do lend(d, hl.get_workspace(id)) end
    C.mapped = on or nil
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
    rest(120)
end

---------------------------------------------------------------- the fingers

local function bounds(d)
    local x0, x1, y0, y1
    for _, r in ipairs(d.tiles) do
        x0, x1 = math.min(x0 or r.x, r.x), math.max(x1 or r.x, r.x + r.w)
        y0, y1 = math.min(y0 or r.y, r.y), math.max(y1 or r.y, r.y + r.h)
    end
    local o = d.room
    if not x0 or not o then return 0, 0, 0, 0 end
    -- Up to an empty screen beside the last of them.
    return x0 - o.x - o.w - o.g, x1 - o.x + o.g, y0 - o.y - o.h - o.g, y1 - o.y + o.g
end
local function clamp(v, a, b) return math.max(a, math.min(b, v)) end

-- Four fingers any way: the screen goes with them; let go while they move it
-- goes on to the next window that was not all in sight, else it stays there.
-- With the map up they go over it.
-- `fast`: px of the screen a ms that are a throw, for a hand on the mouse.
function C.ride(fast)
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
        r.x = clamp(r.x - e.delta.x * r.k, x0, x1)
        r.y = clamp(r.y - e.delta.y * r.ky, y0, y1)
        if not fast then return look(r.d, r.m, r.x, r.y, r.up) end
        -- Told of every ms: whole px, and nothing to do for less than one.
        local x, y = round(r.x), round(r.y)
        if x ~= r.d.cam.x or y ~= r.d.cam.y then look(r.d, r.m, x, y, r.up) end
    end
    return {
        start = function(e)
            over = P.desks_held
            if over then return tell(e) end
            local d, m, ws = here()
            r = nil
            if not d or #d.tiles == 0 or C.grab or C.haul then return end
            local w = ws.fullscreen_window
            if ws.has_fullscreen and w then
                -- A window only made as big as the screen is one of the tiles
                -- again; one that floats has it to itself.
                still(true)
                if w.fullscreen == 1 then
                    hl.dispatch(hl.dsp.window.fullscreen({ mode = "maximized", action = "unset", window = "address:" .. w.address }))
                elseif not lend(d, ws) then
                    return still(false)
                end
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
            local x, y = r.x, r.y
            local vx, vy = -r.vx, -r.vy
            local o, meant = d.room, nil
            local ax, ay = math.abs(vx), math.abs(vy)
            if fast then ax, ay = ax * r.k, ay * r.ky end
            if math.max(ax, ay) >= (fast or FAST) then
                local dx, dy = vx > 0 and 1 or -1, 0
                if ay > ax then dx, dy = 0, vy > 0 and 1 or -1 end
                -- Where it would run on to; the nearest there of those ahead
                -- that were not all in sight as it began.
                local to = { x = x + (dx ~= 0 and vx * r.k * 60 or 0) + o.x, y = y + (dy ~= 0 and vy * r.ky * 60 or 0) + o.y, w = o.w, h = o.h }
                local best, much
                for _, q in ipairs(d.tiles) do
                    local fx, fy = reveal(d, q, { x = r.fx, y = r.fy })
                    local ahead = (fx - r.fx) * dx + (fy - r.fy) * dy
                    if ahead > 2 then
                        local qx, qy = math.abs(q.x + q.w / 2 - to.x - to.w / 2), math.abs(q.y + q.h / 2 - to.y - to.h / 2)
                        local far = dx ~= 0 and qx + qy * 2 or qy + qx * 2
                        if not much or far < much then best, much = q, far end
                    end
                end
                if best then
                    -- From where it was, so what stood in line still does.
                    if dx ~= 0 then x, y = reveal(d, best, { x = r.fx, y = y }) else x, y = reveal(d, best, { x = x, y = r.fy }) end
                    meant = best.a
                else
                    -- Nobody there: back. (Slowly one can go and look.)
                    x, y = r.fx, r.fy
                end
            else
                -- A side of a window near the screen's own.
                local bx, by
                for _, q in ipairs(d.tiles) do
                    if q.x < x + o.x + o.w and q.x + q.w > x + o.x and q.y < y + o.y + o.h and q.y + q.h > y + o.y then
                        local full = C.full[q.a]
                        for _, v in ipairs(full and { q.x } or { q.x - o.x, q.x + q.w - o.x - o.w }) do
                            if math.abs(v - x) < DRAWN * sw and (not bx or math.abs(v - x) < math.abs(bx - x)) then bx = v end
                        end
                        for _, v in ipairs(full and { q.y } or { q.y - o.y, q.y + q.h - o.y - o.h }) do
                            if math.abs(v - y) < DRAWN * sh and (not by or math.abs(v - y) < math.abs(by - y)) then by = v end
                        end
                    end
                end
                x, y = bx or x, by or y
            end
            local x0, x1, y0, y1 = bounds(d)
            x, y = clamp(x, x0, x1), clamp(y, y0, y1)
            still(false)
            look(d, m, x, y, r.up)
            r, C.riding = nil, nil
            settle(d, m, ws, meant)
            park_soon(ws.id)
        end,
    }
end

---------------------------------------------------------------- the keys

-- `hl.dsp.focus` for a window: under what has the full screen Hyprland gives
-- the focus to none (see `C.look`), so that one makes way first.
function P.focus(to_)
    local w = to_ and to_.window and find((tostring(to_.window):gsub("^address:", "")))
    for id, d in pairs(C.on and C.desks or {}) do
        local ws = hl.get_workspace(id)
        local over = ws and ws.has_fullscreen and ws.fullscreen_window
        if over and not (w and (w.address == over.address or not w.workspace or w.workspace.id ~= id)) and lend(d, ws) then rest() end
    end
    return hl.dsp.focus(to_)
end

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

-- To the window that way. False: no canvas here.
function C.focus(name)
    if C.mapped then return true end
    local d, m, ws = here()
    if not d then return false end
    local way, o = WAYS[name], d.room
    if not o then return true end
    local now = hl.get_active_window()
    if now and (not now.workspace or now.workspace.id ~= ws.id or seen(now, m) < 0.05) then now = nil end
    local r = now and (tile_of(d, now.address) or { a = now.address, x = now.at.x - m.x + d.cam.x, y = now.at.y - m.y + d.cam.y, w = now.size.x, h = now.size.y })
    -- Else from the middle of the screen.
    r = r or { x = d.cam.x + o.x + o.w / 2, y = d.cam.y + o.y + o.h / 2, w = 0, h = 0 }
    local to_ = K.beside(r, d.tiles, way[1], way[2])
    return to_ and to(to_.a) or true
end

-- The window in focus past the next one that way: they change places; with
-- none there, on by its own size.
function C.carry(name)
    if C.mapped then return true end
    local d = here()
    local now = d and hl.get_active_window()
    if not now or now.floating or not d.room then return false end
    local r = tile_of(d, now.address)
    if not r then return false end
    local way, g = WAYS[name], d.room.g
    local others = without(d.tiles, r.a)
    local n = K.beside(r, others, way[1], way[2])
    r = K.copy(r)
    lend(d, hl.get_active_workspace())
    if n then
        local i = select(2, tile_of({ tiles = others }, n.a))
        n = K.copy(n)
        others[i] = n
        local p, s, q = "x", "w", "y"
        if way[2] ~= 0 then p, s, q = "y", "h", "x" end
        local lo, hi = math.min(r[p], n[p]), math.max(r[p] + r[s], n[p] + n[s])
        if way[1] + way[2] > 0 then n[p], r[p] = lo, hi - r[s] else r[p], n[p] = lo, hi - n[s] end
        r[q], n[q] = n[q], r[q]
        if C.sticky then
            local cx, cy = K.middle(d.tiles)
            set(d, form(d).island({ r, table.unpack(others) }, g, CALM, cx, cy))
        else
            -- They were not of one size: what does not fit goes beside.
            n.x, n.y = K.spare(n, without(others, n.a), g)
            r.x, r.y = K.spare(r, others, g)
            others[#others + 1] = r
            set(d, others)
        end
    else
        r.x, r.y = r.x + way[1] * (r.w + g), r.y + way[2] * (r.h + g)
        if C.sticky then
            set(d, arranged(d, r, others))
        else
            r.x, r.y = K.spare(r, others, g)
            others[#others + 1] = r
            set(d, others)
        end
    end
    save_soon()
    hl.dispatch(hl.dsp.layout("look"))
    show(now.address, true)
    return true
end

-- The keys' px: its right and lower sides.
function C.resize(dx, dy)
    if C.mapped then return true end
    local d = here()
    local now = d and hl.get_active_window()
    if not now or now.floating or not d.room then return false end
    local r = tile_of(d, now.address)
    if not r then return false end
    if C.full[r.a] then return true end
    local e, other = {}, without(d.tiles, r.a)
    -- Drawn on to what goes well, never back to where it was.
    local function on(edge, at, by, have)
        if by == 0 then return end
        local v = K.stop(r, edge, at + by, other, d.room.g, have, DRAW)
        e[edge] = (v - at) * by > 0 and v or at + by
    end
    on("r", r.x + r.w, dx, d.room.w)
    on("b", r.y + r.h, dy, d.room.h)
    local all = sized(d, r.a, d.tiles, e)
    if all then set(d, all) end
    remember(d, r.a)
    save_soon()
    hl.dispatch(hl.dsp.layout("look"))
    return true
end

-- As big as the screen's room, and once more as it was. One that has that
-- size anyway, or the full screen, stays as it is. False: none of ours.
function C.unfold(address)
    local d, m, ws = here()
    if not d or not d.room then return false end
    if C.mapped or C.riding or C.grab or C.haul then return true end
    local now = hl.get_active_window()
    address = address or now and now.address
    local r = address and tile_of(d, address)
    if not r then return false end
    if C.full[address] then return true end
    local o, f, cam = d.room, C.wide[address], nil
    if math.abs(r.w - o.w) < 2 and math.abs(r.h - o.h) < 2 then
        if not f then return true end
        C.wide[address] = nil
        cam = back(d, r, f)
    else
        f = grow(d, r, o.w, o.h)
        f.wide, f.after = true, copies(d.tiles)
        C.wide[address] = f
    end
    r = tile_of(d, address)
    if not now or now.address ~= address then
        C.quiet = address
        hl.dispatch(hl.dsp.focus({ window = "address:" .. address }))
        C.quiet = nil
    end
    local x, y = reveal(d, r, cam or d.cam)
    look(d, m, x, y, lift(d, ws))
    park_soon(ws.id)
    -- The pointer stays with it: the next double click is for the same one.
    local p, l, t = hl.get_cursor_pos(), m.x + r.x - x, m.y + r.y - y
    if p and hl.get_config("cursor.no_warps") ~= true and (p.x < l or p.x >= l + r.w or p.y < t or p.y >= t + r.h) then
        local px, py = round(l + r.w / 2), round(t + r.h / 2)
        hl.dispatch(hl.dsp.cursor.move({ x = px, y = py }))
        if P.held then P.held.x, P.held.y = px, py end
    end
    insist(address)
    return true
end

---------------------------------------------------------------- the mouse

-- Hyprland takes a press on a window's border for itself (`resize_on_border`)
-- and one with Super held, but knows nothing to do with it here: the sizes
-- are ours to follow the pointer with.
local BORDER, CORNER = 15, 24
-- As far as this (px) a press of the right button may still be a click.
local CLICK = 18

local function inside(x, y, r) return x >= r.x and y >= r.y and x < r.x + r.w and y < r.y + r.h end

-- Something of a shell's or a menu's lies there over the windows.
local function covered(m, x, y)
    for _, l in ipairs(hl.get_layers()) do
        if l.mapped and l.layer >= 2 and l.monitor and l.monitor.name == m.name and l.keyboard_interactivity ~= 0 and inside(x, y, l) then return true end
    end
    return false
end

local function grab(by_super)
    if C.grab or C.haul or C.riding or C.mapped then return end
    local d, m, ws = here()
    local p = d and d.room and hl.get_cursor_pos()
    if not p or ws.has_fullscreen or covered(m, p.x, p.y) then return end
    for _, w in ipairs(floats(ws)) do
        if inside(p.x, p.y, { x = w.at.x - BORDER, y = w.at.y - BORDER, w = w.size.x + 2 * BORDER, h = w.size.y + 2 * BORDER }) then return end
    end
    local x, y, o = p.x - m.x + d.cam.x, p.y - m.y + d.cam.y, d.room
    local best, near
    for _, r in ipairs(d.tiles) do
        local dx, dy = math.max(r.x - x, x - r.x - r.w, 0), math.max(r.y - y, y - r.y - r.h, 0)
        local far = math.max(dx, dy)
        if far <= (by_super and 0 or BORDER) and (not near or far < near) then best, near = r, far end
    end
    if not best then return end
    local e = {}
    if by_super then
        e[x < best.x + best.w / 2 and "l" or "r"], e[y < best.y + best.h / 2 and "t" or "b"] = true, true
    else
        -- In a window: a click for its program.
        if near < 0.5 then return end
        if p.x - m.x < o.x - o.g or p.y - m.y < o.y - o.g or p.x - m.x > o.x + o.w + o.g or p.y - m.y > o.y + o.h + o.g then return end
        e = K.edges(best, x, y, CORNER)
        if not next(e) then return end
    end
    local g = { d = d, a = best.a, base = d.tiles, e = e, x = p.x, y = p.y, r = K.copy(best) }
    C.grab = g
    g.timer = hl.timer(function()
        local q = hl.get_cursor_pos()
        if not q or C.grab ~= g or (q.x == g.lx and q.y == g.ly) then return end
        local mx, my = q.x - g.x, q.y - g.y
        -- (By the right button it may yet be a click: `right`.)
        if not g.moved and math.abs(mx) + math.abs(my) < (by_super and CLICK or 4) then return end
        if not g.moved then
            still(true)
            -- From here on, not with a jump.
            if by_super then g.x, g.y, mx, my = q.x, q.y, 0, 0 end
        end
        g.moved, g.lx, g.ly = true, q.x, q.y
        local r = g.r
        local all = sized(d, g.a, g.base, {
            l = e.l and r.x + mx or nil, r = e.r and r.x + r.w + mx or nil,
            t = e.t and r.y + my or nil, b = e.b and r.y + r.h + my or nil,
        }, DRAW)
        if not all then return end
        set(d, all)
        hl.dispatch(hl.dsp.layout("look"))
    end, { timeout = 8, type = "repeat" })
end

-- A tile dragged with Super: Hyprland has it float for so long. In an island
-- the others make way where it would go.
local function haul()
    if C.grab or C.haul or C.riding or C.mapped then return end
    local d, m, ws = here()
    local p = d and d.room and hl.get_cursor_pos()
    if not p or ws.has_fullscreen then return end
    -- Hyprland's own bind came first: it floats already.
    let_loose()
    local r, l, others = nil, C.loose, nil
    for _, w in ipairs(floats(ws)) do
        if inside(p.x, p.y, { x = w.at.x, y = w.at.y, w = w.size.x, h = w.size.y }) then
            if not l or l.a ~= w.address or l.d ~= d then return end
            r, others = l.r, l.others
        end
    end
    if not r then
        for _, q in ipairs(d.tiles) do
            if inside(p.x - m.x + d.cam.x, p.y - m.y + d.cam.y, q) then r = q end
        end
        if not r then return end
        others = without(d.tiles, r.a)
    end
    local h = { d = d, a = r.a, others = others }
    C.haul = h
    if not C.sticky then return end
    h.timer = hl.timer(function()
        local w = C.haul == h and find(h.a)
        if not w or not w.floating or not w.workspace or w.workspace.id ~= ws.id then return end
        local q = { a = h.a, w = r.w, h = r.h }
        q.x, q.y = w.at.x + w.size.x / 2 - m.x + d.cam.x - r.w / 2, w.at.y + w.size.y / 2 - m.y + d.cam.y - r.h / 2
        local all = arranged(d, q, h.others)
        if q.x == h.x and q.y == h.y then return end
        h.x, h.y = q.x, q.y
        set(d, without(all, h.a))
        hl.dispatch(hl.dsp.layout("look"))
    end, { timeout = 30, type = "repeat" })
end

local function let_go()
    local g, h = C.grab, C.haul
    C.grab = nil
    if g then
        g.timer:set_enabled(false)
        if g.moved then
            still(false)
            remember(g.d, g.a)
            save_soon()
        end
    end
    if h then
        if h.timer then h.timer:set_enabled(false) end
        -- The tile is back a little later.
        hl.timer(function()
            if C.haul ~= h then return end
            C.haul, C.loose = nil, nil
            -- To float, it was told to leave the full screen.
            if C.full[h.a] and tile_of(h.d, h.a) then state(h.a, false) end
            if tile_of(h.d, h.a) then show(h.a, true) end
        end, { timeout = 120, type = "oneshot" })
    end
end

-- The right button twice, with Super or the button held: the window under the
-- pointer unfolds. Where there is no canvas, as Hyprland has it.
-- A hand that holds another button is not steady: so far (px) it may go
-- between the two clicks (within one: `CLICK`).
local TWICE, BETWEEN = 500, 40
local function twice()
    local d, m, ws = here()
    if not d then
        local w, on = hl.get_active_window(), hl.get_active_monitor()
        if not w or not on or P.is_game(on) or w.fullscreen == 2 then return end
        return hl.dispatch(hl.dsp.window.fullscreen({ mode = "maximized", action = "toggle", window = "address:" .. w.address }))
    end
    local p = hl.get_cursor_pos()
    if not p or ws.has_fullscreen or covered(m, p.x, p.y) then return end
    for _, w in ipairs(floats(ws)) do
        if inside(p.x, p.y, { x = w.at.x, y = w.at.y, w = w.size.x, h = w.size.y }) then return end
    end
    for _, r in ipairs(d.tiles) do
        if inside(p.x - m.x + d.cam.x, p.y - m.y + d.cam.y, r) then return C.unfold(r.a) end
    end
end

local function near(a, b, far) return math.abs(a.x - b.x) + math.abs(a.y - b.y) < far end
local function right(down)
    local p, was = hl.get_cursor_pos(), C.right
    if down then
        C.right = p and { x = p.x, y = p.y, second = C.click ~= nil and near(C.click, p, BETWEEN) } or nil
        return
    end
    C.right = nil
    if not was or not p or not near(was, p, CLICK) then return end
    if was.second then
        C.click = nil
        return hl.timer(twice, { timeout = 1, type = "oneshot" })
    end
    local c = { x = p.x, y = p.y }
    C.click = c
    hl.timer(function() if C.click == c then C.click = nil end end, { timeout = TWICE, type = "oneshot" })
end

-- Without Super: hold.lua.
function C.hand_carries() if C.on then haul() end end
function C.hand_sizes()
    right(true)
    if C.on then grab(true) end
end

-- (Bound anew each time this file is run: on a live session those of the
-- version before would go on without knowing what this one does.)
for _, b in ipairs(C.binds or {}) do pcall(b.remove, b) end
C.binds = {}
local function bind(keys, what, o) C.binds[#C.binds + 1] = hl.bind(keys, what, o) end
bind("mouse:272", function() if C.on and not P.held and hl.get_config("general.resize_on_border") then grab(false) end end, { non_consuming = true, description = "pad-shell: size on the canvas" })
bind("SUPER + mouse:273", C.hand_sizes, { non_consuming = true, description = "pad-shell: size on the canvas" })
bind("SUPER + mouse:272", function() if C.on then haul() end end, { non_consuming = true, description = "pad-shell: drag on the canvas" })
for _, b in ipairs({ "mouse:272", "mouse:273" }) do
    bind(b, function()
        let_go()
        if b == "mouse:273" then right(false) end
    end, { non_consuming = true, release = true, ignore_mods = true, description = "pad-shell: the canvas lets go" })
end

---------------------------------------------------------------- games

-- A game in a window tells of one size only, and Hyprland takes it for a
-- dialog: it would hang over the tiles, out of reach of all that is done
-- with them. Made a tile of the size it came with; once, so that whoever
-- wants it floating can have it. `where`: at the place it is at.
local function is_playing(w)
    local class = w.class or ""
    return w.content_type == "game" or w.tearing_hint == true or class:find("^steam_app_%d") ~= nil or class == "gamescope" or class:find("%.exe$") ~= nil
end

C.is_playing = is_playing

local function take(w, where)
    if not C.on or C.riding or C.mapped or C.grab or C.haul then return end
    if not w or not w.mapped or not w.floating or w.pinned or (w.fullscreen or 0) ~= 0 then return end
    local ws = w.workspace
    local kept = C.kept[w.address]
    if C.taken[w.address] and not kept or not ws or not ws.id or ws.id <= 0 or ws.tiled_layout ~= "lua:" .. LAYOUT then return end
    -- Its small ones are dialogs indeed, and what is less than a tile it has.
    if not kept and (not is_playing(w) or w.size.x < 640 or w.size.y < 400) then return end
    local d = desk(ws.id)
    if kept then
        return hl.dispatch(hl.dsp.window.float({ action = "toggle", window = "address:" .. w.address }))
    end
    for _, o in ipairs(windows(ws.id)) do
        if o.address ~= w.address and o.class == w.class and tile_of(d, o.address) and o.size.x * o.size.y >= w.size.x * w.size.y then return end
    end
    local b = 2 * (tonumber(hl.get_config("general.border_size")) or 0)
    C.taken[w.address], C.own[w.address] = true, { w = w.size.x + b, h = w.size.y + b }
    if where and #d.tiles > 0 then d.left[w.address] = true end
    hl.dispatch(hl.dsp.window.float({ action = "toggle", window = "address:" .. w.address }))
    save_soon()
end

-- One that floats went over to the full screen: a tile for as long. A game
-- stays one.
local function take_full(address)
    local w = find(address)
    local ws = w and w.workspace
    if not C.on or not w or not w.floating or w.fullscreen ~= 2 or not ws or not ws.id or ws.id <= 0 or ws.tiled_layout ~= "lua:" .. LAYOUT then return end
    if C.riding or C.mapped or C.grab or C.haul then return end
    still_a_bit()
    local d = desk(ws.id)
    local before = not is_playing(w) and { tiles = copies(d.tiles), cam = { x = d.cam.x, y = d.cam.y } } or nil
    C.taking = address
    hl.dispatch(hl.dsp.window.float({ action = "toggle", window = "address:" .. address }))
    if C.full[address] then C.full[address].float = before end
    state(address, true)
    C.taking = nil
    if is_playing(w) then C.taken[address] = true end
    save_soon()
end

-- Not at once: some open small and grow.
local function take_soon(w)
    local ok, address = pcall(function() return w.floating and w.address end)
    if not C.on or not ok or not address then return end
    hl.timer(function() take_full(address) end, { timeout = 30, type = "oneshot" })
    for _, ms in ipairs({ 150, 1000, 4000 }) do
        hl.timer(function() take(find(address)) end, { timeout = ms, type = "oneshot" })
    end
end

---------------------------------------------------------------- on and off

-- Floating ones out of sight where there is no canvas any more.
local function bring_back()
    for _, ws in ipairs(hl.get_workspaces()) do
        local d, m = ws.id and C.desks[ws.id], ws.monitor
        if d and m and ws.tiled_layout ~= "lua:" .. LAYOUT then
            local sw, sh = size(m)
            -- What believes it has the full screen has it now.
            for _, r in ipairs(d.tiles) do
                local w = C.full[r.a] and find(r.a)
                if w and w.fullscreen ~= 2 then state(r.a, true) end
                C.full[r.a] = nil
            end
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
    -- Another window in focus: Hyprland would have the program leave the full
    -- screen, here the screen goes to that window and leaves it be.
    local under = tonumber(hl.get_config("misc.on_focus_under_fullscreen")) or 2
    if C.on and under ~= 0 then
        C.under = under
        hl.config({ misc = { on_focus_under_fullscreen = 0 } })
    elseif not C.on and C.under then
        hl.config({ misc = { on_focus_under_fullscreen = C.under } })
        C.under = nil
    end
    if C.on then
        hl.timer(function()
            for _, w in ipairs(hl.get_windows()) do
                take(w, true)
                if C.kept[w.address] and C.full[w.address] then state(w.address, false) end
                take_full(w.address)
            end
            C.kept = {}
            rest(60)
            for id in pairs(C.desks) do tidy(id) end
        end, { timeout = 400, type = "oneshot" })
    end
    if next(C.desks) then hl.timer(bring_back, { timeout = 150, type = "oneshot" }) end
end

-- The fingers are the canvas's: it is on for the monitor in focus.
function C.wanted()
    local m = hl.get_active_monitor()
    return C.on and m ~= nil and not P.is_game(m)
end

-- Put together anew, a window or so at a time: with a few dozen it takes
-- longer than Hyprland lets a script go on for (50 ms). They lie as they did
-- until it is done; what came or went meanwhile: from the beginning.
local AGAIN = 5
local function regather(id, d, again)
    local base, shape = copies(d.tiles), C.shape
    local function same()
        if #d.tiles ~= #base then return false end
        for i, r in ipairs(d.tiles) do
            local o = base[i]
            if r.a ~= o.a or r.x ~= o.x or r.y ~= o.y or r.w ~= o.w or r.h ~= o.h then return false end
        end
        return true
    end
    local job, out = {}, nil
    local go = coroutine.create(function() out = form(d).gather(base, d.room.g, coroutine.yield) end)
    d.job = job
    job.timer = hl.timer(function()
        if d.job ~= job then return job.timer:set_enabled(false) end
        local ok, why = true, nil
        if C.desks[id] == d and C.on and C.sticky and C.shape == shape and d.room and same() then
            -- (The others' shape may have been asked for in between.)
            form(d)
            ok, why = coroutine.resume(go)
            if ok and coroutine.status(go) ~= "dead" then return end
        end
        job.timer:set_enabled(false)
        d.job = nil
        if not ok then error(why, 0) end
        if C.desks[id] ~= d or not C.on or not C.sticky or C.shape ~= shape or not d.room then return end
        if not same() or C.grab or C.haul or C.riding then
            if again > 0 then regather(id, d, again - 1) end
            return
        end
        set(d, out)
        relay(id)
        save_soon()
        local e, _, ws = here()
        local now = e == d and hl.get_active_window()
        if now and not C.mapped and now.workspace and now.workspace.id == ws.id then show(now.address, true) end
    end, { timeout = 1, type = "repeat" })
end

-- `sticky`: they keep together; else each stays where it was put. `shape`:
-- what in (pack.lua, `shaped`).
function C.set(on, sticky, shape)
    C.on = on and true or false
    sticky = sticky and true or false
    -- (The first time after the config was read it is told how it was: they lie
    -- as they are to.)
    local pull = sticky and not C.sticky and C.told
    -- Gathered anew, nobody clings to where it was.
    local anew = sticky and C.told and C.shape ~= shape
    C.told = true
    C.sticky, C.shape = sticky, shape
    C.look()
    if not (pull or anew) or not C.on then return end
    for id, d in pairs(C.desks) do
        local n = #d.tiles
        if anew and d.room and n > 1 then
            regather(id, d, AGAIN)
        else
            close_up(d)
            if n > 1 then relay(id) end
        end
    end
    save_soon()
    local d, m, ws = here()
    local now = d and hl.get_active_window()
    if now and not C.mapped and now.workspace and now.workspace.id == ws.id then show(now.address, true) end
end

-- A new one under what has the full screen: the screen goes to it.
local function comes(w)
    local ok, address, ws = pcall(function() return not w.floating and w.address, w.workspace end)
    if not C.on or not ok or not address or not ws or is_full(w) then return end
    local over = ws.has_fullscreen and ws.fullscreen_window
    if not over or over.address == address or not C.full[over.address] then return end
    -- (It may be closed by then, and its workspace gone.)
    local id = ws.id
    hl.timer(function()
        local d = C.desks[id]
        if d and not C.riding and not C.mapped and tile_of(d, address) then to(address) end
    end, { timeout = 20, type = "oneshot" })
end

for _, s in ipairs(C.subs or {}) do s:remove() end
C.subs = {
    hl.on("window.active", on_active),
    hl.on("window.open", take_soon),
    hl.on("window.open", comes),
    hl.on("window.fullscreen", take_soon),
    hl.on("window.close", function(w)
        local ok, address = pcall(function() return w.address end)
        if not ok or not address then return end
        for _, d in pairs(C.desks) do d.left[address], d.parked[address] = nil, nil end
    end),
    hl.on("window.move_to_workspace", function(w)
        local ok, address, id = pcall(function() return w.address, w.workspace and w.workspace.id end)
        if not ok or not address then return end
        for n, d in pairs(C.desks) do
            -- (An emptied workspace is not laid out any more.)
            if n ~= id then
                d.left[address], d.parked[address] = nil, nil
                if id and id > 0 and #d.tiles == 1 then take_out(d, address) end
            end
        end
    end),
    hl.on("monitor.focused", function() if C.fingers then C.fingers() end end),
    hl.on("config.unload", function()
        let_loose()
        keep_games()
        save()
    end),
    hl.on("window.destroy", function(w)
        local ok, address = pcall(function() return w.address end)
        if not ok or not address then return end
        C.known[address], C.own[address], C.taken[address], C.full[address], C.wide[address] = nil, nil, nil, nil, nil
        for id, d in pairs(C.desks) do
            if take_out(d, address) then
                close_up(d)
                hl.timer(function() relay(id) end, { timeout = 1, type = "oneshot" })
            end
        end
        save_soon()
    end),
    hl.on("input.keyboard.key", on_key),
}
C.look()
-- The shell that had the map up is gone.
C.map(false)

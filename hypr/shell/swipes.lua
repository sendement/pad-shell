-- Fingers on the touchpad. What each does comes from the settings
-- (gestures.lua, written by pad-shell); a gesture of user/ on the same
-- fingers goes first.

local P = padshell
-- Ours in force, and the user's own: { fingers, direction }.
P.swipes = P.swipes or {}
P.their_swipes = P.their_swipes or {}
-- The panel's while it is up: { fingers, direction }.
P.pinches = P.pinches or {}

-- Which ways a direction covers.
local COVERS = {
    swipe = { "left", "right", "up", "down" }, horizontal = { "left", "right" }, vertical = { "up", "down" },
    pinch = { "pinchin", "pinchout" },
}
local function clash(a, b)
    if a.fingers ~= b.fingers then return false end
    for _, x in ipairs(COVERS[a.direction] or { a.direction }) do
        for _, y in ipairs(COVERS[b.direction] or { b.direction }) do
            if x == y then return true end
        end
    end
    return false
end

-- Once only: Hyprland shows an error for one that is not there.
local function drop(s)
    if s.gone then return end
    s.gone = true
    pcall(hl.gesture, { fingers = s.fingers, direction = s.direction, action = "unset" })
end
local function put(s, action)
    if not pcall(hl.gesture, { fingers = s.fingers, direction = s.direction, action = action }) then return false end
    s.gone = nil
    return true
end

-- The user's: ours on these fingers makes way.
function P.their_swipe(spec)
    if spec.mods and spec.mods ~= "" then return end
    for _, ours in ipairs({ P.swipes, P.pinches }) do
        for i = #ours, 1, -1 do
            if clash(ours[i], spec) then
                drop(ours[i])
                table.remove(ours, i)
            end
        end
    end
    P.their_swipes[#P.their_swipes + 1] = { fingers = spec.fingers, direction = spec.direction }
end

-- So far (px of the touchpad) before it is meant; a step of what goes on
-- while the fingers do.
local MEANT, STEP = 50, 35

-- While the switcher is up (profiles.lua, hold_desks) the fingers are its:
-- told of by Hyprland's event socket, src/swipes.rs listens.
local WINDOW = 90
local ITS = { switcher = true, show_desktop = true, volume_up = true, volume_down = true, track_prev = true, track_next = true }
local function tell(what) hl.dispatch(hl.dsp.event("pad-shell-swipe " .. what)) end
local function act(run, what)
    if not what then return end
    if P.desks_held then
        if what == "focus_left" then tell("step -1") elseif what == "focus_right" then tell("step 1") end
        if not ITS[what] then return end
    end
    hl.exec_cmd(run .. what)
end
local function through()
    local function go(e) tell(string.format("by %.2f", e.delta.x)) end
    return { start = go, update = go, finish = function() tell("end 0") end }
end

-- The panel is pulled from its side and pushed back; in the switcher they go
-- from window to window.
local function side()
    local x, was = 0, 0
    local function go(e)
        if not P.desks_held then return tell(string.format("pull %.2f", e.delta.x)) end
        x = x + e.delta.x
        while math.abs(x - was) >= WINDOW do
            local way = x > was and 1 or -1
            was = was + way * WINDOW
            tell("step " .. way)
        end
    end
    return {
        start = function(e)
            x, was = 0, 0
            go(e)
        end,
        update = go,
        finish = function() tell("pull_end 0") end,
    }
end

-- The panel grows into its window and folds back.
local function spread()
    local function go(e) if e.type == "pinch" then tell(string.format("pinch %.3f", e.scale or 1)) end end
    return { start = go, update = go, finish = function() tell("pinch_end 0") end }
end

-- Three fingers up and down while the panel is up: from section to section,
-- there and back while they are on.
local SECTION = 45
local function sections()
    local y, was = 0, 0
    local function go(e)
        y = y + e.delta.y
        while math.abs(y - was) >= SECTION do
            local way = y > was and 1 or -1
            was = was + way * SECTION
            tell("section " .. way)
        end
    end
    return {
        start = function(e)
            y, was = 0, 0
            go(e)
        end,
        update = go,
        finish = function() end,
    }
end

-- These two grow out along with the fingers: the shell is told how much more
-- of the whole way they went, and that they are off.
local GROWS = { switcher = true, start = true }
local WAY, INWARDS, OUTWARDS = 240, 0.45, 0.8
local function growing(what, sign, alone)
    local name, was = what, 0
    -- Fingers down with the switcher up: it folds.
    local folds = P.desks_held and what == "show_desktop"
    if folds then name = "switcher" elseif not GROWS[what] or (P.desks_held and what == "start") then return nil end
    return {
        go = function(far)
            local p = far * sign
            if folds or not alone then p = math.max(p, 0) end
            if p ~= was then tell(string.format("%s %.4f", name, folds and was - p or p - was)) end
            was = p
        end,
        finish = function() tell(name .. "_end 0") end,
    }
end

-- `back`, `on`: what is done towards the left (up, inwards) and the other
-- way; once, or by steps. `among`: what they do instead while the panel is
-- up (as they came down: the swipe that opens it goes no further).
local function done(run, back, on, steps, among)
    local x, y, was, told = 0, 0, 0, false
    local less, more, inside
    local function once(what)
        if told then return end
        told = true
        act(run, what)
    end
    local function go(e)
        if inside then return among.update(e) end
        if e.type == "pinch" then
            local s = e.scale or 1
            local far = s < 1 and (s - 1) / INWARDS or (s - 1) / OUTWARDS
            if less then less.go(far) elseif s < 0.8 then once(back) end
            if more then more.go(far) elseif s > 1.25 then once(on) end
            return
        end
        x, y = x + e.delta.x, y + e.delta.y
        if less then less.go(y / WAY) end
        if more then more.go(y / WAY) end
        if less or more then return end
        local far = math.abs(x) > math.abs(y) and x or y
        local step = steps and STEP or (P.desks_held and back == "focus_left" and WINDOW)
        if step then
            while math.abs(far - was) >= step do
                local way = far > was and 1 or -1
                was = was + way * step
                act(run, way > 0 and on or back)
            end
        elseif math.abs(far) >= MEANT then
            once(far < 0 and back or on)
        end
    end
    return {
        start = function(e)
            x, y, was, told = 0, 0, 0, false
            less, more = nil, nil
            inside = among and P.panel_held and not P.desks_held
            if inside then return among.start(e) end
            less, more = growing(back, -1, not on), growing(on, 1, not back)
            go(e)
        end,
        update = go,
        finish = function()
            if less then less.finish() end
            if more then more.finish() end
        end,
    }
end

-- Fingers together and apart where the canvas is: out comes its map (the
-- switcher), and apart with it up they go down to the window chosen there.
local function over_map() return P.desks_held and P.canvas and P.canvas.wanted and P.canvas.wanted() end
local function diving()
    local function go(e) if e.type == "pinch" then tell(string.format("zoom %.3f", e.scale or 1)) end end
    return { start = go, update = go, finish = function() tell("end 0") end }
end
local function to_map(run, g)
    local plain, map, dive = done(run, g.back, g.on, g.steps), done(run, "switcher", g.on), diving()
    local now = plain
    return {
        start = function(e)
            now = over_map() and dive or (P.canvas and P.canvas.wanted and P.canvas.wanted()) and map or plain
            now.start(e)
        end,
        update = function(e) now.update(e) end,
        finish = function(e) now.finish(e) end,
    }
end

-- The panel came up or went: every pinch is its, or as it was; so are three
-- fingers up and down.
local PANEL = "pad-shell-panel"
local function free_of_theirs(s)
    for _, t in ipairs(P.their_swipes) do
        if clash(t, s) then return false end
    end
    return true
end
function P.hold_panel(on)
    P.panel_held = on or nil
    for _, s in ipairs(P.pinches) do drop(s) end
    P.pinches = {}
    if on and #P.swipes == 0 then return end
    for _, s in ipairs(P.swipes) do
        if s.direction == "pinch" then
            if on then drop(s) elseif s.gone then put(s, s.action) end
        end
    end
    if not on then return end
    for n = 2, 4 do
        local s = { fingers = n, direction = "pinch" }
        if free_of_theirs(s) and put(s, spread()) then
            P.pinches[#P.pinches + 1] = s
        end
    end
    -- Ours that way see to it themselves (`among`): these are for those
    -- set to nothing.
    for _, way in ipairs({ "up", "down" }) do
        local s = { fingers = 3, direction = way }
        local free = free_of_theirs(s)
        for _, ours in ipairs(P.swipes) do free = free and not clash(ours, s) end
        if free and put(s, sections()) then
            P.pinches[#P.pinches + 1] = s
        end
    end
end
hl.on("layer.opened", function(l) if l and l.namespace == PANEL then P.hold_panel(true) end end)
hl.on("layer.closed", function(l) if l and l.namespace == PANEL then P.hold_panel(false) end end)

-- All of ours anew. `list`: { fingers, direction, back, on, steps }, or with
-- `live`: the workspaces go with the fingers, `side`: the panel does.
function P.gestures(run, list)
    -- (hold.lua has its use of it.)
    P.run = run
    for _, s in ipairs(P.pinches) do drop(s) end
    P.pinches = {}
    for _, s in ipairs(P.swipes) do drop(s) end
    if P.canvas and P.canvas.its then drop(P.canvas.its) end
    P.swipes = {}
    local pinch
    for _, g in ipairs(list) do pinch = pinch or (g.fingers == 4 and g.direction == "pinch") end
    if #list > 0 and not pinch then list[#list + 1] = { fingers = 4, direction = "pinch" } end
    for _, g in ipairs(list) do
        local s = { fingers = g.fingers, direction = g.direction }
        local free = free_of_theirs(s)
        -- One of hyprland.lua on these fingers was there before: it stays.
        local among = g.fingers == 3 and (g.direction == "up" or g.direction == "down") and sections() or nil
        local action = g.side and side() or (g.fingers == 4 and g.direction == "pinch") and to_map(run, g) or done(run, g.back, g.on, g.steps, among)
        s.action = action
        if g.live then
            s.live = true
            action = P.desks_held and through() or "workspace"
        end
        if free and put(s, action) then
            P.swipes[#P.swipes + 1] = s
        end
    end
    if P.canvas then P.canvas.its = nil end
    P.canvas_fingers()
    -- Chosen in the panel itself, or read anew under it.
    local ok, up = pcall(hl.get_layers, { namespace = PANEL })
    if ok and up and #up > 0 then P.hold_panel(true) end
end

-- The switcher came up or went: the workspaces' fingers go to it, or back.
function P.swipes_held()
    P.canvas_fingers()
    -- On the map two and three fingers apart do as four.
    for _, s in ipairs(P.dives or {}) do drop(s) end
    P.dives = {}
    if over_map() and #P.swipes > 0 and not P.panel_held then
        for n = 2, 3 do
            local s = { fingers = n, direction = "pinch" }
            local free = free_of_theirs(s)
            for _, ours in ipairs(P.swipes) do free = free and not clash(ours, s) end
            if free and put(s, diving()) then P.dives[#P.dives + 1] = s end
        end
    end
    for _, s in ipairs(P.swipes) do
        if s.live and not (P.canvas and P.canvas.its) then
            drop(s)
            put(s, P.desks_held and through() or "workspace")
        end
    end
end

-- The canvas is on for the monitor in focus: four fingers any way move the
-- screen over it, or the map while that is up, instead of what they do else.
function P.canvas_fingers()
    local C = P.canvas
    if not C or not C.wanted then return end
    local want = C.wanted() and #P.swipes > 0
    if want == (C.its ~= nil) then return end
    local all = { fingers = 4, direction = "swipe" }
    if want and not free_of_theirs(all) then return end
    if C.its then drop(C.its) end
    C.its = nil
    for _, s in ipairs(P.swipes) do
        if clash(s, all) then
            if want then drop(s) elseif s.gone then put(s, s.live and (P.desks_held and through() or "workspace") or s.action) end
        end
    end
    if want and put(all, C.ride()) then C.its = all end
end
if P.canvas then P.canvas.fingers = P.canvas_fingers end

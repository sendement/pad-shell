-- Fingers on the touchpad. What each does comes from the settings
-- (gestures.lua, written by pad-shell); a gesture of user/ on the same
-- fingers goes first.

local P = padshell
-- Ours in force, and the user's own: { fingers, direction }.
P.swipes = P.swipes or {}
P.their_swipes = P.their_swipes or {}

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

local function drop(s) pcall(hl.gesture, { fingers = s.fingers, direction = s.direction, action = "unset" }) end

-- The user's: ours on these fingers makes way.
function P.their_swipe(spec)
    if spec.mods and spec.mods ~= "" then return end
    for i = #P.swipes, 1, -1 do
        if clash(P.swipes[i], spec) then
            drop(P.swipes[i])
            table.remove(P.swipes, i)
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

-- `back`, `on`: what is done towards the left (up, inwards) and the other
-- way; once, or by steps.
local function done(run, back, on, steps)
    local x, y, was, told = 0, 0, 0, false
    local function go(e)
        if e.type == "pinch" then
            local s = e.scale or 1
            if not told and (s < 0.8 or s > 1.25) then
                told = true
                act(run, s < 1 and back or on)
            end
            return
        end
        x, y = x + e.delta.x, y + e.delta.y
        local far = math.abs(x) > math.abs(y) and x or y
        local step = steps and STEP or (P.desks_held and back == "focus_left" and WINDOW)
        if step then
            while math.abs(far - was) >= step do
                local way = far > was and 1 or -1
                was = was + way * step
                act(run, way > 0 and on or back)
            end
        elseif not told and math.abs(far) >= MEANT then
            told = true
            act(run, far < 0 and back or on)
        end
    end
    return {
        start = function(e)
            x, y, was, told = 0, 0, 0, false
            go(e)
        end,
        update = go,
        finish = function() end,
    }
end

-- All of ours anew. `list`: { fingers, direction, back, on, steps }, or with
-- `live`: the workspaces go with the fingers.
function P.gestures(run, list)
    for _, s in ipairs(P.swipes) do drop(s) end
    P.swipes = {}
    for _, g in ipairs(list) do
        local s = { fingers = g.fingers, direction = g.direction }
        local free = true
        for _, t in ipairs(P.their_swipes) do free = free and not clash(t, s) end
        -- One of hyprland.lua on these fingers was there before: it stays.
        local action = done(run, g.back, g.on, g.steps)
        if g.live then
            s.live = true
            action = P.desks_held and through() or "workspace"
        end
        if free and pcall(hl.gesture, { fingers = g.fingers, direction = g.direction, action = action }) then
            P.swipes[#P.swipes + 1] = s
        end
    end
end

-- The switcher came up or went: the workspaces' fingers go to it, or back.
function P.swipes_held()
    for _, s in ipairs(P.swipes) do
        if s.live then
            drop(s)
            pcall(hl.gesture, { fingers = s.fingers, direction = s.direction, action = P.desks_held and through() or "workspace" })
        end
    end
end

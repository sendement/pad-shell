-- pad-shell: game and PC profiles for Hyprland.
--
-- Loaded by hyprland.lua with `require("pad-shell")`; pad-shell writes this
-- file on start and reloads it with dofile(), so it must be safe to run
-- again on a live session (old hooks are removed first).
--
-- Game profile: one app = one workspace, filling it (no gaps, borders,
-- rounding); dialogs float over their app where it puts them; workspace 1 belongs to
-- the launcher. PC profile: plain Hyprland tiling.

padshell = padshell or {}
local P = padshell

-- Window classes of the launcher that owns workspace 1, and how to start
-- it (kept running: started with pad-shell, again after it closes).
-- Keep in step with LAUNCHERS in src/actions.rs.
P.launcher = { "io.github.sendement.Lenta", "lenta" }
P.launcher_cmd = "flatpak run io.github.sendement.Lenta"
-- The PC look, given back when leaving the game profile: taken from the
-- config as hyprland.lua set it (on a reload by pad-shell the old one stays).
local function current_look()
    return {
        gaps_in = hl.get_config("general.gaps_in"),
        gaps_out = hl.get_config("general.gaps_out"),
        border_size = hl.get_config("general.border_size"),
        rounding = hl.get_config("decoration.rounding"),
    }
end
P.pc_look = P.pc_look or current_look()

local state_dir = (os.getenv("XDG_STATE_HOME") or (os.getenv("HOME") .. "/.local/state")) .. "/pad-shell"
local state_file = state_dir .. "/profile"

local function read_profile()
    local f = io.open(state_file, "r")
    if not f then return "game" end
    local p = f:read("l")
    f:close()
    return (p == "pc") and "pc" or "game"
end

local function save_profile(p)
    os.execute("mkdir -p '" .. state_dir .. "'")
    local f = io.open(state_file, "w")
    if f then
        f:write(p, "\n")
        f:close()
    end
end

local function is_launcher(w)
    for _, c in ipairs(P.launcher) do
        if w.class == c or w.initial_class == c then return true end
    end
    return false
end

local function tiled(ws, except)
    local n = {}
    for _, o in ipairs(hl.get_workspace_windows(ws)) do
        if o.address ~= except and not o.floating then n[#n + 1] = o end
    end
    return n
end

-- The lowest workspace from 2 up with no windows.
local function free_workspace()
    local used = {}
    for _, w in ipairs(hl.get_windows()) do
        if w.workspace then used[w.workspace.id] = true end
    end
    local id = 2
    while used[id] do id = id + 1 end
    return id
end

local function sel(w) return "address:" .. w.address end

-- Put a window on its own workspace and show it.
local function own_workspace(w, focus)
    local id = free_workspace()
    hl.dispatch(hl.dsp.window.move({ workspace = id, window = sel(w) }))
    if focus then hl.dispatch(hl.dsp.focus({ workspace = id })) end
end

-- A dialog bigger than the screen (they grow with the scale) has buttons out
-- of reach; an X11 one gets no clicks beyond the screen's edge at all. Into
-- the room there is. Those as big as the screen are games: left alone.
local function fit(w)
    local m = w.monitor
    if not m or not w.floating or not w.mapped or (w.fullscreen or 0) ~= 0 then return end
    local mw, mh = m.width / m.scale, m.height / m.scale
    if (m.transform or 0) % 2 == 1 then mw, mh = mh, mw end
    if w.size.x <= mw + 1 and w.size.y <= mh + 1 then return end
    local r = m.reserved
    local left, top = m.x + r.left, m.y + r.top
    local room_w, room_h = mw - r.left - r.right, mh - r.top - r.bottom
    local ww, wh = math.min(w.size.x, room_w), math.min(w.size.y, room_h)
    local x = math.max(left, math.min(w.at.x, left + room_w - ww))
    local y = math.max(top, math.min(w.at.y, top + room_h - wh))
    local function px(v) return math.floor(v) end
    hl.dispatch(hl.dsp.window.resize({ x = px(ww), y = px(wh), window = sel(w) }))
    hl.dispatch(hl.dsp.window.move({ x = px(x), y = px(y), window = sel(w) }))
end

-- Now and a little later: some open small and grow once their page is there.
local function fit_soon(w)
    if not w or not w.floating then return end
    local address = w.address
    fit(w)
    for _, ms in ipairs({ 400, 2000 }) do
        hl.timer(function()
            for _, o in ipairs(hl.get_windows()) do
                if o.address == address then fit(o) end
            end
        end, { timeout = ms, type = "oneshot" })
    end
end

local function on_open(w)
    if P.profile ~= "game" or not w then return end
    if is_launcher(w) then
        if not (w.workspace and w.workspace.id == 1) then
            hl.dispatch(hl.dsp.window.move({ workspace = 1, window = sel(w) }))
        end
        return
    end
    if w.floating then
        -- A dialog, menu or popup: over its app, where the app put it
        -- (centring moved menus away from what opened them).
        return
    end
    local ws = w.workspace and w.workspace.id
    if ws == 1 or #tiled(w.workspace, w.address) > 0 then
        own_workspace(w, true)
    end
end

local function launcher_running(except)
    for _, o in ipairs(hl.get_windows()) do
        if o.address ~= except and is_launcher(o) then return true end
    end
    return false
end

-- The PC profile closes the launcher (the shell sets this, src/theme.rs).
if P.pc_close_launcher == nil then P.pc_close_launcher = true end

local function close_launcher()
    for _, o in ipairs(hl.get_windows()) do
        if is_launcher(o) then hl.dispatch(hl.dsp.window.close({ window = sel(o) })) end
    end
end

-- Start the launcher on workspace 1 unless it is up.
function P.ensure_launcher(show)
    if not P.launcher_cmd or P.launcher_cmd == "" or launcher_running() then return end
    hl.exec_cmd(P.launcher_cmd, { workspace = show and "1" or "1 silent" })
end

-- The app on screen closed: go to the nearest app before it, else after.
local function on_close(w)
    if not w then return end
    if is_launcher(w) then
        if launcher_running(w.address) then return end
        -- Closed for the PC profile: it stays so.
        if P.profile == "pc" and P.pc_close_launcher then return end
        -- Closed or crashed: back in a moment (not at once: a crash loop
        -- should not hammer the machine), shown again if it was on screen.
        local active = hl.get_active_workspace()
        local shown = active and w.workspace and active.id == w.workspace.id
        if P.relaunch then P.relaunch:set_enabled(false) end
        P.relaunch = hl.timer(function() P.ensure_launcher(shown) end, { timeout = 2000, type = "oneshot" })
        return
    end
    if P.profile ~= "game" or not w.workspace then return end
    local id = w.workspace.id
    local active = hl.get_active_workspace()
    if not active or active.id ~= id then return end
    for _, o in ipairs(hl.get_workspace_windows(id)) do
        if o.address ~= w.address then return end
    end
    local best
    for _, o in ipairs(hl.get_windows()) do
        local oid = o.workspace and o.workspace.id
        if o.address ~= w.address and oid and oid > 0 and oid ~= id then
            if not best
                or (oid < id and (best > id or oid > best))
                or (oid > id and best > id and oid < best) then
                best = oid
            end
        end
    end
    if best then hl.dispatch(hl.dsp.focus({ workspace = best })) end
end

local function look(game)
    if game then
        hl.config({
            general = { gaps_in = 0, gaps_out = 0, border_size = 0 },
            decoration = { rounding = 0, shadow = { enabled = false } },
        })
    else
        -- The shell's theme may set the frame, the corners and the shadow
        -- (src/theme.rs).
        local l = P.pc_look
        hl.config({
            general = { gaps_in = l.gaps_in, gaps_out = l.gaps_out, border_size = l.border_size },
            decoration = { rounding = l.rounding, shadow = l.shadow or { enabled = true } },
        })
    end
end

-- Game profile on a desktop that was tiled: every extra tiled window gets
-- its own workspace, launcher windows go to 1.
function P.spread()
    for _, w in ipairs(hl.get_windows()) do
        local ws = w.workspace
        if ws and ws.id > 0 and not w.floating then
            if is_launcher(w) then
                if ws.id ~= 1 then hl.dispatch(hl.dsp.window.move({ workspace = 1, window = sel(w) })) end
            else
                local others = tiled(ws, w.address)
                if ws.id == 1 or (#others > 0 and others[1].address < w.address) then
                    own_workspace(w, false)
                end
            end
        end
    end
end

function P.set_profile(p)
    P.profile = (p == "pc") and "pc" or "game"
    look(P.profile == "game")
    if P.profile == "game" then
        -- The launcher back on workspace 1: moved there, or started.
        P.spread()
        if P.relaunch then P.relaunch:set_enabled(false) end
        P.ensure_launcher(false)
    elseif P.pc_close_launcher then
        close_launcher()
    end
    save_profile(P.profile)
    return P.profile
end

function P.toggle_profile()
    return P.set_profile(P.profile == "game" and "pc" or "game")
end

-- (Re)install hooks: a reload must not leave the old ones behind.
for _, s in ipairs(P.subs or {}) do s:remove() end
P.subs = {
    hl.on("window.open", on_open),
    hl.on("window.open", fit_soon),
    hl.on("window.active", fit_soon),
    hl.on("window.close", on_close),
}

-- The finger circles, magnifiers and the radial menu come and go and move:
-- no fading in (a magnifier would show through itself while it fades).
if P.finger_rule then P.finger_rule:set_enabled(false) end
P.finger_rule = hl.layer_rule({
    name = "pad-shell-fingers",
    match = { namespace = "pad-shell-((finger|lens|radial)[0-9]+|switcher|panel|bar|note|list)" },
    no_anim = true,
})

-- The dock shares a layer with them and stays under them all, also after it
-- was moved there anew.
if P.bar_rule then P.bar_rule:set_enabled(false) end
P.bar_rule = hl.layer_rule({
    name = "pad-shell-dock",
    match = { namespace = "pad-shell-bar" },
    order = 10,
})

-- X11 programs (Steam, games) in the monitor's own pixels: by default they
-- are drawn small and stretched to the nearest pixel, all steps and ripples.
hl.config({ xwayland = { force_zero_scaling = true, use_nearest_neighbor = false } })

P.profile = P.profile or read_profile()
look(P.profile == "game")
if P.profile == "game" then P.spread() end

-- pad-shell: game and PC profiles for Hyprland.
--
-- Loaded by hyprland.lua with `require("pad-shell")`; pad-shell writes this
-- file on start and reloads it with dofile(), so it must be safe to run
-- again on a live session (old hooks are removed first).
--
-- Game profile: one app = one workspace, filling it (no gaps, borders,
-- rounding); dialogs float over their app where it puts them; workspace 1 belongs to
-- the launcher. PC profile: plain Hyprland tiling. Each monitor has its own
-- profile; the launcher's workspace is on one with the game profile.

padshell = padshell or {}
local P = padshell

-- Window classes of the launcher that owns workspace 1, and how to start
-- it (kept running: started with pad-shell, again after it closes).
-- Keep in step with LAUNCHERS in src/actions.rs.
P.launcher = { "io.github.sendement.Lenta", "lenta" }
-- The Flatpak where there is one, else the system's package.
-- (`flatpak info` says no when two branches of it are there.)
P.launcher_cmd = "if flatpak list --app --columns=application 2>/dev/null | grep -qx io.github.sendement.Lenta; then exec flatpak run io.github.sendement.Lenta; else exec lenta; fi"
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
-- The profile of the monitor in focus (also what a monitor not seen before
-- gets), and each monitor's: "game<tab>its description" a line.
local state_file = state_dir .. "/profile"
local all_file = state_dir .. "/profiles"

local function read_profile()
    local f = io.open(state_file, "r")
    if not f then return "game" end
    local p = f:read("l")
    f:close()
    return (p == "pc") and "pc" or "game"
end

local function read_profiles()
    local all = {}
    local f = io.open(all_file, "r")
    if not f then return all end
    for line in f:lines() do
        local p, k = line:match("^(%a+)\t(.+)$")
        if k then all[k] = (p == "pc") and "pc" or "game" end
    end
    f:close()
    return all
end

-- Only what changed: the shell hears of every write.
local written = {}
local function write(path, text)
    if written[path] == text then return end
    local f = io.open(path, "w")
    if not f then
        os.execute("mkdir -p '" .. state_dir .. "'")
        f = io.open(path, "w")
    end
    if f then
        f:write(text)
        f:close()
        written[path] = text
    end
end

-- A monitor by what it is, not by its port (as Mon::id in src/screen.rs).
local function key(m)
    local d = (m.description or ""):match("^%s*(.-)%s*$")
    return d ~= "" and d or m.name
end

local function is_game(m)
    return m ~= nil and (P.profiles[key(m)] or P.profile) == "game"
end

local function built_in(m)
    return m.name:match("^eDP") or m.name:match("^LVDS") or m.name:match("^DSI")
end

-- The monitor for the launcher: one with the game profile, the device's own
-- first.
local function game_monitor()
    local best
    for _, m in ipairs(hl.get_monitors()) do
        if is_game(m) and (not best or (built_in(m) and not built_in(best))) then best = m end
    end
    return best
end

function P.any_game() return game_monitor() ~= nil end

-- Monitors seen for the first time get the profile in use.
local function assign()
    for _, m in ipairs(hl.get_monitors()) do
        if not P.profiles[key(m)] then P.profiles[key(m)] = P.profile end
    end
end

local function save()
    if P.busy then return end
    local m = hl.get_active_monitor()
    if m then P.profile = P.profiles[key(m)] or P.profile end
    local lines = {}
    -- Hyprland's own stand-in while no monitor is there.
    P.profiles.FALLBACK = nil
    for k, p in pairs(P.profiles) do lines[#lines + 1] = p .. "\t" .. k .. "\n" end
    table.sort(lines)
    write(all_file, table.concat(lines))
    write(state_file, P.profile .. "\n")
end

-- Do `f` (with monitor `on` in focus: new workspaces are made there) and
-- leave the focus and the mouse where they were.
local function keep_focus(f, on)
    local was, at = hl.get_active_monitor(), hl.get_cursor_pos()
    P.busy = true
    if on and was and was.name ~= on then hl.dispatch(hl.dsp.focus({ monitor = on })) end
    local ok, err = pcall(f)
    local now = hl.get_active_monitor()
    if was and now and was.name ~= now.name then
        hl.dispatch(hl.dsp.focus({ monitor = was.name }))
        if at then hl.dispatch(hl.dsp.cursor.move({ x = at.x, y = at.y })) end
    end
    P.busy = false
    save()
    if not ok then error(err, 0) end
end

-- The focus and the mouse on this monitor again, once it has moved: the
-- mouse stays where it was, or at the edge of another.
function P.look_at(name)
    hl.timer(function()
        local m, at = hl.get_monitor(name), hl.get_cursor_pos()
        if not m or not at then return end
        local w, h = m.width / m.scale, m.height / m.scale
        if m.transform % 2 == 1 then w, h = h, w end
        if at.x < m.x or at.x >= m.x + w or at.y < m.y or at.y >= m.y + h then
            hl.dispatch(hl.dsp.cursor.move({ x = math.floor(m.x + w / 2), y = math.floor(m.y + h / 2) }))
        end
        hl.dispatch(hl.dsp.focus({ monitor = name }))
    end, { timeout = 300, type = "oneshot" })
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

-- The lowest workspace from 2 up with no windows, not on a screen.
local function free_workspace()
    local used = {}
    for _, o in ipairs(hl.get_workspaces()) do
        if o.visible and o.id then used[o.id] = true end
    end
    for _, w in ipairs(hl.get_windows()) do
        if w.workspace and w.workspace.id then used[w.workspace.id] = true end
    end
    local id = 2
    while used[id] do id = id + 1 end
    return id
end

local function sel(w) return "address:" .. w.address end

-- Put a window on its own workspace on the same monitor, and show it there.
local function own_workspace(w, focus)
    local id, mon = free_workspace(), w.workspace and w.workspace.monitor
    keep_focus(function()
        hl.dispatch(hl.dsp.window.move({ workspace = id, window = sel(w), follow = false }))
        if focus then hl.dispatch(hl.dsp.focus({ workspace = id })) end
    end, mon and mon.name)
end

-- Workspace 1 is the launcher's: to a monitor with the game profile, if
-- there is one. What else is on it stays where it was, on another.
local function home()
    local to, one = game_monitor(), hl.get_workspace(1)
    if not to or not one or is_game(one.monitor) then return end
    keep_focus(function()
        local shown, id = one.visible, nil
        for _, o in ipairs(hl.get_workspace_windows(1)) do
            if not is_launcher(o) then
                id = id or free_workspace()
                hl.dispatch(hl.dsp.window.move({ workspace = id, window = sel(o), follow = false }))
            end
        end
        if id and shown then hl.dispatch(hl.dsp.focus({ workspace = id })) end
        hl.dispatch(hl.dsp.workspace.move({ workspace = 1, monitor = to.name }))
    end, one.monitor and one.monitor.name)
end

-- A window to a workspace not there yet, on this monitor (the task view).
function P.new_desk(address, id, monitor)
    keep_focus(function()
        hl.dispatch(hl.dsp.window.move({ workspace = id, window = "address:" .. address, follow = false }))
    end, monitor)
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

-- The app at the desk left empty went: to the nearest one before it, else
-- after. `gone`: the address of what is leaving it.
local function next_app(id, mon, gone)
    local active = hl.get_active_workspace(mon.name)
    if not active or active.id ~= id then return end
    for _, o in ipairs(hl.get_workspace_windows(id)) do
        if o.address ~= gone then return end
    end
    local best
    for _, o in ipairs(hl.get_windows()) do
        local oid = o.workspace and o.workspace.id
        local here = o.workspace and o.workspace.monitor and o.workspace.monitor.name == mon.name
        if o.address ~= gone and here and oid and oid > 0 and oid ~= id then
            if not best
                or (oid < id and (best > id or oid > best))
                or (oid > id and best > id and oid < best) then
                best = oid
            end
        end
    end
    if best then keep_focus(function() hl.dispatch(hl.dsp.focus({ workspace = best })) end) end
end

-- The hidden desk: Hyprland's special workspace, over the one in use.
local HIDDEN = "hidden"

-- (It has a name, and no number.)
local function is_special(ws) return ws.special or (ws.name or ""):match("^special") ~= nil end

local function special_name(ws) return ((ws.name or ""):gsub("^special:", "")) end

local function find_window(address)
    for _, o in ipairs(hl.get_windows()) do
        if o.address == address then return o end
    end
end

-- Show it (true), put it away (false), or the other way round (nil).
function P.hidden(on)
    local m = hl.get_active_monitor()
    local now = m and m.active_special_workspace
    if now then
        if not on then hl.dispatch(hl.dsp.workspace.toggle_special(special_name(now))) end
        return
    end
    if on == false then return end
    -- Windows on a special workspace of another name count too.
    local name
    for _, o in ipairs(hl.get_windows()) do
        local ws = o.workspace
        if ws and is_special(ws) then
            local n = special_name(ws)
            if n == HIDDEN or not name then name = n end
        end
    end
    hl.dispatch(hl.dsp.workspace.toggle_special(name or HIDDEN))
end

-- A window to the hidden desk, the one in focus if not told; from there,
-- back to the desk in use (the game profile: one of its own).
function P.hide(address, only_away)
    local w = address and find_window(address) or not address and hl.get_active_window()
    if not w or not w.workspace or is_launcher(w) then return end
    local id, mon = w.workspace.id, w.workspace.monitor
    if not is_special(w.workspace) then
        hl.dispatch(hl.dsp.window.move({ workspace = "special:" .. HIDDEN, window = sel(w), follow = false }))
        if mon and is_game(mon) then next_app(id, mon, w.address) end
        return
    end
    if only_away then return end
    local m = hl.get_active_monitor()
    local to = m and m.active_workspace and m.active_workspace.id
    if not to then return end
    if is_game(m) and not w.floating and (to == 1 or #tiled(to, w.address) > 0) then to = free_workspace() end
    hl.dispatch(hl.dsp.window.move({ workspace = to, window = sel(w), follow = false }))
    P.hidden(false)
    hl.dispatch(hl.dsp.focus({ workspace = to }))
    hl.dispatch(hl.dsp.focus({ window = sel(w) }))
end

-- One of its windows was chosen in the switcher.
function P.show_hidden(address)
    P.hidden(true)
    if address then hl.dispatch(hl.dsp.focus({ window = "address:" .. address })) end
end

-- Going to another desk puts it away.
hl.config({ binds = { hide_special_on_workspace_change = true } })

-- A game set to "windowed" at the screen's own size asks for some place and
-- is taken for a dialog: half of it hangs off the screen, the launcher shows
-- beside it. On its own desk, over all of it; once, so that whoever wants
-- it out of there can have it.
P.filled = {}
local function fill(w)
    local m = w.monitor
    if not m or not is_game(m) or not w.floating or not w.mapped or (w.fullscreen or 0) ~= 0 then return end
    if P.filled[w.address] or is_launcher(w) or not w.workspace or is_special(w.workspace) then return end
    local mw, mh = m.width / m.scale, m.height / m.scale
    if (m.transform or 0) % 2 == 1 then mw, mh = mh, mw end
    if math.abs(w.size.x - mw) > 1.5 or math.abs(w.size.y - mh) > 1.5 then return end
    P.filled[w.address] = true
    if w.workspace.id == 1 or #tiled(w.workspace, w.address) > 0 then own_workspace(w, true) end
    hl.dispatch(hl.dsp.window.fullscreen({ mode = "fullscreen", action = "set", window = sel(w) }))
end

-- At once and later: some open small and grow.
local function fill_soon(w)
    if not w or not w.floating then return end
    local address = w.address
    fill(w)
    for _, ms in ipairs({ 400, 2000, 6000 }) do
        hl.timer(function()
            local o = find_window(address)
            if o then fill(o) end
        end, { timeout = ms, type = "oneshot" })
    end
end

-- Steam started for a game is told to be silent, and opens its window all
-- the same: that one goes to its desk without being shown. Opened by hand
-- later, it is like any other.
local function silent_steam(w)
    if w.class ~= "steam" or w.title ~= "Steam" or not w.pid then return false end
    local up = io.open("/proc/uptime")
    if not up then return false end
    local now = up:read("n")
    up:close()
    local pid = w.pid
    for _ = 1, 6 do
        local f, c = io.open("/proc/" .. pid .. "/stat"), io.open("/proc/" .. pid .. "/cmdline")
        local stat, cmd = f and f:read("a"), c and c:read("a")
        if f then f:close() end
        if c then c:close() end
        if not stat or not cmd then return false end
        local rest = {}
        for v in (stat:match("^.*%)%s+(.*)$") or ""):gmatch("%S+") do rest[#rest + 1] = v end
        -- Field 22 is when it started, in hundredths of a second.
        if ("\0" .. cmd):find("\0-silent\0", 1, true) then
            return now - (tonumber(rest[20]) or 0) / 100 < 120
        end
        pid = tonumber(rest[2]) or 0
        if pid <= 1 then return false end
    end
    return false
end

-- What opens beside the launcher takes it out of full screen; that is moved
-- to a desk of its own, and the launcher is as it was.
local function launcher_shrunk(w)
    if w and is_launcher(w) then P.shrunk = (w.fullscreen or 0) == 0 and os.time() or nil end
end

local function full_again(focus)
    local shrunk = P.shrunk and os.time() - P.shrunk <= 1
    P.shrunk = nil
    for _, o in ipairs(hl.get_workspace_windows(1)) do
        if is_launcher(o) then
            if shrunk and (o.fullscreen or 0) == 0 then
                hl.dispatch(hl.dsp.window.fullscreen({ mode = "fullscreen", action = "set", window = sel(o) }))
            end
            -- Else the pad is nobody's.
            if focus then hl.dispatch(hl.dsp.focus({ window = sel(o) })) end
            return
        end
    end
end

local function on_open(w)
    if not w or not P.any_game() then return end
    if is_launcher(w) then
        if not (w.workspace and w.workspace.id == 1) then
            hl.dispatch(hl.dsp.window.move({ workspace = 1, window = sel(w) }))
        end
        home()
        return
    end
    if not is_game(w.monitor) then return end
    if w.floating then
        -- A dialog, menu or popup: over its app, where the app put it
        -- (centring moved menus away from what opened them).
        return
    end
    local ws = w.workspace and w.workspace.id
    if ws == 1 or #tiled(w.workspace, w.address) > 0 then
        local quiet = silent_steam(w)
        own_workspace(w, not quiet)
        if ws == 1 then full_again(quiet) end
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

-- Closed by hand in the PC profile: it stays so till it is asked for.
function P.let_launcher_go() P.launcher_let_go = true end

-- When it was started last: at login it is asked for several times before its
-- window is there. In a file: a reload of the config forgets the rest.
local started = (os.getenv("XDG_RUNTIME_DIR") or "/tmp") .. "/pad-shell-launcher-" .. (os.getenv("HYPRLAND_INSTANCE_SIGNATURE") or "")
local function starting()
    local f = io.open(started, "r")
    if not f then return false end
    local at = tonumber(f:read("*l") or "")
    f:close()
    return at ~= nil and math.abs(os.time() - at) < 10
end

-- Start the launcher on workspace 1 unless it is up.
function P.ensure_launcher(show)
    P.launcher_let_go = false
    if not P.launcher_cmd or P.launcher_cmd == "" or launcher_running() or starting() then return end
    local f = io.open(started, "w")
    if f then
        f:write(os.time(), "\n")
        f:close()
    end
    if not P.any_game() and P.first_desk_free then P.first_desk_free() end
    hl.exec_cmd(P.launcher_cmd, { workspace = show and "1" or "1 silent" })
end

-- The app on screen closed: go to the nearest app before it, else after.
local function on_close(w)
    if not w then return end
    if is_launcher(w) then
        if launcher_running(w.address) then return end
        os.remove(started)
        -- Closed for the PC profile: it stays so.
        if not P.any_game() and (P.pc_close_launcher or P.launcher_let_go) then return end
        -- Closed or crashed: back in a moment (not at once: a crash loop
        -- should not hammer the machine), shown again if it was on screen.
        local active = hl.get_active_workspace()
        local shown = active and w.workspace and active.id == w.workspace.id
        if P.relaunch then P.relaunch:set_enabled(false) end
        P.relaunch = hl.timer(function() P.ensure_launcher(shown) end, { timeout = 2000, type = "oneshot" })
        return
    end
    local mon = w.workspace and w.workspace.monitor
    if not mon or not is_game(mon) then return end
    next_app(w.workspace.id, mon, w.address)
end

-- The PC look for all (the shell's theme may set the frame, the corners and
-- the shadow, src/theme.rs); the monitors with the game profile without it.
function P.look()
    local l = P.pc_look
    -- See-through and darker windows out of focus are Hyprland's for all
    -- the windows: only while some monitor is in the PC profile.
    local any_pc = false
    for _, m in ipairs(hl.get_monitors()) do
        if not is_game(m) then any_pc = true end
    end
    local dim = any_pc and (l.dim or 0) or 0
    hl.config({
        general = { gaps_in = l.gaps_in, gaps_out = l.gaps_out, border_size = l.border_size },
        decoration = {
            rounding = l.rounding, shadow = l.shadow or { enabled = true },
            inactive_opacity = any_pc and (l.inactive_opacity or 1) or 1,
            dim_inactive = dim > 0, dim_strength = dim > 0 and dim or 0.5,
        },
    })
    P.rules = P.rules or {}
    for _, m in ipairs(hl.get_monitors()) do
        local game, rule = is_game(m), P.rules[m.name]
        if rule then
            rule:set_enabled(game)
        elseif game then
            P.rules[m.name] = hl.workspace_rule({
                workspace = "m[" .. m.name .. "]",
                gaps_in = 0, gaps_out = 0, border_size = 0, no_rounding = true, no_shadow = true,
            })
        end
    end
end

-- Game profile on a desktop that was tiled: every extra tiled window gets
-- its own workspace, launcher windows go to 1.
function P.spread()
    for _, w in ipairs(hl.get_windows()) do
        local ws = w.workspace
        if ws and ws.id and ws.id > 0 and not w.floating and is_game(ws.monitor) then
            if is_launcher(w) then
                if ws.id ~= 1 then hl.dispatch(hl.dsp.window.move({ workspace = 1, window = sel(w), follow = false })) end
            else
                local others = tiled(ws, w.address)
                if ws.id == 1 or (#others > 0 and others[1].address < w.address) then
                    own_workspace(w, false)
                end
            end
        end
    end
end

-- The profile of a monitor (by name; the one in focus if not told).
function P.set_profile(p, which)
    local m = which and hl.get_monitor(which) or hl.get_active_monitor()
    if not m then return P.profile end
    p = (p == "pc") and "pc" or "game"
    P.profiles[key(m)] = p
    P.look()
    home()
    if p == "game" then
        -- The launcher back on workspace 1: moved there, or started.
        P.spread()
        if P.relaunch then P.relaunch:set_enabled(false) end
        P.ensure_launcher(false)
    elseif not P.any_game() and P.pc_close_launcher then
        close_launcher()
    end
    save()
    P.tidy_soon()
    return p
end

function P.toggle_profile()
    return P.set_profile(is_game(hl.get_active_monitor()) and "pc" or "game")
end

-- The device's own touchscreen touches its own screen, wherever the focus is.
local function bind_touch()
    local own, n = nil, 0
    for _, m in ipairs(hl.get_monitors()) do
        if built_in(m) then own = m.name end
    end
    local name
    for _, d in ipairs(hl.get_devices()) do
        if d.type == "touch" and d.name ~= "pad-shell-finger" then
            name, n = d.name, n + 1
        end
    end
    if own and n == 1 then hl.device({ name = name, output = own }) end
end

-- The device's own screen off while another is plugged in (the setting is
-- told by src/screen.rs). Decided here, in the compositor: with the shell
-- gone and the cable out it must come back all the same.
local function real_external(m)
    return not built_in(m) and not m.is_mirror and m.name ~= "FALLBACK" and not m.name:match("^HEADLESS")
end
local function check_own()
    local own, other
    for _, m in ipairs(hl.get_monitors()) do
        if built_in(m) then own = m elseif real_external(m) then other = m end
    end
    if own then
        if P.own_wanted_off and other then
            P.own = {
                output = own.name, disabled = false, mode = "preferred", scale = own.scale, transform = own.transform,
                position = (own.x == 0 and own.y == 0) and "0x0" or "auto",
            }
            hl.monitor({ output = own.name, disabled = true })
        end
    elseif P.own and not (P.own_wanted_off and other) then
        hl.monitor(P.own)
        P.own = nil
    end
end
-- On again at once; off only when the other is there to stay (a monitor
-- waking up comes and goes). Never from within Hyprland's own event.
local function check_own_in(ms)
    if P.own_timer then P.own_timer:set_enabled(false) end
    P.own_timer = hl.timer(check_own, { timeout = ms, type = "oneshot" })
end
function P.own_screen(off)
    P.own_wanted_off = off
    check_own_in(off and 1500 or 50)
end

-- Monitors came or went.
local function settle()
    assign()
    P.look()
    home()
    if P.any_game() then P.ensure_launcher(false) end
    save()
    bind_touch()
end
-- Once they are all there and have their workspaces.
local function settle_soon()
    if P.settling then P.settling:set_enabled(false) end
    P.settling = hl.timer(settle, { timeout = 700, type = "oneshot" })
end

-- Each window its own keyboard layout, as on Windows (the shell's setting
-- layout_per_window, src/theme.rs). Hyprland tells of no layout change, so a
-- window's is read as it loses the focus. Read off the keyboards the way the
-- shell's dock does (src/bar.rs): not the virtual ones (the shell's keyboard
-- types by a keymap of its own); the "main" one may be headphones' buttons.
-- Set on all of them with those layouts alike, so whichever types agrees.
P.win_layout = P.win_layout or {}
local function keyboards()
    local all, layout = {}, nil
    for _, d in ipairs(hl.get_devices()) do
        if d.type == "keyboard" and d.name and not d.name:find("^hl%-virtual") and d.layout then
            all[#all + 1] = d
        end
    end
    local now = 0
    for _, d in ipairs(all) do
        if (d.active_layout_index or 0) > 0 then now, layout = d.active_layout_index, d.layout break end
    end
    layout = layout or (all[1] and all[1].layout)
    return all, now, layout
end

local function layout_to(idx)
    local all, now, layout = keyboards()
    if idx == now or not layout then return end
    local _, commas = layout:gsub(",", "")
    if idx > commas then return end
    local cmds = {}
    for _, d in ipairs(all) do
        if d.layout == layout then cmds[#cmds + 1] = "switchxkblayout " .. d.name .. " " .. idx end
    end
    if #cmds > 0 then hl.exec_cmd("hyprctl --batch '" .. table.concat(cmds, "; ") .. "' >/dev/null") end
end

local function layout_follows(win)
    if P.layout_per_window == false then P.layout_prev = nil return end
    local _, now = keyboards()
    if P.layout_prev then P.win_layout[P.layout_prev] = now end
    local ok, addr = pcall(function() return win.address end)
    if not (ok and addr) then
        -- Onto a layer or an empty workspace: nothing to change.
        P.layout_prev = nil
        return
    end
    P.layout_prev = addr
    layout_to(P.win_layout[addr] or 0)
end

-- A window closed: its layout goes. A new one may come with the address of
-- one long gone whose close was not told in time: forgotten as it opens.
local function layout_gone(win)
    local ok, addr = pcall(function() return win.address end)
    if ok and addr then
        P.win_layout[addr] = nil
        if P.layout_prev == addr then P.layout_prev = nil end
    end
end

-- PC profile: one empty workspace at the end stays (one the user went to by
-- themselves, or whose last window they closed): Hyprland would drop it as
-- it is left, and stepping through the workspaces would lose it. Kept by a
-- persistent rule, one per monitor; another one taking its place, or
-- windows coming onto it, let it go. A setting (P.keep_last).
if P.keep_last == nil then P.keep_last = true end
-- Empty workspaces between others go, those after them move up (a setting).
if P.tidy_desks == nil then P.tidy_desks = true end
P.kept = P.kept or {}
P.ws_on = P.ws_on or {}
local function let_go(name)
    local k = P.kept[name]
    if k then pcall(function() k.rule:set_enabled(false) end) end
    P.kept[name] = nil
end

local function keep(name, id)
    P.kept[name] = { id = id, rule = hl.workspace_rule({ workspace = tostring(id), monitor = name, persistent = true }) }
end

-- Another number for a workspace, its windows and their places as they are.
local function renumber(id, to)
    local name
    for n, k in pairs(P.kept) do
        if k.id == id then name = n end
    end
    -- The rule is by the number: it would make the old one again.
    if name then let_go(name) end
    if hl.get_workspace(id) then hl.dispatch(hl.dsp.workspace.change_id({ workspace = id, id = to })) end
    if name then keep(name, to) end
    for n, on in pairs(P.ws_on) do
        if on == id then P.ws_on[n] = to end
    end
end

-- The numbers without gaps. A monitor with the game profile keeps its own
-- (and 1 is the launcher's then), so do the config's persistent ones; an
-- empty one on screen stays till it is left.
local function tidy()
    if not P.tidy_desks or P.desks_held then return end
    local fixed, move = {}, {}
    if P.any_game() then fixed[1] = true end
    for _, ws in ipairs(hl.get_workspaces()) do
        local id, mon = ws.id, ws.monitor
        if id and id > 0 and mon and not is_special(ws) then
            local k = P.kept[mon.name]
            local kept = k ~= nil and k.id == id
            if is_game(mon) or (ws.is_persistent and not kept) then
                fixed[id] = true
            elseif kept or ws.visible or ws.windows > 0 then
                move[#move + 1] = id
            end
        end
    end
    table.sort(move)
    local to = 0
    for _, id in ipairs(move) do
        to = to + 1
        while fixed[to] do to = to + 1 end
        if to < id then renumber(id, to) else to = id end
    end
end

-- The last workspace of a monitor went while another was on screen (its
-- windows closed or were carried away): kept as well, made anew. Known by
-- what was last before: Hyprland tells only that some workspace is gone.
P.last_ws = {}
local function last_ones()
    local last = {}
    for _, ws in ipairs(hl.get_workspaces()) do
        local mon = ws.monitor
        if mon and ws.id and ws.id > 0 and not is_game(mon) then last[mon.name] = math.max(last[mon.name] or 0, ws.id) end
    end
    return last
end

local function keep_lost()
    if not P.keep_last then return end
    for name, id in pairs(last_ones()) do
        local was = P.last_ws[name]
        if was and was > id and not P.kept[name] and not hl.get_workspace(was) then keep(name, was) end
    end
end

-- A little later: windows come and go in a row, and never from within
-- Hyprland's own event.
local function tidy_soon()
    if P.tidying then P.tidying:set_enabled(false) end
    P.tidying = hl.timer(function()
        local ok, err = pcall(function()
            if not P.desks_held then
                keep_lost()
                tidy()
                P.last_ws = last_ones()
            end
        end)
        if not ok then print("pad-shell: tidy: " .. tostring(err)) end
    end, { timeout = 120, type = "oneshot" })
end
P.tidy_soon = tidy_soon

-- The task view is up: it knows the workspaces by their numbers.
function P.hold_desks(on)
    P.desks_held = on or nil
    if not on then tidy_soon() end
end

-- The settings (src/theme.rs).
function P.desks(tidied, last)
    P.tidy_desks, P.keep_last = tidied, last
    if not last then
        for name in pairs(P.kept) do let_go(name) end
    end
    tidy_soon()
end

-- The launcher asked for in the PC profile: workspace 1 is its own, those
-- there before it move on by one.
function P.first_desk_free()
    if not P.tidy_desks or #hl.get_workspace_windows(1) == 0 then return end
    local last = 1
    while hl.get_workspace(last + 1) do last = last + 1 end
    for id = last, 1, -1 do renumber(id, id + 1) end
end

local function keep_left(ws)
    local ok, id, mon = pcall(function() return ws.id, ws.monitor end)
    if not (ok and id and mon and mon.name) then return end
    local name = mon.name
    local was = P.ws_on[name]
    P.ws_on[name] = id
    if id <= 0 then return end
    -- The windows on each workspace of this monitor, and the last one.
    local count, last = {}, 0
    for _, w in ipairs(hl.get_windows()) do
        local wid = w.workspace and w.workspace.id
        if wid and wid > 0 and w.workspace.monitor and w.workspace.monitor.name == name then
            count[wid] = (count[wid] or 0) + 1
            if wid > last then last = wid end
        end
    end
    local k = P.kept[name]
    if k and ((count[k.id] or 0) > 0 or k.id < last) then let_go(name) end
    if not P.keep_last or not was or was == id or was <= 0 or is_game(mon) then return end
    if (count[was] or 0) > 0 or was < last or was <= 1 then return end
    if P.kept[name] and P.kept[name].id == was then return end
    let_go(name)
    keep(name, was)
end

-- (Re)install hooks: a reload must not leave the old ones behind.
for _, s in ipairs(P.subs or {}) do s:remove() end
P.subs = {
    hl.on("window.open", on_open),
    hl.on("window.open", fit_soon),
    hl.on("window.open", fill_soon),
    hl.on("window.fullscreen", launcher_shrunk),
    hl.on("window.active", fit_soon),
    hl.on("workspace.active", keep_left),
    hl.on("workspace.active", tidy_soon),
    hl.on("workspace.removed", tidy_soon),
    hl.on("window.close", tidy_soon),
    hl.on("window.move_to_workspace", tidy_soon),
    hl.on("window.open", function(win)
        local ok, addr = pcall(function() return win.address end)
        if ok and addr and P.layout_prev ~= addr then P.win_layout[addr] = nil end
    end),
    hl.on("window.active", layout_follows),
    hl.on("window.close", layout_gone),
    hl.on("window.close", function(w)
        if w and w.address then P.filled[w.address] = nil end
    end),
    hl.on("window.close", on_close),
    hl.on("monitor.focused", save),
    hl.on("monitor.added", settle_soon),
    hl.on("monitor.removed", settle_soon),
    hl.on("monitor.added", function() check_own_in(2000) end),
    hl.on("monitor.removed", function() check_own_in(50) end),
}

-- The finger circles, magnifiers and the radial menu come and go and move:
-- no fading in (a magnifier would show through itself while it fades).
if P.finger_rule then P.finger_rule:set_enabled(false) end
P.finger_rule = hl.layer_rule({
    name = "pad-shell-fingers",
    match = { namespace = "pad-shell-((finger|lens|radial)[0-9]+|switcher|panel|bar|dash|note|list|start|hint)" },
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
P.profiles = P.profiles or read_profiles()
assign()
P.look()
home()
P.spread()
save()
P.desks_held = nil
tidy_soon()
bind_touch()
-- The keyboard's chords, as the shell wrote them last (src/hotkeys.rs).
pcall(dofile, (state_file:gsub("profile$", "keys.lua")))

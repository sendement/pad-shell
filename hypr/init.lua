-- pad-shell for Hyprland: loaded by hyprland.lua with `require("pad-shell")`.
--
--   shell/   the shell's own, written by it: changes there are lost
--   user/    yours: read last, so what they say goes; never written to
--
-- The shell runs this file again on a live session (it starts anew), and one
-- part again when its settings change: all of shell/ must stand that.

padshell = padshell or {}
local P = padshell
local _, me = ...
P.dir = (me and me:match("^(.*)/init%.lua$")) or P.dir
    or (os.getenv("XDG_CONFIG_HOME") or (os.getenv("HOME") .. "/.config")) .. "/hypr/pad-shell"
local state = (os.getenv("XDG_STATE_HOME") or (os.getenv("HOME") .. "/.local/state")) .. "/pad-shell"

-- What went wrong in which file, for the shell to tell of. (Those of user/
-- are read once: theirs stay till they are read again.)
local before = P.errors or {}
P.errors = {}
for _, e in ipairs(before) do
    if e[1]:match("^user/") then P.errors[#P.errors + 1] = e end
end

local function there(path)
    local f = io.open(path, "r")
    if not f then return nil end
    local text = f:read("a")
    f:close()
    return text
end

local function run(name, env)
    local path = P.dir .. "/" .. name .. ".lua"
    if not there(path) then return end
    local f, e = loadfile(path, "t", env or _G)
    local ok = f ~= nil
    if f then ok, e = pcall(f) end
    if not ok then P.errors[#P.errors + 1] = { name .. ".lua", tostring(e) } end
end

---------------------------------------------------------------- yours over ours

-- What the files of user/ set is kept here, and said again after each change
-- of the shell's: theirs is the last word on a live session too.
P.said = P.said or {}
-- The chords of user/ (and those it takes away): the shell keeps off them.
P.chords = P.chords or {}
-- Options set there: "general.gaps_out" -> "look.lua", for the settings.
P.set = P.set or {}

-- "super+shift + b" and "SHIFT + SUPER + B" are one.
local function plain(chord)
    local mods, key = {}, nil
    for part in tostring(chord):gmatch("[^+]+") do
        local p = part:match("^%s*(.-)%s*$"):upper()
        if p == "CONTROL" then p = "CTRL" end
        if p == "SUPER" or p == "SHIFT" or p == "CTRL" or p == "ALT" then mods[#mods + 1] = p else key = p end
    end
    table.sort(mods)
    mods[#mods + 1] = key
    return table.concat(mods, "+")
end

function P.theirs(chord) return P.chords[plain(chord)] ~= nil end

local function options(t, before, file)
    for k, v in pairs(t) do
        local name = before .. tostring(k)
        P.set[name] = file
        if type(v) == "table" then options(v, name .. ".", file) end
    end
end

-- `hl` as the files of user/ see it: the same, with an ear on it.
local function eared(file)
    local ours = {}
    for _, what in ipairs({ "config", "monitor", "device", "animation", "curve", "env" }) do
        ours[what] = function(...)
            local r = table.pack(hl[what](...))
            P.said[#P.said + 1] = { what, table.pack(...) }
            if what == "config" and type((...)) == "table" then options((...), "", file) end
            if what == "monitor" and type((...)) == "table" then P.set["monitor." .. tostring((...).output)] = file end
            return table.unpack(r, 1, r.n)
        end
    end
    ours.bind = function(chord, action, o)
        -- Two on one chord would both be done.
        if not P.chords[plain(chord)] then pcall(hl.unbind, chord) end
        P.chords[plain(chord)] = file
        local opts = {}
        for k, v in pairs(o or {}) do opts[k] = v end
        opts.description = "user: " .. (opts.description or "")
        return hl.bind(chord, action, opts)
    end
    ours.unbind = function(chord)
        P.chords[plain(chord)] = file
        return hl.unbind(chord)
    end
    ours.gesture = function(spec)
        if P.their_swipe and type(spec) == "table" then P.their_swipe(spec) end
        return hl.gesture(spec)
    end
    return setmetatable({ hl = setmetatable(ours, { __index = hl }) }, { __index = _G, __newindex = _G })
end

-- Say again what user/ set, of these kinds.
function P.again(...)
    for _, kind in ipairs({ ... }) do
        for _, s in ipairs(P.said) do
            if s[1] == kind then pcall(hl[kind], table.unpack(s[2], 1, s[2].n)) end
        end
    end
end

---------------------------------------------------------------- the parts

local AFTER = {
    env = { "env" },
    screens = { "monitor" },
    input = { "config", "device" },
    look = { "config", "curve", "animation" },
}

-- One part of the shell's anew (its settings changed).
function P.load(part)
    run("shell/" .. part)
    P.again(table.unpack(AFTER[part] or {}))
end

local USER = { "env", "screens", "input", "look", "keys", "rules" }

local function user_text()
    local all = {}
    for _, n in ipairs(USER) do all[#all + 1] = there(P.dir .. "/user/" .. n .. ".lua") or "" end
    return table.concat(all, "\0")
end

-- They were changed since they were read: only Hyprland reading its config
-- again takes back what is no longer there.
function P.user_changed() return P.user_read ~= nil and P.user_read ~= user_text() end

-- For the shell: what is wrong, and which options are the user's.
local function tell()
    local out = {}
    for _, e in ipairs(P.errors) do out[#out + 1] = "error\t" .. e[1] .. "\t" .. e[2]:gsub("[\n\t]+", " ") end
    for k, file in pairs(P.set) do out[#out + 1] = "set\t" .. file .. "\t" .. k end
    table.sort(out)
    local text = table.concat(out, "\n")
    local path = state .. "/user-layer"
    if there(path) == text then return end
    local f = io.open(path, "w")
    if not f then
        os.execute("mkdir -p '" .. state .. "'")
        f = io.open(path, "w")
    end
    if f then
        f:write(text)
        f:close()
    end
end

for _, part in ipairs({ "base", "env", "screens", "input", "rules", "profiles", "pack", "canvas", "look", "keys", "swipes", "hold", "gestures" }) do run("shell/" .. part) end
if P.user_read == nil then
    P.user_read = user_text()
    for _, n in ipairs(USER) do run("user/" .. n, eared(n .. ".lua")) end
else
    P.again("env", "monitor", "config", "device", "curve", "animation")
end
tell()
return P

-- What there is before any setting. Only where the whole desktop is
-- pad-shell's (hyprland.lua says `padshell = { desktop = true }`): a config of
-- the user's own that merely loads pad-shell keeps all of its own.
local P = padshell
if not P.desktop or P.based then return end
P.based = true

hl.monitor({ output = "", mode = "preferred", position = "auto", scale = 1 })

hl.env("XCURSOR_SIZE", "24")
hl.env("HYPRCURSOR_SIZE", "24")

-- The shell: a systemd user unit, started anew should it fall.
hl.on("hyprland.start", function()
    hl.exec_cmd("systemctl --user import-environment WAYLAND_DISPLAY HYPRLAND_INSTANCE_SIGNATURE XDG_CURRENT_DESKTOP && systemctl --user restart pad-shell")
end)

hl.config({
    general = { gaps_in = 4, gaps_out = 8, border_size = 2, layout = "dwindle" },
    decoration = { rounding = 8 },
    misc = { disable_hyprland_logo = true, disable_splash_rendering = true },
    -- Num Lock on every keyboard at once: Hyprland keeps it for each one apart,
    -- and a window is told that of the keyboard used (or plugged) last. The
    -- settings' own choice is read after this (shell/input.lua).
    input = { kb_layout = P.layout or "us", kb_options = "grp:alt_shift_toggle", follow_mouse = 1, numlock_by_default = true },
    ecosystem = { no_update_news = true, no_donation_nag = true },
})

-- Windows by the mouse, with Super held.
hl.bind("SUPER + mouse:272", hl.dsp.window.drag(), { mouse = true, description = "pad-shell: drag" })
hl.bind("XF86AudioMute", hl.dsp.exec_cmd("wpctl set-mute @DEFAULT_AUDIO_SINK@ toggle"), { locked = true, description = "pad-shell: mute" })
hl.bind("SUPER + mouse:273", hl.dsp.window.resize(), { mouse = true, description = "pad-shell: size" })

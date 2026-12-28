-- How the shell's own surfaces and X11 programs are treated.
local P = padshell

-- The finger circles, magnifiers and the radial menu come and go and move:
-- no fading in (a magnifier would show through itself while it fades).
if P.finger_rule then P.finger_rule:set_enabled(false) end
P.finger_rule = hl.layer_rule({
    name = "pad-shell-fingers",
    match = { namespace = "pad-shell-((finger|lens|radial)[0-9]+|switcher|panel|bar|dash|note|list|start|hint|help)" },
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

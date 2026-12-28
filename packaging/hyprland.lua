-- Hyprland with pad-shell as the whole desktop. Your own settings go to
-- pad-shell/user/*.lua: they are read last, so they win over the shell's.
padshell = { desktop = true, layout = "@LAYOUT@" }
require("pad-shell")

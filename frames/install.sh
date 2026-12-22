#!/bin/sh
# Builds the layer and tells the Vulkan loader of it, for this user.
# The one next to the game is found first (the loader looks in ~/.config
# before ~/.local/share, where frame generators are; for those it is told of
# otherwise, games are started through `run`, see build.sh); the one next to the
# driver is asked for by name, VK_INSTANCE_LAYERS: such come last.
set -e
cd "$(dirname "$0")"
data=${XDG_DATA_HOME:-$HOME/.local/share}
conf=${XDG_CONFIG_HOME:-$HOME/.config}
to=${1:-$data/pad-shell/frames}
./build.sh "$to"
mkdir -p "$conf/vulkan/implicit_layer.d" "$data/vulkan/explicit_layer.d"
for arch in "" .x86; do
	[ -e "$to/PAD_SHELL_frames$arch.json" ] || continue
	cp "$to/PAD_SHELL_frames$arch.json" "$conf/vulkan/implicit_layer.d/pad_shell_frames$arch.json"
	cp "$to/PAD_SHELL_screen$arch.json" "$data/vulkan/explicit_layer.d/pad_shell_screen$arch.json"
done
# Where it was before there were two.
rm -f "$data/vulkan/implicit_layer.d/pad_shell_frames.json" "$to/pad_shell_frames.json"

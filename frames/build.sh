#!/bin/sh
# The layer and its note for the Vulkan loader: build.sh <folder>
set -e
cd "$(dirname "$0")"
to=${1:?folder}
mkdir -p "$to"
cc -std=c11 -O2 -Wall -Wextra -Werror -shared -fPIC -fvisibility=hidden -Wl,-z,defs \
	-o "$to/libpad_shell_frames.so.new" frames.c -lpthread
# A game may be running with the old one.
mv "$to/libpad_shell_frames.so.new" "$to/libpad_shell_frames.so"
cat > "$to/pad_shell_frames.json" <<J
{
  "file_format_version": "1.2.0",
  "layer": {
    "name": "VK_LAYER_PAD_SHELL_frames",
    "type": "GLOBAL",
    "library_path": "$(realpath "$to")/libpad_shell_frames.so",
    "api_version": "1.4.0",
    "implementation_version": "1",
    "description": "Frame times for pad-shell's HUD",
    "functions": {
      "vkNegotiateLoaderLayerInterfaceVersion": "vkNegotiateLoaderLayerInterfaceVersion"
    },
    "enable_environment": { "PAD_SHELL_FRAMES": "1" },
    "disable_environment": { "DISABLE_PAD_SHELL_FRAMES": "1" }
  }
}
J

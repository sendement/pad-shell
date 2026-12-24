#!/bin/sh
# The layer, twice (see frames.c), and its notes for the Vulkan loader:
# build.sh <folder>. Where the notes go is in install.sh.
set -e
cd "$(dirname "$0")"
to=${1:?folder}
mkdir -p "$to"
to=$(realpath "$to")

# file, layer's name, flags for cc, more of the note; for 64-bit games and for
# 32-bit ones: the same name, the loader takes the note of its own kind.
layer() {
	one "$1" "$2" "$3" "$4" 64 ""
	if [ "$small" ]; then one "$1" "$2" "$3 -m32" "$4" 32 .x86; fi
}
one() {
	${CC:-cc} -std=c11 -O2 -Wall -Wextra -Werror -Wno-psabi -shared -fPIC -fvisibility=hidden -Wl,-z,defs \
		$3 -o "$to/$1$6.so.new" frames.c -lpthread
	# A game may be running with the old one.
	mv "$to/$1$6.so.new" "$to/$1$6.so"
	cat > "$to/$2$6.json" <<J
{
  "file_format_version": "1.2.1",
  "layer": {
    "name": "VK_LAYER_$2",
    "type": "GLOBAL",
    "library_path": "$to/$1$6.so",
    "library_arch": "$5",
    "api_version": "1.4.0",
    "implementation_version": "3",
    "description": "Frame times and the frame limit of pad-shell",
    "functions": {
      "vkNegotiateLoaderLayerInterfaceVersion": "vkNegotiateLoaderLayerInterfaceVersion"
    }$4
  }
}
J
}
# Needs the 32-bit C library (lib32-glibc, lib32-gcc-libs).
small=
if echo 'int main(void) { return 0; }' | ${CC:-cc} -m32 -x c -o /dev/null - 2>/dev/null; then
	small=1
else
	echo "no 32-bit C library: 32-bit games go without" >&2
fi
layer libpad_shell_frames PAD_SHELL_frames "" ',
    "enable_environment": { "PAD_SHELL_FRAMES": "1" },
    "disable_environment": { "DISABLE_PAD_SHELL_FRAMES": "1" }'
layer libpad_shell_screen PAD_SHELL_screen -DOUT ""

# What a game is started through: a generator told of by
# VK_ADD_IMPLICIT_LAYER_PATH (HaqEngine, lsfg-vk in lenta) would be found
# before ours, and its frames taken for the game's own.
mkdir -p "$to/first"
cp "$to"/PAD_SHELL_frames*.json "$to/first/"
cat > "$to/run.new" <<J
#!/bin/sh
export VK_ADD_IMPLICIT_LAYER_PATH="$to/first\${VK_ADD_IMPLICIT_LAYER_PATH:+:\$VK_ADD_IMPLICIT_LAYER_PATH}"
exec "\$@"
J
chmod +x "$to/run.new"
mv "$to/run.new" "$to/run"

# The Vulkan layer that counts and limits frames, for 64-bit games and 32-bit ones.
{ runCommand, gcc_multi, vulkan-headers }:
runCommand "pad-shell-frames" { nativeBuildInputs = [ gcc_multi ]; } ''
  export CC="${gcc_multi}/bin/gcc -isystem ${vulkan-headers}/include"
  cp ${../frames}/* .
  sh build.sh $out
  test -e $out/libpad_shell_frames.x86.so
''

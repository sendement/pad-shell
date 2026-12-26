{ lib, rustPlatform, fetchFromGitHub, pkg-config, patchelf, cmake, aws-lc, udev, alsa-lib, fontconfig, libarchive, xz, zstd, libGL, libxkbcommon, wayland }:
rustPlatform.buildRustPackage (self: {
  pname = "polka";
  version = "0.72.0";
  src = fetchFromGitHub { owner = "sendement"; repo = "polka"; tag = "v${self.version}"; hash = "sha256-TOBZ4TzFNxqLOEAQ1FuC1IHSbZSW7YUqHdy++LEq7bk="; };
  cargoLock.lockFile = "${self.src}/Cargo.lock";
  nativeBuildInputs = [ pkg-config patchelf cmake rustPlatform.bindgenHook ];
  dontUseCmakeConfigure = true;
  buildInputs = [ aws-lc udev alsa-lib fontconfig libarchive xz zstd libGL libxkbcommon wayland ];
  cargoBuildFlags = [ "--workspace" ];
  doCheck = false;
  # Variable fonts: over the face's number fontconfig gives that of a style.
  postPatch = ''
    substituteInPlace src/fonts.rs --replace-fail 'index.trim().parse().unwrap_or(0)' 'index.trim().parse::<u32>().unwrap_or(0) & 0xffff'
  '';
  postInstall = ''
    cd packaging
    install -Dm644 polka.desktop -t $out/share/applications
    install -Dm644 *.service -t $out/share/dbus-1/services
    substituteInPlace $out/share/dbus-1/services/*.service --replace-quiet /usr/bin/polka $out/bin/polka
    install -Dm644 polka.portal -t $out/share/xdg-desktop-portal/portals
    install -Dm644 polka.svg -t $out/share/icons/hicolor/scalable/apps
    cd ..
  '';
  postFixup = ''patchelf --add-rpath ${lib.makeLibraryPath [ libGL libxkbcommon wayland ]} $out/bin/polka'';
  meta = { description = "Gamepad-first file manager"; homepage = "https://github.com/sendement/polka"; license = lib.licenses.mit; platforms = [ "x86_64-linux" ]; mainProgram = "polka"; };
})

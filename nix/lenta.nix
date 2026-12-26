{ lib, rustPlatform, fetchFromGitHub, pkg-config, patchelf, udev, alsa-lib, fontconfig, sqlite, libGL, libxkbcommon, wayland }:
rustPlatform.buildRustPackage (self: {
  pname = "lenta";
  version = "0.14.2";
  src = fetchFromGitHub { owner = "sendement"; repo = "lenta"; tag = "v${self.version}"; hash = "sha256-HTt/SRf81FR3qE5ei0WYPBizKVtuWhpfvGx5TkrP79w="; };
  cargoLock.lockFile = "${self.src}/Cargo.lock";
  nativeBuildInputs = [ pkg-config patchelf ];
  buildInputs = [ udev alsa-lib fontconfig sqlite libGL libxkbcommon wayland ];
  cargoBuildFlags = [ "--workspace" ];
  doCheck = false; # they look for fonts and programs of an ordinary system
  postPatch = ''
    substituteInPlace src/modules.rs --replace-fail /usr/share/lenta/modules $out/share/lenta/modules
  '';
  postInstall = ''
    install -Dm755 $out/bin/lenta-mods -t $out/share/lenta/modules/mods; rm $out/bin/lenta-mods
    install -Dm644 modules/mods/module.json -t $out/share/lenta/modules/mods
    install -Dm644 packaging/lenta.desktop -t $out/share/applications
    install -Dm644 packaging/lenta.svg -t $out/share/icons/hicolor/scalable/apps
  '';
  # Loaded while running, not linked.
  postFixup = ''patchelf --add-rpath ${lib.makeLibraryPath [ libGL libxkbcommon wayland ]} $out/bin/lenta'';
  meta = { description = "Gamepad-first game launcher"; homepage = "https://github.com/sendement/lenta"; license = lib.licenses.mit; platforms = [ "x86_64-linux" ]; mainProgram = "lenta"; };
})

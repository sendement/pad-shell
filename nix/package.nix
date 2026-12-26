# pad-shell for NixOS. The sources name the places of an ordinary system
# (/usr/lib/pad-shell and the like): here they are put right before the build.
{
  lib,
  rustPlatform,
  pkg-config,
  callPackage,
  alsa-lib,
  ffmpeg,
  libGL,
  libgbm,
  libpulseaudio,
  libva,
  libxkbcommon,
  wayland,
  fprintd,
  hyprland,
  nftables,
  systemd,
  util-linux,
  coreutils,
  iproute2,
  bash,
}:
let
  frames = callPackage ./frames.nix { };
in
rustPlatform.buildRustPackage {
  pname = "pad-shell";
  version = (lib.importTOML ../Cargo.toml).package.version;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../Cargo.toml ../Cargo.lock ../LICENSE
      ../src ../helper ../code ../system ../steam ../rec ../installer
      ../hypr ../packaging
    ];
  };
  cargoLock.lockFile = ../Cargo.lock;

  nativeBuildInputs = [ pkg-config rustPlatform.bindgenHook ];
  buildInputs = [ alsa-lib ffmpeg libGL libgbm libpulseaudio libva libxkbcommon wayland ];

  # The installer is for pacman's systems.
  cargoBuildFlags = [ "--workspace" "--exclude" "pad-shell-install" ];
  # Run where it is packaged for Arch; here some of them would look for fonts
  # and for the paths put right below.
  doCheck = false;

  postPatch = ''
    put() { substituteInPlace "$@"; }
    put src/main.rs src/record.rs --replace-fail /usr/lib/pad-shell $out/lib/pad-shell
    put src/select.rs src/off.rs --replace-fail /usr/share/wayland-sessions /run/current-system/sw/share/wayland-sessions
    put src/select.rs --replace-fail /usr/bin/unix_chkpwd /run/wrappers/bin/unix_chkpwd
    put src/power.rs --replace-fail '["usr/bin/ryzenadj"' '["run/current-system/sw/bin/ryzenadj"'
    put src/frames.rs --replace-fail /usr/share/lenta/modules /run/current-system/sw/share/lenta/modules
    put src/wall.rs --replace-fail /usr/share/ /run/current-system/sw/share/
    put code/src/print.rs --replace-fail /usr/bin/fprintd-verify ${fprintd}/bin/fprintd-verify
    put system/src/main.rs --replace-quiet /usr/bin/systemctl ${systemd}/bin/systemctl \
      --replace-quiet /usr/bin/udevadm ${systemd}/bin/udevadm --replace-quiet /usr/bin/mount ${util-linux}/bin/mount

    cd packaging
    put frames-user --replace-fail from=/usr/lib/pad-shell/frames from=${frames}
    for f in *.service *.nft pad-shell-steam-guard pad-shell-select pad-shell-select.desktop frames-user steamos-session-select; do
      put $f --replace-quiet /usr/local/lib/pad-shell $out/lib/pad-shell \
        --replace-quiet /usr/lib/pad-shell $out/lib/pad-shell \
        --replace-quiet %h/.local/bin/pad-shell $out/bin/pad-shell \
        --replace-quiet /usr/local/bin/pad-shell-select $out/bin/pad-shell-select \
        --replace-quiet /usr/bin/start-hyprland ${hyprland}/bin/start-hyprland \
        --replace-quiet /usr/bin/nft ${nftables}/bin/nft \
        --replace-quiet '#!/bin/sh' '#!${bash}/bin/sh'
    done
    put 71-pad-shell-ally.rules --replace-fail /usr/bin/ ${coreutils}/bin/
    put pad-shell-steam-guard --replace-fail 'PATH=/usr/bin' 'PATH=${lib.makeBinPath [ systemd nftables iproute2 coreutils ]}:/run/current-system/sw/bin'
    # A login of this package's is never an older one from the home folder.
    put pad-shell-select steamos-session-select --replace-fail 'bin="$HOME/.local/bin/pad-shell"' "bin=$out/bin/pad-shell"
    put pad-shell.service --replace-fail 'ExecStart=' "ExecStartPre=-$out/lib/pad-shell/frames-user
    ExecStart=" --replace-fail pad_shell=debug pad_shell=info
    cd ..
  '';

  postInstall = ''
    lib=$out/lib/pad-shell
    mkdir -p $lib
    for f in code power rec steam system; do mv $out/bin/pad-shell-$f $lib/; done
    cd packaging
    install -Dm755 pad-shell-select steamos-session-select -t $out/libexec
    ln -s $out/libexec/pad-shell-select $out/bin/
    install -Dm755 frames-user pad-shell-steam-guard -t $lib
    install -Dm644 pad-shell-steam.nft -t $lib
    install -Dm644 pad-shell-select.desktop -t $out/share/wayland-sessions
    install -Dm644 pad-shell-{code,power,steam}.{service,socket} pad-shell-steam-guard.service -t $out/lib/systemd/system
    install -Dm644 pad-shell.service pad-shell-rescue.service -t $out/lib/systemd/user
    install -Dm644 *.rules -t $out/lib/udev/rules.d
    install -Dm644 hyprland.lua ../hypr/pad-shell.lua -t $out/share/pad-shell
    install -Dm644 ../LICENSE -t $out/share/licenses/pad-shell
    cd ..
  '';

  passthru.providedSessions = [ "pad-shell-select" ];

  meta = {
    description = "Gamepad-first shell for Hyprland: panel, docks, switcher, on-screen keyboard, lock";
    homepage = "https://github.com/sendement/pad-shell";
    license = lib.licenses.mit;
    platforms = [ "x86_64-linux" ];
    mainProgram = "pad-shell";
  };
}

# programs.pad-shell.enable = true;
{ config, lib, pkgs, ... }:
let
  cfg = config.programs.pad-shell;
  inherit (lib) mkDefault mkIf mkMerge mkOption mkEnableOption types;
  layout = config.services.xserver.xkb.layout;
  hyprland = pkgs.runCommand "pad-shell-hyprland.lua" { } ''
    substitute ${cfg.package}/share/pad-shell/hyprland.lua $out --replace-fail @LAYOUT@ ${lib.escapeShellArg layout}
  '';
  # The desktop's settings (icon theme, cursor, dark mode), for gsettings and
  # the programs that ask by it: NixOS keeps each package's schemas apart.
  schemas = pkgs.runCommand "pad-shell-schemas" { } ''
    mkdir -p $out/share
    ln -s ${pkgs.gsettings-desktop-schemas}/share/gsettings-schemas/*/glib-2.0 $out/share/glib-2.0
  '';
in
{
  options.programs.pad-shell = {
    enable = mkEnableOption "pad-shell, a gamepad-first shell for Hyprland";
    package = mkOption {
      type = types.package;
      default = pkgs.callPackage ./package.nix { };
      defaultText = lib.literalExpression "pad-shell";
      description = "The package to use.";
    };
    apps = mkOption {
      type = types.bool;
      default = true;
      description = "Its companions too: Lenta (games), Polka (files) and Kadr (screenshots).";
    };
    user = mkOption {
      type = types.nullOr types.str;
      default = null;
      example = "alice";
      description = "Whose shell it is: gets into the groups `input` (gamepads) and `wheel` (power settings, the gamepad code).";
    };
    autoLogin = mkOption {
      type = types.bool;
      default = false;
      description = "Log `user` in at start-up without a password, straight into pad-shell.";
    };
    gamepadCode = mkOption {
      type = types.bool;
      default = true;
      description = "Let sudo and system windows take a code of gamepad buttons, set in the shell's settings. The password works as before.";
    };
    power = mkOption {
      type = types.bool;
      default = true;
      description = "Power settings from the panel (TDP, fans, charge limit), for the group `wheel`.";
    };
    steamNotifications = mkOption {
      type = types.bool;
      default = false;
      description = "Steam's notifications in the shell. The debugging port of Steam's interface (8080) is then closed to everybody but the shell's helper.";
    };
    allyFingerprint = mkOption {
      type = types.bool;
      default = false;
      description = "The fingerprint reader of the ROG Xbox Ally X: fprintd with a libfprint that knows it.";
    };
  };

  config = mkIf cfg.enable (mkMerge [
    {
      assertions = [
        { assertion = cfg.autoLogin -> cfg.user != null; message = "programs.pad-shell.autoLogin needs programs.pad-shell.user."; }
      ];

      programs.hyprland.enable = true;
      services.displayManager = {
        sddm.enable = mkDefault true;
        sddm.wayland.enable = mkDefault true;
        sessionPackages = [ cfg.package ];
        defaultSession = mkDefault "pad-shell-select";
        autoLogin = mkIf cfg.autoLogin { enable = true; user = cfg.user; };
      };

      # What the shell asks things of.
      networking.networkmanager.enable = mkDefault true;
      hardware.bluetooth.enable = mkDefault true;
      hardware.graphics.enable = mkDefault true;
      services.upower.enable = mkDefault true;
      services.power-profiles-daemon.enable = mkDefault true;
      programs.dconf.enable = mkDefault true;
      security.polkit.enable = true;
      security.rtkit.enable = mkDefault true;
      services.pipewire = {
        enable = mkDefault true;
        alsa.enable = mkDefault true;
        pulse.enable = mkDefault true;
      };
      fonts.packages = [ pkgs.noto-fonts pkgs.noto-fonts-color-emoji ];

      environment.systemPackages = [ cfg.package schemas ] ++ (with pkgs; [
        kitty
        brightnessctl
        curl
        glib
        libarchive
        libnotify
        pciutils
        pulseaudio
        xdg-user-dirs
        xdg-utils
        xrdb
        hicolor-icon-theme
        adwaita-icon-theme
      ]);
      environment.pathsToLink = [ "/share/wayland-sessions" "/share/wallpapers" "/share/backgrounds" "/share/lenta" "/share/glib-2.0" ];

      systemd.packages = [ cfg.package ];
      services.udev.packages = [ cfg.package ];
      boot.kernelModules = [ "uinput" "i2c-dev" ];
      hardware.i2c.enable = mkDefault true;

      # Only where there is none yet: it is the user's to change.
      # tmpfiles would do, but it calls a copy of root's file a failure.
      systemd.user.services.pad-shell-config = {
        description = "pad-shell's first settings for Hyprland";
        wantedBy = [ "default.target" ];
        before = [ "default.target" ];
        unitConfig.ConditionUser = "!@system";
        serviceConfig = { Type = "oneshot"; RemainAfterExit = true; };
        script = ''
          d="$HOME/.config/hypr"; mkdir -p "$d"
          [ -e "$d/hyprland.lua" ] || install -m644 ${hyprland} "$d/hyprland.lua"
          [ -e "$d/pad-shell.lua" ] || install -m644 ${cfg.package}/share/pad-shell/pad-shell.lua "$d/pad-shell.lua"
        '';
      };
    }

    (mkIf cfg.apps (
      let
        kadr = pkgs.callPackage ./kadr.nix { };
      in
      {
        # Libraries into a Steam game's prefix, from Lenta's menu; only where Steam is.
        programs.steam.protontricks.enable = mkDefault true;
        environment.systemPackages = [ (pkgs.callPackage ./lenta.nix { }) (pkgs.callPackage ./polka.nix { }) kadr ];
        # It reads the picture being shown; without this Kadr takes it another way.
        security.wrappers.kadr-kms = { source = "${kadr}/libexec/kadr-kms"; capabilities = "cap_sys_admin+ep"; owner = "root"; group = "root"; };
      }
    ))

    (mkIf (cfg.user != null) {
      users.users.${cfg.user}.extraGroups = [ "input" "wheel" "networkmanager" ];
    })

    (mkIf cfg.power { systemd.sockets.pad-shell-power.wantedBy = [ "sockets.target" ]; })

    (mkIf cfg.gamepadCode {
      systemd.sockets.pad-shell-code.wantedBy = [ "sockets.target" ];
      security.pam.services = lib.genAttrs [ "sudo" "polkit-1" ] (_: {
        rules.auth.pad-shell-code = {
          order = 1000; # before all the others
          control = "sufficient";
          modulePath = "${config.security.pam.package}/lib/security/pam_exec.so";
          args = [ "quiet" "seteuid" "${cfg.package}/lib/pad-shell/pad-shell-code" "pam" ];
        };
      });
    })

    (mkIf cfg.steamNotifications {
      users.users.pad-shell-steam = { isSystemUser = true; group = "pad-shell-steam"; };
      users.groups.pad-shell-steam = { };
      systemd.services.pad-shell-steam-guard.wantedBy = [ "multi-user.target" ];
      systemd.sockets.pad-shell-steam.wantedBy = [ "sockets.target" ];
    })

    (mkIf cfg.allyFingerprint {
      services.fprintd.enable = true;
      services.fprintd.package = pkgs.fprintd.override { libfprint = pkgs.callPackage ./libfprint.nix { }; };
      # They would wait for a finger before anything else; the shell takes it
      # itself, beside the code.
      security.pam.services = lib.genAttrs ([ "sddm" ] ++ lib.optionals cfg.gamepadCode [ "sudo" "polkit-1" ]) (_: { fprintAuth = mkDefault false; });
    })
  ]);
}

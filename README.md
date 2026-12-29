# pad-shell

A shell for [Hyprland](https://hyprland.org) that is driven with a gamepad: on a
handheld, on a TV, or on a laptop with a pad beside it. Mouse, keyboard and touch
work too. Written in Rust.

*По-русски — [ниже](#по-русски).*

- **Two profiles**: Console, one program to a screen, for games and the sofa; and
  PC, tiled windows with a dock. Open programs stay where they are.
- **The Xbox (PS, Steam) button** opens the switcher of windows; held with another
  button it is a shortcut for everything else. The game does not see it.
- **Sticks** as a mouse, a finger on the touchscreen, or scrolling.
- **Touchpad**: three and four fingers move between workspaces, open the switcher,
  the apps and the control panel, all along with the hand. Each can be changed.
- **An endless canvas** (a trial, off by default, PC profile): windows of any size
  lie beside and below each other, the screen moves over them with four fingers;
  pinched, they show a map of it all, live, to go over, rearrange and dive back
  from. Either each window stays where it was put, or they keep together in an
  island and make way for one another.
- **By keyboard or mouse alone** just as well; sets of hotkeys to choose from.
- An on-screen keyboard, a control panel, docks, notifications, a lock opened by a
  code of gamepad buttons, a finger or the password, which sudo takes too.
- **Handhelds**: TDP, fans, charge limit, cores, a frame limit and a performance
  overlay, the lights and the back buttons. Made and tried on the ROG Xbox Ally X.
- Screen recording, updates, wallpapers, themes, a choice of shells at login.

It is young. The interface is mostly in Russian for now.

## Install

Arch Linux or CachyOS, x86-64, as your own user:

```sh
curl -fsSL https://github.com/sendement/pad-shell/releases/latest/download/get.sh | bash
```

It downloads the installer, checks it and opens it: you choose what is wanted
(the launcher [Lenta](https://github.com/sendement/lenta), the file manager
[Polka](https://github.com/sendement/polka), the screenshots
[kadr](https://github.com/sendement/kadr), Steam, logging in by itself, …) and see
what will change before anything does. The system is brought up to date on the way
(`pacman -Syu`). Rather look first? Read `packaging/installer/get.sh`, or take
`pad-shell-installer.tar` from the
[releases](https://github.com/sendement/pad-shell/releases), unpack it and run
`./install.sh`.

`./install.sh --text` asks in plain lines, `--yes` takes the suggested answers.

To take it back: `pad-shell-setup --remove`, then `sudo pacman -Rs pad-shell`.

### NixOS

There is a flake with a module. In your own `flake.nix`:

```nix
inputs.pad-shell.url = "github:sendement/pad-shell";
inputs.pad-shell.inputs.nixpkgs.follows = "nixpkgs";
# … and among the modules of the system:
pad-shell.nixosModules.default
{ programs.pad-shell = { enable = true; user = "alice"; }; }
```

It brings Hyprland, SDDM with the pad-shell session, NetworkManager, sound and the
companions. More: `autoLogin`, `apps`, `gamepadCode`, `power`, `steamNotifications`,
`allyFingerprint` (see `nix/module.nix`). `~/.config/hypr/hyprland.lua` is written
only where there is none; your own settings go to `pad-shell/user/` beside it.
Updates and memory compression are the system's own business there, so the shell
leaves them alone.

## Your own Hyprland settings

They live in `~/.config/hypr/pad-shell/`:

- `shell/` is the shell's: written anew by it, not to be edited.
- `user/` is yours: `keys.lua`, `look.lua`, `input.lua`, `screens.lua`, `rules.lua`,
  `env.lua`. They are read after the shell's and win over it; a chord you bind
  takes the place of the shell's one. Saved, they are applied at once.

A mistake in one of your files is told of with its line, and the rest keeps working.
Super + \` shows all the hotkeys in force; whole sets of them (as in Windows, tiling, for the
left hand) are in Settings → Hotkeys.

## Build

```sh
sh packaging/fprint/build.sh         # once: libfprint for the Ally's reader
bash packaging/installer/build.sh    # the packages and the installer, in dist/
```

or `cargo build --release --workspace` for the programs alone. How it all works is
in [docs/SPEC.md](docs/SPEC.md) (in Russian).

## По-русски

Оболочка для Hyprland, которой управляют с геймпада: на портативке, на телевизоре
или на ноутбуке. Мышь, клавиатура и сенсорный экран тоже работают.

- **Два профиля**: «Консоль», одно приложение на экран, и «ПК», окна рядом и док.
- **Кнопка Xbox (PS, Steam)** открывает список окон, а вместе с другой кнопкой
  делает всё остальное. Игра её не видит.
- **Стики** работают как мышь, палец на сенсорном экране или прокрутка.
- **Тачпад**: тремя и четырьмя пальцами листают рабочие столы, открывают список
  окон, приложения и панель управления, и всё идёт вслед за рукой. Каждый жест можно поменять.
- **Только клавиатурой или только мышью** тоже удобно; есть готовые наборы клавиш.
- Экранная клавиатура, панель управления, доки, уведомления, блокировка с кодом из
  кнопок геймпада, отпечатком или паролем. Тот же код принимает и sudo.
- **Портативки**: TDP, вентиляторы, предел заряда, ядра, ограничение кадров,
  счётчик производительности, подсветка, задние кнопки. Сделано и проверено на
  ROG Xbox Ally X.
- Запись экрана, обновления, обои, темы, выбор оболочки при входе.

Установка на Arch Linux или CachyOS, от своего пользователя:

```sh
curl -fsSL https://github.com/sendement/pad-shell/releases/latest/download/get.sh | bash
```

Установщик скачается, проверится и откроется. В нём можно выбрать, что ставить, и
увидеть, что изменится, до начала работы. По пути обновится вся система
(`pacman -Syu`). Вернуть как было: `pad-shell-setup --remove`, затем
`sudo pacman -Rs pad-shell`.

Для NixOS есть flake с модулем: добавьте в свой `flake.nix`
`inputs.pad-shell.url = "github:sendement/pad-shell"`, модуль
`pad-shell.nixosModules.default` и строку
`programs.pad-shell = { enable = true; user = "alice"; };`. Остальные настройки
описаны в `nix/module.nix`.

## Licence

MIT, see [LICENSE](LICENSE). The package carries a build of
[libfprint](https://gitlab.freedesktop.org/libfprint/libfprint) (LGPL 2.1 or later,
`packaging/fprint/`), and the marks of other shells from
[Simple Icons](https://simpleicons.org) (CC0); the marks belong to their projects.

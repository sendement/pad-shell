//! What can be chosen: what `install.sh --list` finds to fit here, with our
//! words for it.

/// English, Russian.
type T = (&'static str, &'static str);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Group {
    Programs,
    Login,
    System,
}

impl Group {
    pub fn name(self) -> T {
        match self {
            Group::Programs => ("Programs", "Программы"),
            Group::Login => ("Login and password", "Вход и пароль"),
            Group::System => ("System", "Система"),
        }
    }
}

pub struct Kind {
    pub id: &'static str,
    pub group: Group,
    pub name: T,
    pub about: T,
    /// What it changes, and how to take it back: for the summary.
    pub does: T,
}

#[rustfmt::skip]
const KINDS: &[Kind] = &[
    Kind { id: "lenta", group: Group::Programs, name: ("Lenta, games", "Лента, игры"),
        about: ("All your games in one row, whatever they were installed with. The shell's settings open in it too.", "Все игры одной лентой, чем бы они ни были установлены. В ней же открываются настройки шелла."),
        does: ("package lenta", "пакет lenta") },
    Kind { id: "polka", group: Group::Programs, name: ("Polka, files", "Polka, файлы"),
        about: ("A file manager for the gamepad, the mouse and fingers.", "Файловый менеджер под геймпад, мышь и палец."),
        does: ("package polka", "пакет polka") },
    Kind { id: "kadr", group: Group::Programs, name: ("kadr, screenshots", "kadr, снимки экрана"),
        about: ("Screenshots with arrows and notes on them; it reads text off the picture too.", "Снимки экрана со стрелками и пометками, умеет и распознавать текст."),
        does: ("package kadr-screenshot", "пакет kadr-screenshot") },
    Kind { id: "steam", group: Group::Programs, name: ("Steam", "Steam"),
        about: ("Steam from the distribution, with the 32-bit graphics drivers games need. If the repository multilib is off, it is switched on.", "Steam из репозитория вместе с 32-битными драйверами для игр. Если репозиторий multilib выключен, он включится."),
        does: ("package steam; multilib in /etc/pacman.conf (a copy is kept)", "пакет steam; multilib в /etc/pacman.conf (копия сохранится)") },
    Kind { id: "hypr", group: Group::Login, name: ("Hyprland's config", "Конфиг Hyprland"),
        about: ("A config with which Hyprland starts pad-shell.", "Конфиг, с которым Hyprland запускает pad-shell."),
        does: ("~/.config/hypr/hyprland.lua (a copy is kept)", "~/.config/hypr/hyprland.lua (копия сохранится)") },
    Kind { id: "login", group: Group::Login, name: ("Log in by itself", "Вход без пароля"),
        about: ("Switched on, the device goes straight into the shell and asks nobody for a password. Good for a handheld, less so for a laptop others can reach.", "При включении устройство сразу открывает шелл и не спрашивает пароль. Удобно для портативки, но не для ноутбука, к которому есть доступ у других."),
        does: ("the login manager's autologin", "автовход в менеджере входа") },
    Kind { id: "code", group: Group::Login, name: ("Password by gamepad", "Пароль с геймпада"),
        about: ("sudo and system windows take a code of gamepad buttons or a finger. The usual password works as before. The code itself is set later, in the settings.", "sudo и системные окна принимают код из кнопок геймпада или палец. Обычный пароль работает как раньше. Сам код задаётся потом в настройках."),
        does: ("a line in /etc/pam.d/sudo and polkit-1 (copies are kept)", "строка в /etc/pam.d/sudo и polkit-1 (копии сохранятся)") },
    Kind { id: "nofinger", group: Group::Login, name: ("No waiting for a finger", "Не ждать палец"),
        about: ("CachyOS makes sudo wait 30 seconds for a finger before anything else. pad-shell takes the finger itself, beside the code. Works only together with the password by gamepad.", "В CachyOS sudo сначала 30 секунд ждёт палец. pad-shell сам принимает палец вместе с кодом. Работает только вместе с паролем с геймпада."),
        does: ("chwd's line out of /etc/pam.d/sudo (a copy is kept)", "без строки chwd в /etc/pam.d/sudo (копия сохранится)") },
    Kind { id: "fprint", group: Group::Login, name: ("Fingerprint reader", "Сканер отпечатков"),
        about: ("This reader needs a libfprint the distribution does not have yet. It comes along, and only fprintd uses it. Fingers are added in the settings.", "Этому сканеру нужна libfprint, которой в дистрибутиве ещё нет. Она идёт в комплекте, пользуется ею только fprintd. Пальцы добавляются в настройках."),
        does: ("fprintd's service", "служба fprintd") },
    Kind { id: "kernel", group: Group::System, name: ("Handheld kernel", "Ядро для портативок"),
        about: ("linux-cachyos-deckify: rumble, the right ASUS button and the back buttons need it. Your present kernel stays in the boot menu.", "linux-cachyos-deckify: без него нет вибрации, правой кнопки ASUS и задних кнопок. Прежнее ядро останется в меню загрузки."),
        does: ("package linux-cachyos-deckify, first in the boot menu", "пакет linux-cachyos-deckify, первое в меню загрузки") },
    Kind { id: "power", group: Group::System, name: ("Power settings", "Питание из панели"),
        about: ("TDP, fans and the charge limit from the shell's panel. A small service does it, for the group wheel only.", "TDP, вентиляторы и предел заряда из панели шелла. Их ставит маленькая служба, доступна она только группе wheel."),
        does: ("service pad-shell-power", "служба pad-shell-power") },
    Kind { id: "pads", group: Group::System, name: ("Turn InputPlumber off", "Отключить InputPlumber"),
        about: ("On the ROG Ally pad-shell reads the buttons itself, and InputPlumber hides them from it.", "На ROG Ally pad-shell читает кнопки сам, а InputPlumber их от него прячет."),
        does: ("service inputplumber is masked", "служба inputplumber отключается") },
    Kind { id: "steamfix", group: Group::System, name: ("Steam as a usual window", "Обычное окно Steam"),
        about: ("This Steam always starts in Steam Deck mode, and on the desktop shows no window. With this it does so only in its own game session.", "Этот Steam всегда запускается в режиме Steam Deck и на рабочем столе не показывает окно. С этим пунктом режим останется только в его игровом сеансе."),
        does: ("/usr/local/bin/steam", "/usr/local/bin/steam") },
    Kind { id: "network", group: Group::System, name: ("Network by NetworkManager", "Сеть через NetworkManager"),
        about: ("Something else runs the network here, and Wi-Fi in the panel works through NetworkManager. It takes over at the restart, with the Wi-Fi networks saved in iwd. Off where the network was set up by hand.", "Сетью здесь управляет другая программа, а Wi-Fi в панели работает через NetworkManager. Он примет сеть при перезагрузке вместе с сетями Wi-Fi из iwd. Если сеть настроена вручную, пункт выключен."),
        does: ("takes over at the restart", "займётся сетью после перезагрузки") },
];

pub struct Item {
    pub kind: &'static Kind,
    pub on: bool,
    /// Set up already: nothing to choose.
    pub done: bool,
    pub variant: String,
}

impl Item {
    pub fn about(&self) -> T {
        match (self.kind.id, self.variant.as_str()) {
            ("hypr", "add") => ("You have a config of your own: a few lines are added at its end. Take other bars, launchers and notification programs out of its autostart yourself.", "У вас свой конфиг: в конец добавятся несколько строк. Другие панели, меню и программы уведомлений уберите из автозапуска сами."),
            ("hypr", "was") => ("Your config is from an earlier version, with nothing of your own in it. The new one has touchpad gestures and sets of hotkeys. Some chords are others: Super + ` shows them. A copy of yours is kept.", "Ваш конфиг записан прежней версией, своего вы в него не добавляли. В новом есть жесты тачпада и наборы клавиш. Часть сочетаний другие: их показывает Super + `. Копия вашего сохранится."),
            ("hypr", "old") => ("You have a config in the old format, hyprland.conf. pad-shell needs hyprland.lua, and with it Hyprland no longer reads the old one. The old file stays.", "У вас конфиг в старом формате, hyprland.conf. pad-shell нужен hyprland.lua, а с ним старый конфиг Hyprland уже не читает. Сам файл останется."),
            _ => self.kind.about,
        }
    }
}

/// What `install.sh --list` said.
#[derive(Default)]
pub struct Found {
    pub system: String,
    pub device: String,
    /// Packages of the base that are missing.
    pub need: Vec<String>,
    pub warn: Vec<String>,
    /// It cannot run here: why.
    pub die: Option<String>,
    /// A distribution it was not tried on.
    pub strange: bool,
    pub items: Vec<Item>,
}

pub fn read(text: &str) -> Found {
    let mut f = Found::default();
    for l in text.lines() {
        let mut p = l.splitn(4, '|');
        let (what, a) = (p.next().unwrap_or_default(), p.next().unwrap_or_default());
        let b = p.next().unwrap_or_default();
        match what {
            "system" => f.system = a.into(),
            "device" => f.device = a.split('_').next().unwrap_or_default().into(),
            "need" => f.need = a.split_whitespace().map(str::to_owned).collect(),
            "warn" => f.warn.push(l[5..].into()),
            "die" => f.die = Some(l[4..].into()),
            "ask" if a == "distro" => f.strange = true,
            "ask" | "done" => {
                if let Some(kind) = KINDS.iter().find(|k| k.id == a) {
                    let (on, done) = (b == "y" || what == "done", what == "done");
                    f.items.push(Item { kind, on, done, variant: p.next().unwrap_or_default().into() });
                }
            }
            _ => {}
        }
    }
    // In our order, groups together.
    f.items.sort_by_key(|i| KINDS.iter().position(|k| k.id == i.kind.id));
    f
}

/// The answers, for install.sh. Each is said: nothing is left to its own.
pub fn args(f: &Found) -> Vec<String> {
    let pick = |on: bool| f.items.iter().filter(|i| !i.done && i.on == on).map(|i| i.kind.id).collect::<Vec<_>>();
    let mut with = pick(true);
    if f.strange {
        with.push("distro");
    }
    ["--yes", "--steps", "--with", &with.join(","), "--without", &pick(false).join(",")].map(str::to_owned).to_vec()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIST: &str = "system|CachyOS\ndevice|ROG Ally X_RC72\nask|polka|y|\nask|kadr|y|\nask|lenta|y|\ndone|steam\nneed|sddm kitty \nwarn|a | b\nask|hypr|n|old\nask|login|y|\nask|unheard|y|\n";

    #[test]
    fn reads_the_list() {
        let f = read(LIST);
        assert_eq!(f.device, "ROG Ally X");
        assert_eq!(f.need, ["sddm", "kitty"]);
        assert_eq!(f.warn, ["a | b"]);
        let ids: Vec<_> = f.items.iter().map(|i| i.kind.id).collect();
        assert_eq!(ids, ["lenta", "polka", "kadr", "steam", "hypr", "login"]);
        assert!(f.items[4].about().0.contains("old format"));
        assert_eq!(args(&f), ["--yes", "--steps", "--with", "lenta,polka,kadr,login", "--without", "hypr"]);
    }

    /// The scripts ask about nothing we have no words for.
    #[test]
    fn all_that_is_asked_is_known() {
        for (f, own) in [(include_str!("../../packaging/installer/install.sh"), &["distro", "begin"][..]), (include_str!("../../packaging/pad-shell-setup"), &[])] {
            let mut n = 0;
            for l in f.lines().filter(|l| !l.trim_start().starts_with('#')) {
                for (i, _) in l.match_indices("ask ") {
                    let mut w = l[i + 4..].split(' ');
                    let (id, yn) = (w.next().unwrap(), w.next().unwrap_or_default());
                    if matches!(yn, "y" | "n" | "$handheld") {
                        n += 1;
                        assert!(own.contains(&id) || KINDS.iter().any(|k| k.id == id), "{id}");
                    }
                }
            }
            assert!(n >= 6, "{n}");
        }
    }
}

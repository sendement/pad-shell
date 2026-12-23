//! "Memory and disk": how much compressed memory (zram) there is, and how
//! hard btrfs compresses, and whether USB disks are checked as they are
//! plugged in (the handhelds' package does it: hours on a big one). Chosen here, put in force by a root program of its
//! own (`system/`) that pkexec asks the password for: all of it at once, by
//! the button.

use crate::config::{self, Config};
use crate::lenta::Lang;
use anyhow::Result;
use serde_json::{Value, json};
use std::path::Path;

pub const PAGE: &str = "storage";
fn program() -> String {
    crate::part("pad-shell-system")
}
const CONF: &str = "/etc/systemd/zram-generator.conf.d/90-pad-shell.conf";
const UNIT: &str = "/etc/systemd/system/pad-shell-compress.service";
const GENERATOR: &str = "/usr/lib/systemd/system-generators/zram-generator";
const PLUGGED: &str = "/usr/lib/udev/rules.d/99-holo-automount.rules";
const PLUGGED_OURS: &str = "/etc/udev/rules.d/99-holo-automount.rules";
const OURS: &str = "# Written by pad-shell";
const SIZES: [u32; 4] = [50, 100, 150, 200];
const DISK: [&str; 6] = ["no", "lzo", "zstd:1", "zstd:3", "zstd:6", "zstd:10"];

/// Size in % of the memory (0: none) and the algorithm.
type Zram = (u32, String);

fn read(p: &str) -> String {
    std::fs::read_to_string(p).unwrap_or_default()
}

/// The one in brackets: "lzo lz4 [zstd]".
fn algorithm(list: &str) -> Option<String> {
    list.split_whitespace().find_map(|w| w.strip_prefix('[')?.strip_suffix(']')).map(str::to_owned)
}

fn percent(disk: u64, memory: u64) -> u32 {
    let p = (disk * 100 / memory.max(1)) as u32;
    SIZES.into_iter().find(|s| s.abs_diff(p) <= 3).unwrap_or(p)
}

fn memory() -> u64 {
    read("/proc/meminfo").lines().find_map(|l| l.strip_prefix("MemTotal:")?.split_whitespace().next()?.parse::<u64>().ok()).unwrap_or(0) * 1024
}

/// As it is this minute.
fn live() -> Zram {
    let disk = read("/sys/block/zram0/disksize").trim().parse::<u64>().unwrap_or(0);
    if disk == 0 || !read("/proc/swaps").contains("/dev/zram0") {
        return (0, "zstd".into());
    }
    (percent(disk, memory()), algorithm(&read("/sys/block/zram0/comp_algorithm")).unwrap_or_else(|| "zstd".into()))
}

/// What our file asks of zram-generator.
fn asked(conf: &str) -> Option<Zram> {
    let get = |k: &str| conf.lines().find_map(|l| l.strip_prefix(k)?.trim_start().strip_prefix('=').map(str::trim));
    let size = get("zram-size")?;
    if size == "0" {
        return Some((0, "zstd".into()));
    }
    Some((size.strip_prefix("ram * ")?.strip_suffix(" / 100")?.parse().ok()?, get("compression-algorithm")?.to_owned()))
}

/// The system's btrfs: where it is mounted and how it compresses.
fn btrfs(mountinfo: &str) -> Option<(&'static str, String)> {
    ["/", "/home"].into_iter().find_map(|at| {
        mountinfo.lines().find_map(|l| {
            let (a, b) = l.split_once(" - ")?;
            let mut b = b.split(' ');
            if a.split(' ').nth(4) != Some(at) || b.next() != Some("btrfs") {
                return None;
            }
            let c = b.nth(1)?.split(',').find_map(|o| o.strip_prefix("compress=").or(o.strip_prefix("compress-force=")));
            Some((at, c.unwrap_or("no").to_owned()))
        })
    })
}

struct State {
    live: Zram,
    /// In force now, or from the next start on.
    zram: Option<Zram>,
    disk: Option<(&'static str, String)>,
    /// USB disks are checked; `None`: nothing here does, or the user has a
    /// rule of their own for it.
    usb: Option<bool>,
}

fn usb_checked(here: bool, instead: Option<&str>) -> Option<bool> {
    match instead {
        _ if !here => None,
        None => Some(true),
        Some(t) => t.starts_with(OURS).then_some(false),
    }
}

fn state() -> State {
    let live = live();
    let here = Path::new(GENERATOR).exists();
    State { zram: here.then(|| asked(&read(CONF)).unwrap_or_else(|| live.clone())), live, disk: btrfs(&read("/proc/self/mountinfo")),
        usb: usb_checked(Path::new(PLUGGED).exists(), std::fs::read_to_string(PLUGGED_OURS).ok().as_deref()) }
}

/// What is chosen on the page, and what to ask of the root program for it.
fn wanted(cfg: &Config, s: &State) -> (Option<Zram>, Option<String>, Vec<String>) {
    let zram = s.zram.as_ref().map(|(size, algo)| (cfg.zram_size.unwrap_or(*size), cfg.zram_algo.clone().unwrap_or_else(|| algo.clone())));
    let disk = s.disk.as_ref().map(|d| cfg.disk_compress.clone().unwrap_or_else(|| d.1.clone()));
    let mut args = Vec::new();
    if let (Some(w), Some(is)) = (&zram, &s.zram)
        && w != is
        && (w.0, is.0) != (0, 0)
    {
        args.push(if w.0 == 0 { "zram=off".to_owned() } else { format!("zram={}:{}", w.0, w.1) });
    }
    if let (Some(w), Some(is)) = (&disk, &s.disk)
        && *w != is.1
    {
        args.push(format!("compress={w}"));
    }
    if s.usb.is_some_and(|is| is != cfg.usb_check) {
        args.push(format!("usbcheck={}", if cfg.usb_check { "on" } else { "off" }));
    }
    (zram, disk, args)
}

fn size(b: u64) -> String {
    if b >= 1 << 30 { format!("{:.1} ГБ", b as f64 / (1u64 << 30) as f64) } else { format!("{} МБ", b >> 20) }
}

pub fn page(l: &Lang) -> Value {
    let (cfg, s) = (Config::load(), state());
    let (zram, disk, args) = wanted(&cfg, &s);
    let mut items = vec![json!({ "type": "header", "text": l.t("Compressed memory (zram)", "Сжатая память (zram)") })];
    if let Some((of, algo)) = &zram {
        let mem = memory();
        let mut sizes: Vec<u32> = SIZES.to_vec();
        // One's own, set elsewhere, is kept on the list.
        if *of != 0 && !sizes.contains(of) {
            sizes.push(*of);
            sizes.sort();
        }
        let mut options = vec![json!({ "value": "0", "label": l.t("Off", "Выключена") })];
        options.extend(sizes.iter().map(|p| json!({ "value": p.to_string(), "label": format!("{p}% {} ({})", l.t("of memory", "от памяти"), size(mem * *p as u64 / 100)) })));
        items.push(json!({ "type": "choice", "id": "zram_size", "label": l.t("Size", "Размер"), "value": of.to_string(), "options": options,
            "hint": l.t("How much may be put away compressed when memory runs short", "Сколько данных можно убрать в сжатом виде, когда памяти не хватает") }));
        let known = read("/sys/block/zram0/comp_algorithm");
        let algos = [("zstd", l.t("zstd: packs tighter", "zstd — сжимает сильнее")), ("lz4", l.t("lz4: faster", "lz4 — быстрее")), ("lzo-rle", l.t("lzo-rle: in between", "lzo-rle — посередине"))];
        let options: Vec<Value> = algos
            .iter()
            .filter(|a| known.is_empty() || known.split_whitespace().any(|k| k.trim_matches(['[', ']']) == a.0))
            .map(|a| json!({ "value": a.0, "label": a.1 }))
            .collect();
        items.push(json!({ "type": "choice", "id": "zram_algo", "label": l.t("Algorithm", "Алгоритм"), "value": algo, "options": options, "disabled": *of == 0 }));
        // orig, compressed, taken in all…
        let used: Vec<u64> = read("/sys/block/zram0/mm_stat").split_whitespace().filter_map(|v| v.parse().ok()).collect();
        if s.live.0 > 0 && let [orig, _, taken, ..] = used[..] {
            items.push(json!({ "type": "info", "label": l.t("In it now", "Сейчас в ней"), "value": format!("{} {} {}", size(orig), l.t("in", "занимают"), size(taken)) }));
        }
        if s.zram.as_ref().is_some_and(|z| z.0 != s.live.0 || (z.0 != 0 && z.1 != s.live.1)) {
            items.push(json!({ "type": "text", "text": l.t("The new size comes with the next start: too little free memory to change it now.", "Новый размер включится после перезагрузки: сейчас мало свободной памяти, чтобы сменить его на ходу.") }));
        }
    } else {
        items.push(json!({ "type": "text", "text": l.t("Needs the zram-generator package.", "Нужен пакет zram-generator.") }));
    }
    if let (Some((at, is)), Some(want)) = (&s.disk, &disk) {
        items.push(json!({ "type": "header", "text": l.t("Disk (btrfs)", "Диск (btrfs)") }));
        let name = |v: &str| match v {
            "no" => l.t("Off", "Выключено").to_owned(),
            "lzo" => l.t("lzo: the lightest", "lzo — самое лёгкое").to_owned(),
            "zstd:1" => l.t("zstd 1: fast", "zstd 1 — быстрое").to_owned(),
            "zstd:3" => l.t("zstd 3: even", "zstd 3 — среднее").to_owned(),
            "zstd:6" => l.t("zstd 6: strong", "zstd 6 — сильное").to_owned(),
            "zstd:10" => l.t("zstd 10: the strongest, writes slower", "zstd 10 — самое сильное, запись медленнее").to_owned(),
            v => v.replace(':', " "),
        };
        let mut all: Vec<&str> = DISK.to_vec();
        for v in [is.as_str(), want.as_str()] {
            if !all.contains(&v) {
                all.push(v);
            }
        }
        items.push(json!({ "type": "choice", "id": "disk_compress", "label": l.t("Compression", "Сжатие"), "value": want,
            "options": all.iter().map(|v| json!({ "value": v, "label": name(v) })).collect::<Vec<_>>() }));
        if let Some((all, free)) = space(at) {
            items.push(json!({ "type": "info", "label": l.t("Free", "Свободно"), "value": format!("{} {} {}", size(free), l.t("of", "из"), size(all)) }));
        }
        items.push(json!({ "type": "text", "text": l.t(
            "Holds for what is written from now on; files already there stay as they are. Games, video and pictures are packed already and hardly get smaller.",
            "Действует на то, что запишется дальше; уже лежащие файлы остаются как есть. Игры, видео и картинки и так сжаты, на них выигрыш небольшой.") }));
    }
    if let Some(is) = s.usb {
        items.push(json!({ "type": "header", "text": l.t("USB disks", "USB-диски") }));
        items.push(json!({ "type": "toggle", "id": "usb_check", "label": l.t("Check and mount when plugged in", "Проверять и открывать при подключении"), "value": cfg.usb_check,
            "hint": l.t("The system checks the whole file system first: long on a big hard disk. Off: open the disk from the file manager. SD cards are not touched by this",
                "Система сначала проверяет файловую систему: на большом жёстком диске это долго. Если выключено, диск открывается из файлового менеджера. SD-карт это не касается") }));
        if is != cfg.usb_check {
            items.push(json!({ "type": "text", "text": if is {
                l.t("The check is still on in the system: press Apply below.", "Сейчас в системе проверка ещё включена: нажмите «Применить» ниже.")
            } else {
                l.t("The check is still off in the system: press Apply below.", "Сейчас в системе проверка ещё выключена: нажмите «Применить» ниже.")
            } }));
        }
    }
    let here = Path::new(&program()).exists();
    items.push(json!({ "type": "header", "text": "" }));
    items.push(json!({ "type": "button", "id": "apply", "label": l.t("Put it in force", "Применить выбранное"), "text": l.t("Apply", "Применить"), "disabled": args.is_empty() || !here,
        "hint": match () {
            _ if !here => l.t("Its root part is not installed: the pad-shell installer adds it", "Не установлена часть с правами root: её ставит установщик pad-shell"),
            _ if args.is_empty() => l.t("Nothing is changed", "Изменений нет"),
            _ => l.t("Asks for the password", "Спросит пароль"),
        } }));
    if here && (Path::new(CONF).exists() || Path::new(UNIT).exists() || s.usb == Some(false)) {
        items.push(json!({ "type": "button", "id": "reset", "label": l.t("As the system had it", "Вернуть, как было в системе"), "text": l.t("Reset", "Вернуть"), "danger": true }));
    }
    json!({ "title": l.t("Memory and disk", "Память и диск"), "items": items })
}

/// All and free, bytes.
fn space(at: &str) -> Option<(u64, u64)> {
    let c = std::ffi::CString::new(at).ok()?;
    let mut v: libc::statvfs = unsafe { std::mem::zeroed() };
    (unsafe { libc::statvfs(c.as_ptr(), &mut v) } == 0).then(|| (v.f_blocks as u64 * v.f_frsize as u64, v.f_bavail as u64 * v.f_frsize as u64))
}

pub fn set(l: &Lang, id: &str, v: &Value) -> Value {
    let on = v.as_bool();
    let v = v.as_str().unwrap_or_default();
    let done = match id {
        "zram_size" => v.parse::<i64>().map_err(anyhow::Error::from).and_then(|n| config::set(id, toml_edit::value(n))),
        "zram_algo" | "disk_compress" => config::set(id, toml_edit::value(v)),
        "usb_check" if on.is_some() => config::set(id, toml_edit::value(on == Some(true))),
        _ => return json!({}),
    };
    match done {
        Ok(()) => page(l),
        Err(e) => json!({ "error": format!("{e:#}") }),
    }
}

pub fn press(l: &Lang, id: &str) -> Value {
    if !matches!(id, "apply" | "reset") {
        return json!({});
    }
    // On its own: this process ends with the answer, the password takes time.
    let me = std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "pad-shell".into());
    let (ok, e) = crate::lenta_net::act("systemd-run", &["--user", "--collect", "--quiet", &me, "storage", id], 5);
    if ok { json!({}) } else { json!({ "error": format!("{}: {e}", l.t("Not started", "Не запустилось")) }) }
}

/// `pad-shell storage apply|reset`: ask the root program, then say how it went.
pub async fn run(what: &str) -> Result<()> {
    let args = match what {
        "reset" => vec!["reset".to_owned()],
        "apply" => {
            let (_, _, a) = wanted(&Config::load(), &state());
            if a.is_empty() {
                return Ok(());
            }
            std::iter::once("apply".to_owned()).chain(a).collect()
        }
        _ => anyhow::bail!("storage apply|reset"),
    };
    let out = std::process::Command::new("pkexec").arg(program()).args(&args).output()?;
    let (said, bad) = (String::from_utf8_lossy(&out.stdout).trim().to_owned(), String::from_utf8_lossy(&out.stderr).trim().to_owned());
    let words = match out.status.code() {
        Some(0) => {
            if what == "reset" {
                for k in ["zram_size", "zram_algo", "disk_compress"] {
                    config::set(k, toml_edit::Item::None)?;
                }
                // As the system had it: checked.
                if state().usb.is_some() {
                    config::set("usb_check", toml_edit::value(true))?;
                }
            }
            if said == "later" { "Память и диск: сжатая память изменится после перезагрузки".to_owned() } else { "Память и диск: готово".to_owned() }
        }
        // Dismissed, or not allowed.
        Some(126 | 127) => "Память и диск: пароль не введён, всё осталось как было".to_owned(),
        _ => {
            log::warn!("storage: {bad}");
            format!("Память и диск: не получилось. {}", crate::polkit::plain(&bad, 160))
        }
    };
    println!("{words}");
    crate::hypr::Hypr::new().note(&words).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_the_kernel_says() {
        assert_eq!(algorithm("lzo lz4 [zstd] 842").as_deref(), Some("zstd"));
        assert_eq!((percent(15586, 15587), percent(7793, 15587), percent(5000, 15587)), (100, 50, 32));
        let m = "43 1 0:37 /@ / rw,noatime shared:1 - btrfs /dev/n rw,compress=zstd:1,ssd\n44 43 0:3 /h /home rw - btrfs /dev/n rw,ssd";
        assert_eq!(btrfs(m), Some(("/", "zstd:1".into())));
        assert_eq!(btrfs(m.lines().nth(1).unwrap()), Some(("/home", "no".into())));
        assert_eq!(btrfs("43 1 0:37 / / rw - ext4 /dev/n rw"), None);
        assert_eq!(asked("[zram0]\nzram-size = ram * 150 / 100\ncompression-algorithm = lz4\n"), Some((150, "lz4".into())));
        assert_eq!(asked("[zram0]\nzram-size = 0\n"), Some((0, "zstd".into())));
        assert_eq!(asked(""), None);
    }

    #[test]
    fn only_what_changed_is_asked() {
        let s = State { live: (100, "zstd".into()), zram: Some((100, "zstd".into())), disk: Some(("/", "zstd:1".into())), usb: None };
        let mut cfg = Config::default();
        assert!(wanted(&cfg, &s).2.is_empty());
        cfg.zram_algo = Some("lz4".into());
        assert_eq!(wanted(&cfg, &s).2, ["zram=100:lz4"]);
        cfg.zram_size = Some(0);
        cfg.disk_compress = Some("zstd:3".into());
        assert_eq!(wanted(&cfg, &s).2, ["zram=off", "compress=zstd:3"]);
        // Off already: the algorithm says nothing.
        let s = State { zram: Some((0, "zstd".into())), disk: None, ..s };
        assert!(wanted(&cfg, &s).2.is_empty());
        // Off unless asked for, where the system has it.
        assert_eq!(wanted(&cfg, &State { usb: Some(true), ..s }).2, ["usbcheck=off"]);
    }

    #[test]
    fn who_checks_usb_disks() {
        assert_eq!(usb_checked(false, None), None);
        assert_eq!(usb_checked(true, None), Some(true));
        assert_eq!(usb_checked(true, Some("# Written by pad-shell (x)\n")), Some(false));
        // Masked by the user's own: theirs.
        assert_eq!(usb_checked(true, Some("")), None);
    }
}

//! Wi-Fi (NetworkManager's nmcli) and Bluetooth (BlueZ's bluetoothctl)
//! pages of the shell's lenta module. Pages: `wifi`, `net:<ssid>`,
//! `bluetooth`, `bt:<mac>`.

use crate::lenta::Lang;
use serde_json::{Value, json};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Run a command for at most `secs`: (succeeded, stdout, last line of
/// stderr or stdout).
fn exec(cmd: &str, args: &[&str], secs: u64) -> (bool, String, String) {
    let child = Command::new(cmd)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .env("LC_ALL", "C.UTF-8")
        .spawn();
    let Ok(mut child) = child else { return (false, String::new(), format!("{cmd}: not found")) };
    // Read as it comes: a full pipe would stop the command.
    fn reader(p: Option<impl Read + Send + 'static>) -> std::thread::JoinHandle<String> {
        std::thread::spawn(move || {
            let mut s = Vec::new();
            if let Some(mut p) = p {
                let _ = p.read_to_end(&mut s);
            }
            String::from_utf8_lossy(&s).into_owned()
        })
    }
    let (o, e) = (reader(child.stdout.take()), reader(child.stderr.take()));
    let end = Instant::now() + Duration::from_secs(secs);
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let (out, err) = (o.join().unwrap_or_default(), e.join().unwrap_or_default());
    let Some(status) = status else { return (false, out, "no answer in time".into()) };
    let msg = if err.trim().is_empty() { &out } else { &err };
    let last = msg.trim().lines().last().unwrap_or_default().to_owned();
    (status.success(), out, last)
}

pub fn run(cmd: &str, args: &[&str]) -> String {
    let (ok, out, _) = exec(cmd, args, 8);
    if ok { out } else { String::new() }
}

pub fn act(cmd: &str, args: &[&str], secs: u64) -> (bool, String) {
    let (ok, _, msg) = exec(cmd, args, secs);
    (ok, msg)
}

pub fn have(cmd: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(cmd).is_file()))
}

/// An `nmcli -t` line: fields split on ':', with '\:' kept.
fn fields(line: &str) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut esc = false;
    for ch in line.chars() {
        if esc {
            out.last_mut().unwrap().push(ch);
            esc = false;
        } else if ch == '\\' {
            esc = true;
        } else if ch == ':' {
            out.push(String::new());
        } else {
            out.last_mut().unwrap().push(ch);
        }
    }
    out
}

// ---------------------------------------------------------------- Wi-Fi

pub fn wifi_on() -> bool {
    run("nmcli", &["-t", "radio", "wifi"]).trim() == "enabled"
}

pub struct Dev {
    pub dev: String,
    pub state: String,
    pub conn: String,
}

pub fn wifi_dev() -> Option<Dev> {
    run("nmcli", &["-t", "-f", "DEVICE,TYPE,STATE,CONNECTION", "dev"]).lines().find_map(|l| {
        let f = fields(l);
        (f.len() >= 4 && f[1] == "wifi").then(|| Dev { dev: f[0].clone(), state: f[2].clone(), conn: f[3].clone() })
    })
}

pub fn saved_wifi() -> Vec<String> {
    run("nmcli", &["-t", "-f", "NAME,TYPE", "con", "show"])
        .lines()
        .filter_map(|l| {
            let f = fields(l);
            (f.len() >= 2 && f[1] == "802-11-wireless").then(|| f[0].clone())
        })
        .collect()
}

#[derive(Clone)]
pub struct Net {
    pub active: bool,
    pub ssid: String,
    pub signal: i64,
    pub security: String,
    pub chan: String,
    pub freq: String,
}

pub fn networks() -> Vec<Net> {
    let mut nets: Vec<Net> = Vec::new();
    let out = run("nmcli", &["-t", "-f", "IN-USE,SSID,SIGNAL,SECURITY,CHAN,FREQ", "dev", "wifi", "list", "--rescan", "no"]);
    for l in out.lines() {
        let f = fields(l);
        if f.len() < 6 || f[1].is_empty() {
            continue;
        }
        let n = Net {
            active: f[0] == "*",
            ssid: f[1].clone(),
            signal: f[2].parse().unwrap_or(0),
            security: f[3].clone(),
            chan: f[4].clone(),
            freq: f[5].clone(),
        };
        // One line per name: the one in use, else the strongest.
        match nets.iter_mut().find(|o| o.ssid == n.ssid) {
            Some(o) if n.active || (!o.active && n.signal > o.signal) => *o = n,
            Some(_) => {}
            None => nets.push(n),
        }
    }
    nets.sort_by_key(|n| (!n.active, -n.signal));
    nets
}

fn ip_of(dev: &str) -> Option<String> {
    run("nmcli", &["-t", "-f", "IP4.ADDRESS", "dev", "show", dev])
        .lines()
        .find_map(|l| l.split_once(':').map(|(_, v)| v.split('/').next().unwrap_or_default().to_owned()))
        .filter(|s| !s.is_empty())
}

fn wifi_page(l: &Lang) -> Value {
    if !have("nmcli") {
        return json!({ "title": "Wi-Fi", "items": [{ "type": "text", "text": l.t(
            "NetworkManager (nmcli) isn't installed.", "NetworkManager (nmcli) не установлен.") }] });
    }
    let on = wifi_on();
    let mut items = vec![json!({ "type": "toggle", "id": "wifi", "label": "Wi-Fi", "value": on })];
    let dev = wifi_dev();
    if on {
        let saved = saved_wifi();
        let nets = networks();
        if let Some(d) = dev.as_ref().filter(|d| d.state == "connected") {
            items.push(json!({ "type": "info", "label": l.t("Connected to", "Подключено к"), "value": d.conn }));
            if let Some(ip) = ip_of(&d.dev) {
                items.push(json!({ "type": "info", "label": "IP", "value": ip }));
            }
        }
        items.push(json!({ "type": "header", "text": l.t("Networks", "Сети") }));
        if nets.is_empty() {
            items.push(json!({ "type": "text", "text": l.t("No networks found yet.", "Сетей пока не найдено.") }));
        }
        for n in &nets {
            let state = if n.active {
                l.t("Connected", "Подключено")
            } else if saved.contains(&n.ssid) {
                l.t("Saved", "Сохранена")
            } else if !n.security.is_empty() {
                l.t("Secured", "Защищена")
            } else {
                l.t("Open", "Открытая")
            };
            items.push(json!({ "type": "link", "page": format!("net:{}", n.ssid), "label": n.ssid,
                               "value": format!("{state} · {}%", n.signal) }));
        }
        items.push(json!({ "type": "button", "id": "rescan", "label": l.t("Look for networks", "Искать сети"),
                           "text": l.t("Search", "Искать") }));
    }
    items.push(json!({ "type": "header", "text": l.t("Adapter", "Адаптер") }));
    if let Some(d) = &dev {
        items.push(json!({ "type": "info", "label": l.t("Device", "Устройство"), "value": d.dev }));
    }
    items.push(json!({ "type": "button", "id": "wifi_restart", "label": l.t("Reconnect the adapter", "Переподключить адаптер"),
                       "hint": l.t("Turns Wi-Fi off and on again", "Выключает и снова включает Wi-Fi"),
                       "text": l.t("Reconnect", "Переподключить"), "danger": true }));
    json!({ "title": "Wi-Fi", "items": items, "refresh": 5000 })
}

fn net_page(l: &Lang, ssid: &str) -> Value {
    let nets = networks();
    let n = nets.iter().find(|n| n.ssid == ssid);
    let saved = saved_wifi().iter().any(|s| s == ssid);
    let mut items = Vec::new();
    match n {
        Some(n) => {
            items.push(json!({ "type": "info", "label": l.t("Signal", "Сигнал"), "value": format!("{}%", n.signal) }));
            let sec = if n.security.is_empty() { l.t("None", "Нет").to_owned() } else { n.security.clone() };
            items.push(json!({ "type": "info", "label": l.t("Security", "Защита"), "value": sec }));
            items.push(json!({ "type": "info", "label": l.t("Channel", "Канал"), "value": format!("{} · {}", n.chan, n.freq) }));
            if n.active
                && let Some(ip) = wifi_dev().and_then(|d| ip_of(&d.dev))
            {
                items.push(json!({ "type": "info", "label": "IP", "value": ip }));
            }
        }
        None => items.push(json!({ "type": "text", "text": l.t("The network isn't in reach now.", "Сеть сейчас не видна.") })),
    }
    items.push(json!({ "type": "header", "text": "" }));
    match n {
        Some(n) if n.active => items.push(json!({ "type": "button", "id": "disconnect",
            "label": l.t("Disconnect", "Отключиться"), "text": l.t("Disconnect", "Отключить") })),
        Some(n) if saved || n.security.is_empty() => items.push(json!({ "type": "button", "id": "connect",
            "label": l.t("Connect", "Подключиться"), "text": l.t("Connect", "Подключить") })),
        Some(_) => items.push(json!({ "type": "input", "id": "password", "label": l.t("Password", "Пароль"),
            "value": "", "secret": true, "hint": l.t("Type it to connect", "Введите, чтобы подключиться") })),
        None => {}
    }
    if saved {
        items.push(json!({ "type": "button", "id": "forget", "label": l.t("Forget this network", "Забыть сеть"),
                           "text": l.t("Forget", "Забыть"), "danger": true }));
    }
    json!({ "title": ssid, "items": items, "refresh": 5000 })
}

fn wifi_connect(l: &Lang, ssid: &str, password: Option<&str>) -> Value {
    let saved = saved_wifi().iter().any(|s| s == ssid);
    let (ok, msg) = if saved {
        act("nmcli", &["--wait", "15", "con", "up", "id", ssid], 18)
    } else if let Some(p) = password {
        act("nmcli", &["--wait", "15", "dev", "wifi", "connect", ssid, "password", p], 18)
    } else {
        act("nmcli", &["--wait", "15", "dev", "wifi", "connect", ssid], 18)
    };
    if ok {
        json!({ "toast": format!("{}{ssid}", l.t("Connected to ", "Подключено к ")), "back": true })
    } else {
        if !saved && password.is_some() {
            // NetworkManager keeps what it tried: with a wrong password the
            // network would count as saved and never ask again.
            act("nmcli", &["con", "delete", "id", ssid], 10);
        }
        let msg = if msg.contains("security.psk") {
            l.t("A password is 8 characters or longer", "Пароль — от 8 символов").to_owned()
        } else if msg.contains("Secrets were required") {
            l.t("The password didn't fit", "Пароль не подошёл").to_owned()
        } else if msg.is_empty() {
            l.t("Couldn't connect", "Не удалось подключиться").to_owned()
        } else {
            msg
        };
        json!({ "error": msg })
    }
}

// ---------------------------------------------------------------- Bluetooth

/// Is BlueZ there to be asked? Without it (no adapter, or turned off)
/// bluetoothctl says nothing and waits for it for ever.
fn bluez() -> bool {
    let bus = "org.freedesktop.DBus";
    let a = run("busctl", &["--system", "call", bus, "/org/freedesktop/DBus", bus, "NameHasOwner", "s", "org.bluez"]);
    a.trim() != "b false"
}

fn bt(args: &[&str]) -> String {
    if !bluez() {
        return String::new();
    }
    run("bluetoothctl", args)
}

pub fn bt_powered() -> bool {
    bt(&["show"]).contains("Powered: yes")
}

fn bt_blocked() -> bool {
    run("rfkill", &["list", "bluetooth"]).lines().any(|l| l.trim() == "Soft blocked: yes" || l.trim() == "Hard blocked: yes")
}

pub fn bt_list(kind: Option<&str>) -> Vec<(String, String)> {
    let mut args = vec!["devices"];
    args.extend(kind);
    bt(&args)
        .lines()
        .filter_map(|l| {
            let mut p = l.splitn(3, ' ');
            (p.next()? == "Device").then_some(())?;
            let mac = p.next()?.to_owned();
            let name = p.next().unwrap_or(&mac).to_owned();
            Some((mac, name))
        })
        .collect()
}

pub fn bt_info(mac: &str) -> Vec<(String, String)> {
    bt(&["info", mac])
        .lines()
        .filter_map(|l| l.trim().split_once(": ").map(|(k, v)| (k.to_owned(), v.to_owned())))
        .collect()
}

pub fn get<'a>(info: &'a [(String, String)], k: &str) -> Option<&'a str> {
    info.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str())
}

pub fn battery(info: &[(String, String)]) -> Option<String> {
    // "0x50 (80)"
    let b = get(info, "Battery Percentage")?;
    Some(format!("{}%", b.rsplit('(').next()?.trim_end_matches(')')))
}

fn scan_pid_file() -> PathBuf {
    std::env::var_os("LENTA_MODULE_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".cache/pad-shell"))
        .join("bt-scan.pid")
}

fn scan_pid() -> Option<i32> {
    let pid: i32 = std::fs::read_to_string(scan_pid_file()).ok()?.trim().parse().ok()?;
    (unsafe { libc::kill(pid, 0) } == 0).then_some(pid)
}

fn bt_page(l: &Lang) -> Value {
    if !have("bluetoothctl") {
        return json!({ "title": "Bluetooth", "items": [{ "type": "text", "text": l.t(
            "BlueZ (bluetoothctl) isn't installed.", "BlueZ (bluetoothctl) не установлен.") }] });
    }
    let on = bt_powered();
    let mut items = vec![json!({ "type": "toggle", "id": "bt", "label": "Bluetooth", "value": on })];
    if on {
        let paired = bt_list(Some("Paired"));
        items.push(json!({ "type": "header", "text": l.t("My devices", "Мои устройства") }));
        if paired.is_empty() {
            items.push(json!({ "type": "text", "text": l.t("Nothing paired yet.", "Пока ничего не сопряжено.") }));
        }
        for (mac, name) in &paired {
            let info = bt_info(mac);
            let mut state = if get(&info, "Connected") == Some("yes") {
                l.t("Connected", "Подключено").to_owned()
            } else {
                l.t("Not connected", "Не подключено").to_owned()
            };
            if let Some(b) = battery(&info) {
                state += &format!(" · {b}");
            }
            items.push(json!({ "type": "link", "page": format!("bt:{mac}"),
                               "label": get(&info, "Alias").unwrap_or(name), "value": state }));
        }
        let mut near: Vec<_> = bt_list(None).into_iter().filter(|(m, _)| !paired.iter().any(|(p, _)| p == m)).collect();
        // Those with a name first: a bare address says little.
        near.sort_by_key(|(m, n)| n.replace(':', "-") == m.replace(':', "-"));
        items.push(json!({ "type": "header", "text": l.t("Nearby", "Рядом") }));
        if near.is_empty() {
            items.push(json!({ "type": "text", "text": l.t("Search to find devices.", "Нажмите «Искать», чтобы найти устройства.") }));
        }
        for (mac, name) in near.iter().take(20) {
            items.push(json!({ "type": "link", "page": format!("bt:{mac}"), "label": name, "value": mac }));
        }
        if scan_pid().is_some() {
            items.push(json!({ "type": "button", "id": "scan_stop", "label": l.t("Searching…", "Идёт поиск…"),
                               "text": l.t("Stop", "Остановить") }));
        } else {
            items.push(json!({ "type": "button", "id": "scan", "label": l.t("Look for devices", "Искать устройства"),
                               "text": l.t("Search", "Искать") }));
        }
    } else if bt_blocked() {
        items.push(json!({ "type": "text", "text": l.t("Bluetooth is blocked (rfkill).", "Bluetooth заблокирован (rfkill).") }));
    }
    items.push(json!({ "type": "header", "text": l.t("Adapter", "Адаптер") }));
    if let Some(a) = bt(&["show"]).lines().find_map(|l| l.trim().strip_prefix("Alias: ").map(str::to_owned)) {
        items.push(json!({ "type": "info", "label": l.t("Name", "Имя"), "value": a }));
    }
    items.push(json!({ "type": "button", "id": "bt_restart", "label": l.t("Reconnect the adapter", "Переподключить адаптер"),
                       "hint": l.t("Turns Bluetooth off and on again", "Выключает и снова включает Bluetooth"),
                       "text": l.t("Reconnect", "Переподключить"), "danger": true }));
    json!({ "title": "Bluetooth", "items": items, "refresh": if scan_pid().is_some() { 2000 } else { 5000 } })
}

fn dev_page(l: &Lang, mac: &str) -> Value {
    let info = bt_info(mac);
    let name = get(&info, "Alias").or(get(&info, "Name")).unwrap_or(mac).to_owned();
    let mut items = vec![json!({ "type": "info", "label": l.t("Address", "Адрес"), "value": mac })];
    if let Some(icon) = get(&info, "Icon") {
        let kind = match icon {
            "input-gaming" => l.t("Gamepad", "Геймпад"),
            "audio-headset" => l.t("Headset", "Гарнитура"),
            "audio-headphones" => l.t("Headphones", "Наушники"),
            "audio-card" => l.t("Speaker", "Колонка"),
            "input-keyboard" => l.t("Keyboard", "Клавиатура"),
            "input-mouse" => l.t("Mouse", "Мышь"),
            "phone" => l.t("Phone", "Телефон"),
            "computer" => l.t("Computer", "Компьютер"),
            other => other,
        };
        items.push(json!({ "type": "info", "label": l.t("Kind", "Тип"), "value": kind }));
    }
    if let Some(b) = battery(&info) {
        items.push(json!({ "type": "info", "label": l.t("Battery", "Заряд"), "value": b }));
    }
    let paired = get(&info, "Paired") == Some("yes");
    let connected = get(&info, "Connected") == Some("yes");
    let state = if connected {
        l.t("Connected", "Подключено")
    } else if paired {
        l.t("Paired", "Сопряжено")
    } else {
        l.t("Not paired", "Не сопряжено")
    };
    items.push(json!({ "type": "info", "label": l.t("State", "Состояние"), "value": state }));
    items.push(json!({ "type": "header", "text": "" }));
    if connected {
        items.push(json!({ "type": "button", "id": "bt_disconnect", "label": l.t("Disconnect", "Отключить"), "text": l.t("Disconnect", "Отключить") }));
    } else if paired {
        items.push(json!({ "type": "button", "id": "bt_connect", "label": l.t("Connect", "Подключить"), "text": l.t("Connect", "Подключить") }));
    } else {
        items.push(json!({ "type": "button", "id": "bt_pair", "label": l.t("Pair and connect", "Сопрячь и подключить"),
                           "hint": l.t("Put the device in pairing mode first", "Сначала включите на устройстве режим сопряжения"),
                           "text": l.t("Pair", "Сопрячь") }));
    }
    if paired {
        items.push(json!({ "type": "button", "id": "bt_forget", "label": l.t("Forget this device", "Забыть устройство"),
                           "text": l.t("Forget", "Забыть"), "danger": true }));
    }
    json!({ "title": name, "items": items, "refresh": 4000 })
}

fn scan_start() -> Value {
    crate::btagent::open();
    use std::os::unix::process::CommandExt;
    let child = Command::new("bluetoothctl")
        .args(["--timeout", "30", "scan", "on"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        // Not tied to this answer: lenta is done with us long before.
        .process_group(0)
        .spawn();
    match child {
        Ok(c) => {
            let f = scan_pid_file();
            if let Some(d) = f.parent() {
                let _ = std::fs::create_dir_all(d);
            }
            let _ = std::fs::write(f, c.id().to_string());
            json!({})
        }
        Err(e) => json!({ "error": e.to_string() }),
    }
}

fn scan_stop() -> Value {
    if let Some(pid) = scan_pid() {
        unsafe { libc::kill(pid, libc::SIGTERM) };
    }
    let _ = std::fs::remove_file(scan_pid_file());
    json!({})
}

// ---------------------------------------------------------------- answers

/// The panel's values: what Wi-Fi is on, whether Bluetooth is.
pub fn nav_values(l: &Lang) -> (String, String) {
    let wifi = if have("nmcli") && wifi_on() {
        match wifi_dev() {
            Some(d) if d.state == "connected" => d.conn,
            _ => l.t("On", "Вкл").to_owned(),
        }
    } else {
        l.t("Off", "Выкл").to_owned()
    };
    let bt = if have("bluetoothctl") && bt_powered() { l.t("On", "Вкл") } else { l.t("Off", "Выкл") };
    (wifi, bt.to_owned())
}

/// A page of ours, or None.
pub fn page(l: &Lang, name: &str) -> Option<Value> {
    Some(if let Some(ssid) = name.strip_prefix("net:") {
        net_page(l, ssid)
    } else if let Some(mac) = name.strip_prefix("bt:") {
        dev_page(l, mac)
    } else if name == "wifi" {
        wifi_page(l)
    } else if name == "bluetooth" {
        bt_page(l)
    } else {
        return None;
    })
}

/// A setting changed on one of our pages, or None if it isn't ours.
pub fn set(l: &Lang, page: &str, id: &str, v: &Value) -> Option<Value> {
    Some(match id {
        "wifi" => {
            let (ok, msg) = act("nmcli", &["radio", "wifi", if v.as_bool() == Some(true) { "on" } else { "off" }], 15);
            if ok { json!({}) } else { json!({ "error": msg }) }
        }
        "bt" => {
            let on = v.as_bool() == Some(true);
            if on && bt_blocked() {
                act("rfkill", &["unblock", "bluetooth"], 5);
                std::thread::sleep(Duration::from_millis(500));
            }
            let (ok, msg) = act("bluetoothctl", &["power", if on { "on" } else { "off" }], 10);
            if ok { json!({}) } else { json!({ "error": msg }) }
        }
        "password" => wifi_connect(l, page.strip_prefix("net:")?, Some(v.as_str().unwrap_or_default())),
        _ => return None,
    })
}

/// A button pressed on one of our pages, or None if it isn't ours.
pub fn press(l: &Lang, page: &str, id: &str) -> Option<Value> {
    let mac = page.strip_prefix("bt:").unwrap_or_default();
    Some(match id {
        "rescan" => {
            act("nmcli", &["dev", "wifi", "rescan"], 15);
            json!({ "toast": l.t("Looking for networks…", "Ищем сети…") })
        }
        "wifi_restart" => {
            act("nmcli", &["radio", "wifi", "off"], 10);
            std::thread::sleep(Duration::from_secs(1));
            act("nmcli", &["radio", "wifi", "on"], 10);
            json!({ "toast": l.t("Wi-Fi reconnected", "Wi-Fi переподключён") })
        }
        "connect" => wifi_connect(l, page.strip_prefix("net:")?, None),
        "disconnect" => {
            let (ok, msg) = match wifi_dev() {
                Some(d) => act("nmcli", &["dev", "disconnect", &d.dev], 15),
                None => (false, String::new()),
            };
            if ok { json!({ "back": true }) } else { json!({ "error": msg }) }
        }
        "forget" => {
            let (ok, msg) = act("nmcli", &["con", "delete", "id", page.strip_prefix("net:")?], 15);
            if ok { json!({ "toast": l.t("Forgotten", "Забыта"), "back": true }) } else { json!({ "error": msg }) }
        }
        "scan" => scan_start(),
        "scan_stop" => scan_stop(),
        "bt_restart" => {
            act("bluetoothctl", &["power", "off"], 10);
            std::thread::sleep(Duration::from_secs(1));
            act("bluetoothctl", &["power", "on"], 10);
            json!({ "toast": l.t("Bluetooth reconnected", "Bluetooth переподключён") })
        }
        "bt_connect" => {
            let (ok, msg) = act("bluetoothctl", &["--timeout", "12", "connect", mac], 15);
            if ok { json!({ "toast": l.t("Connected", "Подключено") }) } else { json!({ "error": msg }) }
        }
        "bt_disconnect" => {
            let (ok, msg) = act("bluetoothctl", &["disconnect", mac], 10);
            if ok { json!({}) } else { json!({ "error": msg }) }
        }
        "bt_pair" => {
            crate::btagent::open();
            let (ok, msg) = act("bluetoothctl", &["--timeout", "12", "pair", mac], 15);
            if ok {
                act("bluetoothctl", &["trust", mac], 5);
                act("bluetoothctl", &["--timeout", "8", "connect", mac], 10);
                json!({ "toast": l.t("Paired", "Сопряжено") })
            } else {
                json!({ "error": if msg.is_empty() { l.t("Couldn't pair", "Не удалось сопрячь").to_owned() } else { msg } })
            }
        }
        "bt_forget" => {
            let (ok, msg) = act("bluetoothctl", &["remove", mac], 10);
            if ok { json!({ "toast": l.t("Forgotten", "Забыто"), "back": true }) } else { json!({ "error": msg }) }
        }
        _ => return None,
    })
}

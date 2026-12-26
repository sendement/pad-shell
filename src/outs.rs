//! Sound outputs as people know them, and headphones that take the sound.
//!
//! A filter (a pipewire filter-chain, like CachyOS's speaker correction on
//! the ROG Ally) is a sink of its own that plays into the real one: the
//! filter is "Динамики", the real one "Динамики без обработки". The filter
//! is for the speakers and plays only into them (pipewire would move it to
//! Bluetooth headphones). Wired headphones are the real one's port: while
//! they are in, the sound goes to the real one; a new output (Bluetooth,
//! USB) takes the sound from the speakers; when they go, it comes back to
//! the filter.

use crate::lenta_net as net;
use crate::quick::Row;
use serde_json::Value;
use std::io::BufRead;
use std::time::Duration;

#[derive(Debug, Clone, Default, PartialEq)]
struct Port {
    name: String,
    text: String,
    kind: String,
    /// "available", "not available", "availability unknown".
    here: String,
}

#[derive(Debug, Clone, Default)]
struct Sink {
    index: u64,
    name: String,
    text: String,
    ports: Vec<Port>,
    port: Option<String>,
    /// A filter: its group, which its own playback shares.
    group: Option<String>,
    /// The sink a filter plays into, and its stream doing it.
    into: Option<u64>,
    stream: Option<u64>,
    /// The sink a filter is for: the one with the speakers.
    home: Option<u64>,
}

impl Sink {
    fn active(&self) -> Option<&Port> {
        self.ports.iter().find(|p| Some(&p.name) == self.port.as_ref())
    }
    fn phones(&self) -> Option<&Port> {
        self.ports.iter().find(|p| p.kind == "Headphones")
    }
    fn speaker(&self) -> Option<&Port> {
        self.ports.iter().find(|p| p.kind == "Speaker")
    }
}

fn sinks(all: &Value, inputs: &Value) -> Vec<Sink> {
    let s = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    let mut out: Vec<Sink> = all
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| {
            let p = &v["properties"];
            let virt = p["node.virtual"].as_str() == Some("true");
            Sink {
                index: v["index"].as_u64().unwrap_or(u64::MAX),
                name: s(&v["name"]),
                text: s(&v["description"]),
                ports: v["ports"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|p| Port { name: s(&p["name"]), text: s(&p["description"]), kind: s(&p["type"]), here: s(&p["availability"]) })
                    .collect(),
                port: v["active_port"].as_str().map(str::to_owned),
                group: p["node.group"].as_str().filter(|g| virt && g.starts_with("filter-chain")).map(str::to_owned),
                into: None,
                stream: None,
                home: None,
            }
        })
        .filter(|s| !s.name.is_empty())
        .collect();
    // A filter's playback is a stream of the same group, into a sink.
    let speakers = out.iter().find(|s| s.speaker().is_some()).map(|s| s.index);
    for i in 0..out.len() {
        let Some(g) = out[i].group.clone() else { continue };
        let stream = inputs.as_array().into_iter().flatten().find(|v| v["properties"]["node.group"].as_str() == Some(&g));
        out[i].into = stream.and_then(|v| v["sink"].as_u64());
        out[i].stream = stream.and_then(|v| v["index"].as_u64());
        out[i].home = speakers.or(out[i].into);
    }
    out
}

/// What pactl 17.0 writes in its JSON for any text beyond ASCII.
const LOST: &str = "(null)";

/// The sinks, by pactl.
pub fn listed() -> Value {
    let ask = |a: &[&str]| {
        let out = std::process::Command::new("pactl").args(a).env("LC_ALL", "C").stderr(std::process::Stdio::null()).output();
        out.map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
    };
    let text = ask(&["-f", "json", "list", "sinks"]);
    let mut all = serde_json::from_str(&text).unwrap_or_default();
    if text.contains(LOST) {
        found(&mut all, &ask(&["list", "sinks"]));
    }
    all
}

/// Puts back the texts lost in the JSON: the plain list has them whole.
fn found(all: &mut Value, plain: &str) {
    let lost = |v: &Value| v.as_str() == Some(LOST);
    for block in plain.split("Sink #").skip(1) {
        let index = block.lines().next().and_then(|l| l.trim().parse::<u64>().ok());
        let Some(sink) = all.as_array_mut().into_iter().flatten().find(|v| index.is_some() && v["index"].as_u64() == index) else { continue };
        let after = |start: &str| block.lines().find_map(|l| l.trim_start().strip_prefix(start));
        if lost(&sink["description"]) {
            sink["description"] = after("Description: ").unwrap_or_default().into();
        }
        for p in sink["ports"].as_array_mut().into_iter().flatten().filter(|p| lost(&p["description"])) {
            let line = after(&format!("{}: ", p["name"].as_str().unwrap_or_default())).unwrap_or_default();
            p["description"] = line.rsplit_once(" (type: ").map_or(line, |(text, _)| text).into();
        }
        for (key, v) in sink["properties"].as_object_mut().into_iter().flatten().filter(|(_, v)| lost(v)) {
            *v = after(&format!("{key} = ")).unwrap_or_default().trim_matches('"').into();
        }
    }
}

/// What a real sink is called: its port where it has a few ("Динамики",
/// "Наушники"), else its device.
fn plain(s: &Sink) -> String {
    match s.active() {
        Some(p) if s.ports.len() > 1 && !p.text.is_empty() => p.text.clone(),
        _ if !s.text.is_empty() => s.text.clone(),
        _ => s.name.clone(),
    }
}

fn rows_of(list: &[Sink], default: &str) -> Vec<Row> {
    let fed = |s: &Sink| list.iter().any(|f| f.home == Some(s.index));
    let mut rows: Vec<Row> = list
        .iter()
        .map(|s| {
            // The filter is for the speakers: through headphones it is not
            // "the" sound any more.
            let speakers = |r: &Sink| r.active().is_none_or(|p| p.kind != "Headphones");
            let (name, note) = match s.home.and_then(|i| list.iter().find(|r| r.index == i)) {
                Some(real) if speakers(real) => (plain(real), "с обработкой".to_owned()),
                Some(real) => (format!("{} с обработкой", plain(real)), String::new()),
                None if fed(s) && speakers(s) => (format!("{} без обработки", plain(s)), String::new()),
                None => (plain(s), if plain(s) == s.text { String::new() } else { s.text.clone() }),
            };
            Row { on: s.name == default, id: s.name.clone(), name, note, ready: true, ..Default::default() }
        })
        .collect();
    // Two of a name: the device tells them apart.
    for i in 0..rows.len() {
        if rows.iter().filter(|r| r.name == rows[i].name).count() > 1 && !rows[i].note.is_empty() {
            rows[i].name = format!("{} ({})", rows[i].name, rows[i].note);
        }
    }
    rows.sort_by_key(|r| r.name.clone());
    rows
}

fn read() -> (Vec<Sink>, String) {
    let inputs = serde_json::from_str(&net::run("pactl", &["-f", "json", "list", "sink-inputs"])).unwrap_or_default();
    let list = sinks(&listed(), &inputs);
    (list, net::run("pactl", &["get-default-sink"]).trim().to_owned())
}

/// The outputs for the panel.
pub fn rows() -> Vec<Row> {
    let (list, default) = read();
    rows_of(&list, &default)
}

/// What to do now that headphones are in or out.
#[derive(Debug, PartialEq)]
enum Step {
    Port(String, String),
    Default(String),
    /// A filter's stream back to its sink.
    Move(u64, String),
}

/// As things were: wired headphones in, by sink; the outputs there were
/// (`None` before the first look).
#[derive(Default)]
struct Was {
    phones: std::collections::HashMap<String, bool>,
    sinks: Option<std::collections::HashSet<String>>,
}

fn steps(list: &[Sink], default: &str, was: &mut Was) -> Vec<Step> {
    let mut out = Vec::new();
    let filter = list.iter().find(|s| s.group.is_some() && s.home.is_some());
    let home = |f: &Sink| f.home.and_then(|i| list.iter().find(|r| r.index == i));
    if let Some(f) = filter
        && let Some(h) = home(f)
    {
        // The filter only into the speakers.
        if let Some(st) = f.stream
            && f.into != Some(h.index)
        {
            out.push(Step::Move(st, h.name.clone()));
        }
        // New outputs take the sound from the speakers; gone ones give it back.
        let now: std::collections::HashSet<String> =
            list.iter().filter(|s| s.group.is_none() && s.index != h.index).map(|s| s.name.clone()).collect();
        if let Some(before) = was.sinks.replace(now.clone()) {
            let mine = default == f.name || default == h.name;
            if let Some(new) = list.iter().find(|s| now.contains(&s.name) && !before.contains(&s.name)) {
                if mine {
                    out.push(Step::Default(new.name.clone()));
                }
            } else if before.iter().any(|b| !now.contains(b)) && !now.contains(default) && default != f.name {
                out.push(Step::Default(f.name.clone()));
            }
        }
    }
    for f in list.iter().filter(|s| s.group.is_some()) {
        let Some(real) = home(f) else { continue };
        let Some(phones) = real.phones() else { continue };
        let now = phones.here == "available";
        let before = was.phones.insert(real.name.clone(), now).unwrap_or(false);
        if now == before {
            continue;
        }
        let on = real.active().map(|p| p.name.as_str());
        if now {
            if on != Some(&phones.name) {
                out.push(Step::Port(real.name.clone(), phones.name.clone()));
            }
            if default == f.name {
                out.push(Step::Default(real.name.clone()));
            }
        } else {
            if let Some(sp) = real.speaker()
                && on != Some(&sp.name)
            {
                out.push(Step::Port(real.name.clone(), sp.name.clone()));
            }
            if default == real.name {
                out.push(Step::Default(f.name.clone()));
            }
        }
    }
    out
}

/// Follows headphones going in and out, for good (a thread).
pub fn spawn() {
    let r = std::thread::Builder::new().name("outputs".into()).spawn(|| {
        let mut was = Was::default();
        loop {
            follow(&mut was);
            std::thread::sleep(Duration::from_secs(5));
        }
    });
    if let Err(e) = r {
        log::warn!("outputs: {e}");
    }
}

fn follow(was: &mut Was) {
    let look = |was: &mut Was| {
        let (list, default) = read();
        for s in steps(&list, &default, was) {
            log::info!("outputs: {s:?}");
            let (ok, e) = match &s {
                Step::Port(sink, port) => net::act("pactl", &["set-sink-port", sink, port], 3),
                Step::Default(sink) => net::act("pactl", &["set-default-sink", sink], 3),
                Step::Move(stream, sink) => net::act("pactl", &["move-sink-input", &stream.to_string(), sink], 3),
            };
            if !ok {
                log::warn!("outputs: {s:?}: {e}");
            }
        }
    };
    look(was);
    let child = std::process::Command::new("pactl").arg("subscribe").stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn();
    let Ok(mut child) = child else { return };
    let (tx, rx) = std::sync::mpsc::channel();
    let out = child.stdout.take().expect("piped");
    std::thread::spawn(move || {
        for l in std::io::BufReader::new(out).lines().map_while(Result::ok) {
            if l.contains(" sink #") || l.contains("server") {
                crate::osd::heard();
            }
            // "Event 'change' on card #53", "… on sink #61"; not streams.
            if (l.contains(" card ") || l.contains(" sink #") || l.contains("server")) && tx.send(()).is_err() {
                break;
            }
        }
    });
    while rx.recv().is_ok() {
        // A plug brings a few at once.
        while rx.recv_timeout(Duration::from_millis(300)).is_ok() {}
        look(was);
    }
    let _ = child.kill();
    let _ = child.wait();
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ally(phones: &str, port: &str) -> (Value, Value) {
        with_bt(phones, port, true, 62)
    }

    fn with_bt(phones: &str, port: &str, bt: bool, filter_into: u64) -> (Value, Value) {
        let sinks = json!([
            { "index": 37, "name": "ROG Ally/X", "description": "ROG Ally/X", "ports": [],
              "properties": { "node.virtual": "true", "node.group": "filter-chain-2142-29" } },
            { "index": 62, "name": "alsa_output.pci-0000_64_00.6.analog-stereo", "description": "Ryzen HD Audio Controller Аналоговый стерео",
              "active_port": port, "properties": {},
              "ports": [
                { "name": "analog-output-speaker", "description": "Динамики", "type": "Speaker", "availability": "availability unknown" },
                { "name": "analog-output-headphones", "description": "Наушники", "type": "Headphones", "availability": phones } ] },
            { "index": 90, "name": "bluez_output.AA", "description": "AZ100", "ports": [], "properties": {} }
        ]);
        let mut sinks = sinks;
        if !bt {
            sinks.as_array_mut().unwrap().pop();
        }
        let inputs = json!([{ "index": 7, "sink": filter_into, "properties": { "node.group": "filter-chain-2142-29" } }, { "index": 8, "sink": 37, "properties": {} }]);
        (sinks, inputs)
    }

    #[test]
    fn names_pactl_lost_are_found() {
        let mut all = json!([{ "index": 63, "name": "alsa", "description": "(null)", "active_port": "analog-output-speaker",
            "ports": [{ "name": "analog-output-speaker", "description": "(null)", "type": "Speaker" }, { "name": "hp", "description": "Phones", "type": "Headphones" }],
            "properties": { "device.profile.description": "(null)", "node.nick": "ALC294" } }]);
        let plain = "Sink #6\n\tDescription: Не тот\nSink #63\n\tState: RUNNING\n\tDescription: Ryzen Аналоговый стерео\n\tPorts:\n\t\t\
            analog-output-speaker: Динамики (левый) (type: Speaker, priority: 10000)\n\t\thp: Phones (type: Headphones)\n\tProperties:\n\t\t\
            device.profile.description = \"Аналоговый стерео\"\n";
        found(&mut all, plain);
        assert_eq!(all[0]["description"], "Ryzen Аналоговый стерео");
        assert_eq!(all[0]["ports"][0]["description"], "Динамики (левый)");
        assert_eq!(all[0]["ports"][1]["description"], "Phones");
        assert_eq!(all[0]["properties"]["device.profile.description"], "Аналоговый стерео");
        assert_eq!(all[0]["properties"]["node.nick"], "ALC294");
    }

    #[test]
    fn names_people_know() {
        let (s, i) = ally("not available", "analog-output-speaker");
        let rows = rows_of(&sinks(&s, &i), "ROG Ally/X");
        let names: Vec<(&str, &str, bool)> = rows.iter().map(|r| (r.name.as_str(), r.note.as_str(), r.on)).collect();
        assert_eq!(
            names,
            [
                ("AZ100", "", false),
                ("Динамики", "с обработкой", true),
                ("Динамики без обработки", "", false)
            ]
        );
    }

    #[test]
    fn headphones_take_the_sound_and_give_it_back() {
        let mut was = Was::default();
        let (s, i) = ally("not available", "analog-output-speaker");
        assert!(steps(&sinks(&s, &i), "ROG Ally/X", &mut was).is_empty());
        let real = "alsa_output.pci-0000_64_00.6.analog-stereo";
        let (s, i) = ally("available", "analog-output-speaker");
        assert_eq!(
            steps(&sinks(&s, &i), "ROG Ally/X", &mut was),
            [Step::Port(real.into(), "analog-output-headphones".into()), Step::Default(real.into())]
        );
        // Nothing again while they stay in, whatever was chosen since.
        let (s, i) = ally("available", "analog-output-headphones");
        assert!(steps(&sinks(&s, &i), "bluez_output.AA", &mut was).is_empty());
        let names: Vec<String> = rows_of(&sinks(&s, &i), real).into_iter().map(|r| r.name).collect();
        assert_eq!(names, ["AZ100", "Наушники", "Наушники с обработкой"]);
        // Out: the speakers and their filter back.
        let (s, i) = ally("not available", "analog-output-headphones");
        assert_eq!(
            steps(&sinks(&s, &i), real, &mut was),
            [Step::Port(real.into(), "analog-output-speaker".into()), Step::Default("ROG Ally/X".into())]
        );
        // Out while another was chosen: that one stays.
        let (s, i) = ally("available", "analog-output-speaker");
        steps(&sinks(&s, &i), "ROG Ally/X", &mut was);
        let (s, i) = ally("not available", "analog-output-headphones");
        assert_eq!(steps(&sinks(&s, &i), "bluez_output.AA", &mut was), [Step::Port(real.into(), "analog-output-speaker".into())]);
    }

    #[test]
    fn bluetooth_takes_the_sound_the_filter_stays() {
        let mut was = Was::default();
        let real = "alsa_output.pci-0000_64_00.6.analog-stereo";
        let (s, i) = with_bt("not available", "analog-output-speaker", false, 62);
        assert!(steps(&sinks(&s, &i), "ROG Ally/X", &mut was).is_empty());
        // In: pipewire moved the filter onto them; it goes back, the sound to them.
        let (s, i) = with_bt("not available", "analog-output-speaker", true, 90);
        let list = sinks(&s, &i);
        assert_eq!(
            steps(&list, "ROG Ally/X", &mut was),
            [Step::Move(7, real.into()), Step::Default("bluez_output.AA".into())]
        );
        let names: Vec<String> = rows_of(&list, "ROG Ally/X").into_iter().map(|r| r.name).collect();
        assert_eq!(names, ["AZ100", "Динамики", "Динамики без обработки"]);
        // Out: pipewire fell back on the card; the filter is the sound again.
        let (s, i) = with_bt("not available", "analog-output-speaker", false, 62);
        assert_eq!(steps(&sinks(&s, &i), real, &mut was), [Step::Default("ROG Ally/X".into())]);
        // In while "without processing" was chosen by hand: the sound moves too;
        // while something else was chosen, it doesn't.
        let (s, i) = with_bt("not available", "analog-output-speaker", true, 62);
        assert_eq!(steps(&sinks(&s, &i), real, &mut was), [Step::Default("bluez_output.AA".into())]);
    }
}

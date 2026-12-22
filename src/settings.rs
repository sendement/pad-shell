//! The settings window's pages. They are the ones lenta shows (`lenta.rs`):
//! asked the same way, by running ourselves as `lenta-module`, so a setting
//! is written once and is in both places.

use crate::dummy::Look;
use crate::icons::Pic;
use crate::osk::Typed;
use crate::osk::vk::{CTRL, Special};
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq)]
pub enum Ask {
    Page(String),
    Set { page: String, id: String, value: Value },
    Press { page: String, id: String },
}

#[derive(Debug, Clone)]
pub struct Answer {
    pub page: String,
    /// To a change or a button, not a page just read.
    pub act: bool,
    /// Null: there was none.
    pub value: Value,
}

pub struct Pages {
    tx: Sender<Ask>,
}

impl Pages {
    pub fn new(tell: impl Fn(Answer) + Send + Sync + 'static) -> std::io::Result<Pages> {
        let (tx, rx) = channel::<Ask>();
        let tell = Arc::new(tell);
        std::thread::Builder::new().name("settings".into()).spawn(move || {
            while let Ok(first) = rx.recv() {
                let mut all = vec![first];
                all.extend(rx.try_iter());
                for ask in latest(all) {
                    if slow(&ask) {
                        let tell = tell.clone();
                        std::thread::spawn(move || tell(answer(ask)));
                    } else {
                        tell(answer(ask));
                    }
                }
            }
        })?;
        Ok(Pages { tx })
    }

    pub fn ask(&self, a: Ask) {
        let _ = self.tx.send(a);
    }
}

/// May take seconds (networks, pairing): the rest does not wait for it.
fn slow(a: &Ask) -> bool {
    let net = |p: &str| p == "wifi" || p == "bluetooth" || p.starts_with("net:") || p.starts_with("bt:");
    match a {
        Ask::Press { .. } => true,
        Ask::Page(p) => net(p) || p == "find" || p == crate::wall::PAGE,
        Ask::Set { page, .. } => net(page),
    }
}

/// Of a slider's many values, and of a page asked again and again, the last.
fn latest(all: Vec<Ask>) -> Vec<Ask> {
    let again = |a: &Ask, b: &Ask| match (a, b) {
        (Ask::Page(a), Ask::Page(b)) => a == b,
        (Ask::Set { page: p, id: i, .. }, Ask::Set { page, id, .. }) => p == page && i == id,
        _ => false,
    };
    (0..all.len()).filter(|&i| !all[i + 1..].iter().any(|b| again(&all[i], b))).map(|i| all[i].clone()).collect()
}

fn answer(a: Ask) -> Answer {
    let (page, act, req) = match a {
        Ask::Page(p) => (p.clone(), false, json!({ "op": "page", "page": p, "lang": "ru" })),
        Ask::Set { page, id, value } => {
            (page.clone(), true, json!({ "op": "set", "page": page, "id": id, "value": value, "lang": "ru" }))
        }
        Ask::Press { page, id } => (page.clone(), true, json!({ "op": "press", "page": page, "id": id, "lang": "ru" })),
    };
    let value = call(&req).unwrap_or_else(|e| {
        log::warn!("settings page {page}: {e}");
        Value::Null
    });
    Answer { page, act, value }
}

fn call(req: &Value) -> std::io::Result<Value> {
    // Ourselves, even if the file was replaced meanwhile.
    let mut c = Command::new("/proc/self/exe")
        .arg("lenta-module")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut i) = c.stdin.take() {
        writeln!(i, "{req}")?;
    }
    let out = c.wait_with_output()?;
    serde_json::from_slice(&out.stdout).map_err(std::io::Error::other)
}

/// A part of the window, from a page's `nav`.
#[derive(Debug, Clone, PartialEq)]
pub struct Part {
    pub page: String,
    pub label: String,
    pub value: String,
    /// The group it is listed under ("" for none).
    pub group: String,
}

pub fn parts(nav: &Value) -> Vec<Part> {
    let s = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    nav.as_array()
        .into_iter()
        .flatten()
        .map(|n| Part { page: s(&n["page"]), label: s(&n["label"]), value: s(&n["value"]), group: s(&n["group"]) })
        .collect()
}

#[derive(Debug, Clone, PartialEq)]
pub enum Kind {
    Header,
    Text,
    Info(String),
    Toggle(bool),
    Slider { v: f64, min: f64, max: f64, step: f64, unit: String },
    /// The value's words, and whether its options are shown under it.
    Choice { value: Value, words: String, options: Vec<(Value, String)>, open: bool },
    /// A choice as a row of tiles: value, name, a word under it.
    Tiles { value: String, options: Vec<(String, String, String)> },
    /// A choice as a grid of pictures.
    Pictures { value: String, options: Vec<Shot> },
    /// The monitors as they stand; the lines marked `for` another than the
    /// one chosen are left out.
    Screens { value: String, options: Vec<Screen> },
    /// A pad or a keyboard drawn: the place chosen, those held with it.
    Board { look: Look, value: String, with: Vec<String>, spots: Vec<Spot> },
    /// One of them, of the choice with this id.
    Opt { of: String, value: Value, on: bool },
    /// Text to type; dots instead of it.
    Input { value: String, secret: bool },
    Button { text: String, danger: bool },
    /// A chord, in words; pressed, it waits for another.
    Hotkey(String),
    Link { page: String, value: String },
    Progress(f32),
    /// Points on a graph, the bounds of both axes, their units, and a mark
    /// where things are now (on the first axis).
    Curve { points: Vec<[f64; 2]>, lo: [f64; 2], hi: [f64; 2], unit: [String; 2], now: Option<f64> },
    /// A notification: the label is its title, the hint its text; `more`:
    /// how many buttons are behind Y.
    Note { pic: Option<Pic>, when: String, fresh: bool, urgent: bool, more: usize, open: bool },
    /// A program in the tray; does it have a menu, is it unfolded?
    Item { pic: Option<Pic>, alert: bool, menu: bool, open: bool },
    /// A button or an entry of a menu under one of those: how deep, ticked
    /// or not, a submenu unfolded or not.
    Act { depth: u8, mark: Option<bool>, more: Option<bool> },
    /// A line between entries.
    Rule,
    /// What plays; a month; how something went lately (0..1, the newest last).
    Player(Box<crate::media::Player>),
    Month(crate::today::Month),
    Weather(Box<crate::weather::View>),
    /// A workspace with its windows in their places.
    Desk(crate::cards::Map),
    Graph { value: String, points: Vec<f32> },
    /// What a program said in its terminal.
    Log(Vec<String>),
}

/// A picture file to choose ("": none of them), its name, a word on it.
#[derive(Debug, Clone, PartialEq)]
pub struct Shot {
    pub path: String,
    pub name: String,
    pub note: String,
}

/// A monitor in the picture of them.
#[derive(Debug, Clone, PartialEq)]
pub struct Screen {
    pub id: String,
    pub name: String,
    pub note: String,
    /// Left, top, width, height, in mm.
    pub at: [f32; 4],
    pub off: bool,
}

/// A button in a picture of them: its value, its name, what it does now ("":
/// as it is), and the page it opens, if it is not to be chosen itself.
#[derive(Debug, Clone, PartialEq)]
pub struct Spot {
    pub id: String,
    pub name: String,
    pub now: String,
    pub page: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Line {
    /// Stays the same when the page is read again.
    pub key: String,
    pub label: String,
    pub hint: String,
    pub off: bool,
    pub kind: Kind,
}

impl Line {
    /// Can it be chosen?
    pub fn live(&self) -> bool {
        !self.off && !matches!(self.kind, Kind::Header | Kind::Text | Kind::Info(_) | Kind::Progress(_) | Kind::Rule | Kind::Graph { .. } | Kind::Log(_))
    }

    /// Is this key in it? (Its own, or one of its tiles'.)
    pub fn has(&self, key: &str) -> bool {
        match &self.kind {
            Kind::Tiles { options, .. } => self.tile(key).is_some_and(|v| options.iter().any(|o| o.0 == v)),
            Kind::Screens { options, .. } => self.tile(key).is_some_and(|v| options.iter().any(|o| o.id == v)),
            Kind::Pictures { options, .. } => self.tile(key).is_some_and(|v| options.iter().any(|o| o.path == v)),
            Kind::Board { .. } => self.spot(key).is_some(),
            _ => self.key == key,
        }
    }

    /// The button of a picture this key is of.
    pub fn spot(&self, key: &str) -> Option<&Spot> {
        let Kind::Board { spots, .. } = &self.kind else { return None };
        let v = self.tile(key)?;
        spots.iter().find(|s| s.id == v)
    }

    /// The tile's value in a key ("profile=fast").
    pub fn tile<'a>(&self, key: &'a str) -> Option<&'a str> {
        matches!(self.kind, Kind::Tiles { .. } | Kind::Pictures { .. } | Kind::Screens { .. } | Kind::Board { .. }).then(|| key.strip_prefix(self.key.as_str())?.strip_prefix('=')).flatten()
    }

    /// Where the pad lands on it: of tiles, the one in use.
    pub fn stop(&self) -> String {
        match &self.kind {
            Kind::Tiles { value, options } => {
                let v = options.iter().find(|o| o.0 == *value).or(options.first()).map_or("", |o| o.0.as_str());
                format!("{}={v}", self.key)
            }
            Kind::Screens { value, .. } => format!("{}={value}", self.key),
            Kind::Pictures { value, options } => {
                let v = options.iter().find(|o| o.path == *value).or(options.first()).map_or("", |o| o.path.as_str());
                format!("{}={v}", self.key)
            }
            Kind::Board { value, spots, .. } => {
                let of = |v: &str| crate::dummy::bare(v).to_owned();
                let v = spots.iter().find(|s| !value.is_empty() && of(&s.id) == of(value)).or(spots.first()).map_or("", |s| s.id.as_str());
                format!("{}={v}", self.key)
            }
            _ => self.key.clone(),
        }
    }
}

/// A page as lines. `set`: values chosen here that it may not know yet;
/// `open`: the choice whose options are shown.
pub fn lines(page: &Value, set: &[(String, Value)], open: Option<&str>) -> Vec<Line> {
    let s = |v: &Value| v.as_str().map(str::to_owned).unwrap_or_else(|| if v.is_null() { String::new() } else { v.to_string() });
    let mut out = Vec::new();
    let mut screen = None;
    for (n, i) in page["items"].as_array().into_iter().flatten().enumerate() {
        if let (Some(of), Some(now)) = (i["for"].as_str(), &screen)
            && of != now
        {
            continue;
        }
        // For those who cannot draw the picture it is in.
        if i["instead"] == true {
            continue;
        }
        let id = s(&i["id"]);
        let v = set.iter().rev().find(|x| x.0 == id).map_or(&i["value"], |x| &x.1);
        let f = |k: &str, or: f64| i[k].as_f64().unwrap_or(or);
        let mut key = if id.is_empty() { format!("#{n}") } else { id.clone() };
        let mut options = Vec::new();
        let kind = match i["type"].as_str().unwrap_or_default() {
            "header" => Kind::Header,
            "text" => Kind::Text,
            "info" => Kind::Info(s(v)),
            "toggle" => Kind::Toggle(v.as_bool().unwrap_or_default()),
            "slider" => Kind::Slider {
                v: v.as_f64().unwrap_or_default(),
                min: f("min", 0.0),
                max: f("max", 100.0),
                step: f("step", 1.0).max(1e-6),
                unit: s(&i["unit"]),
            },
            "choice" if i["look"] == "tiles" => Kind::Tiles {
                value: s(v),
                options: i["options"].as_array().into_iter().flatten().map(|o| (s(&o["value"]), s(&o["label"]), s(&o["note"]))).collect(),
            },
            "choice" if i["look"] == "pictures" => Kind::Pictures {
                value: s(v),
                options: i["options"].as_array().into_iter().flatten().map(|o| Shot { path: s(&o["value"]), name: s(&o["label"]), note: s(&o["note"]) }).collect(),
            },
            "board" => Kind::Board {
                look: match i["look"].as_str() {
                    Some("keys") => Look::Keys,
                    Some("grid") => Look::Grid(f("cols", 1.0).max(1.0) as usize, f("rows", 1.0).max(1.0) as usize),
                    _ => Look::Pad(crate::dummy::Style::named(i["style"].as_str().unwrap_or_default())),
                },
                value: s(v),
                with: i["with"].as_array().into_iter().flatten().map(s).collect(),
                spots: i["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|o| Spot { id: s(&o["value"]), name: s(&o["label"]), now: s(&o["now"]), page: s(&o["page"]) })
                    .collect(),
            },
            "screens" => {
                let options: Vec<Screen> = i["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|o| Screen {
                        id: s(&o["value"]),
                        name: s(&o["label"]),
                        note: s(&o["note"]),
                        at: std::array::from_fn(|k| o["box"][k].as_f64().unwrap_or(0.0) as f32),
                        off: o["off"] == true,
                    })
                    .collect();
                // The one chosen may be gone.
                let has = |v: &str| options.iter().any(|o| o.id == v);
                let value = [s(v), s(&i["value"])].into_iter().find(|v| has(v)).or(options.first().map(|o| o.id.clone())).unwrap_or_default();
                screen = Some(value.clone());
                Kind::Screens { value, options }
            }
            "choice" => {
                options = i["options"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(|o| if o.is_object() { (o["value"].clone(), s(&o["label"])) } else { (o.clone(), s(o)) })
                    .collect();
                let words = options.iter().find(|o| o.0 == *v).map_or_else(|| s(v), |o| o.1.clone());
                Kind::Choice { value: v.clone(), words, options: options.clone(), open: open == Some(id.as_str()) }
            }
            "hotkey" => Kind::Hotkey(s(v)),
            "input" => Kind::Input { value: s(v), secret: i["secret"] == true },
            "button" => Kind::Button { text: s(&i["text"]), danger: i["danger"] == true },
            "link" => {
                key = format!("link:{}", s(&i["page"]));
                Kind::Link { page: s(&i["page"]), value: s(v) }
            }
            "log" => Kind::Log(v.as_str().unwrap_or_default().lines().map(str::to_owned).collect()),
            "progress" => Kind::Progress(v.as_f64().unwrap_or_default() as f32),
            "curve" => {
                let pair = |x: &Value, or: [f64; 2]| [x[0].as_f64().unwrap_or(or[0]), x[1].as_f64().unwrap_or(or[1])];
                Kind::Curve {
                    points: v.as_array().into_iter().flatten().map(|p| pair(p, [0.0, 0.0])).collect(),
                    lo: pair(&i["min"], [0.0, 0.0]),
                    hi: pair(&i["max"], [100.0, 100.0]),
                    unit: [s(&i["unit"][0]), s(&i["unit"][1])],
                    now: i["now"].as_f64(),
                }
            }
            _ => continue,
        };
        let label = if matches!(kind, Kind::Header | Kind::Text) { s(&i["text"]) } else { s(&i["label"]) };
        out.push(Line { key, label, hint: s(&i["hint"]), off: i["disabled"] == true, kind });
        if open == Some(id.as_str()) && !id.is_empty() {
            out.extend(options.into_iter().map(|(o, label)| Line {
                key: format!("{id}={}", s(&o)),
                label,
                hint: String::new(),
                off: false,
                kind: Kind::Opt { of: id.clone(), on: o == *v, value: o },
            }));
        }
    }
    out
}

/// Text being typed on the shell's keyboard.
pub struct Edit {
    pub page: String,
    pub id: String,
    pub label: String,
    pub text: String,
    /// Characters before the caret.
    pub at: usize,
    pub secret: bool,
    /// Shown as it is, not as dots.
    pub peek: bool,
    /// The last character typed shows for a moment.
    pub fresh: Option<Instant>,
}

/// What a key did.
#[derive(Debug, PartialEq)]
pub enum Did {
    Typed,
    Enter,
    /// The clipboard's text is wanted.
    Paste,
}

pub const FRESH: Duration = Duration::from_millis(1200);

impl Edit {
    pub fn new(page: String, id: &str, label: &str, text: String, secret: bool) -> Edit {
        let at = text.chars().count();
        Edit { page, id: id.into(), label: label.into(), text, at, secret, peek: false, fresh: None }
    }

    pub fn insert(&mut self, t: &str) {
        let t: String = t.chars().filter(|c| !c.is_control()).collect();
        let i = self.byte(self.at);
        self.text.insert_str(i, &t);
        self.at += t.chars().count();
        self.fresh = Some(Instant::now());
    }

    pub fn typed(&mut self, t: Typed) -> Did {
        let all = self.text.chars().count();
        match t {
            Typed::Text(t, 0) => self.insert(&t),
            Typed::Text(t, CTRL) if t.eq_ignore_ascii_case("v") || t.eq_ignore_ascii_case("м") => return Did::Paste,
            Typed::Text(..) => {}
            Typed::Key(Special::Return, _) => return Did::Enter,
            Typed::Key(Special::BackSpace, _) => {
                if self.at > 0 {
                    let i = self.byte(self.at - 1);
                    self.text.remove(i);
                    self.at -= 1;
                }
                self.fresh = None;
            }
            Typed::Key(Special::Left, _) => self.at = self.at.saturating_sub(1),
            Typed::Key(Special::Right, _) => self.at = (self.at + 1).min(all),
            Typed::Key(Special::Up, _) => self.at = 0,
            Typed::Key(Special::Down, _) => self.at = all,
            Typed::Key(..) => {}
        }
        Did::Typed
    }

    fn byte(&self, n: usize) -> usize {
        self.text.char_indices().nth(n).map_or(self.text.len(), |c| c.0)
    }

    /// As it is shown.
    pub fn shown(&self) -> String {
        if !self.secret || self.peek {
            return self.text.clone();
        }
        let last = self.fresh.is_some_and(|t| t.elapsed() < FRESH).then(|| self.at.wrapping_sub(1));
        self.text.chars().enumerate().map(|(i, c)| if Some(i) == last { c } else { '•' }).collect()
    }
}

/// The value so many steps on, within the range and on a step.
pub fn step(v: f64, by: f64, min: f64, max: f64, step: f64) -> f64 {
    let n = ((v - min) / step).round() + by;
    let v = (min + n * step).clamp(min, max);
    (v * 1e6).round() / 1e6
}

/// "85%", "1.5×".
pub fn number(v: f64, unit: &str) -> String {
    let v = (v * 100.0).round() / 100.0;
    format!("{v}{unit}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> Value {
        json!({ "items": [
            { "type": "header", "text": "H" },
            { "type": "toggle", "id": "on", "label": "On", "value": false },
            { "type": "choice", "id": "m", "label": "Mode", "value": "b",
              "options": ["a", { "value": "b", "label": "Bee" }] },
            { "type": "link", "page": "net:x", "label": "x", "value": "Open" },
            { "type": "slider", "id": "z", "label": "Z", "value": 5, "min": 0, "max": 10, "disabled": true },
            { "type": "something new" },
        ] })
    }

    #[test]
    fn lines_of_a_page() {
        let l = lines(&page(), &[], None);
        assert_eq!(l.len(), 5);
        assert_eq!(l.iter().filter(|l| l.live()).map(|l| l.key.as_str()).collect::<Vec<_>>(), ["on", "m", "link:net:x"]);
        assert!(matches!(&l[2].kind, Kind::Choice { words, open: false, .. } if words == "Bee"));
    }

    #[test]
    fn options_under_an_open_choice_and_values_set_here() {
        let set = [("on".to_owned(), json!(true)), ("m".to_owned(), json!("a"))];
        let l = lines(&page(), &set, Some("m"));
        assert_eq!(l[1].kind, Kind::Toggle(true));
        assert_eq!(l[3].kind, Kind::Opt { of: "m".into(), value: json!("a"), on: true });
        assert_eq!(l[4].kind, Kind::Opt { of: "m".into(), value: json!("b"), on: false });
    }

    #[test]
    fn only_the_chosen_screens_lines() {
        let p = json!({ "items": [
            { "type": "screens", "id": "s", "value": "a", "options": [
                { "value": "a", "label": "A", "box": [0, 0, 150, 90] }, { "value": "b", "label": "B", "box": [162, 0, 810, 350] }] },
            { "type": "toggle", "id": "x", "label": "X", "for": "a" },
            { "type": "toggle", "id": "y", "label": "Y", "for": "b" },
            { "type": "toggle", "id": "z", "label": "Z" },
        ] });
        let keys = |set: &[(String, Value)]| lines(&p, set, None).iter().map(|l| l.key.clone()).collect::<Vec<_>>();
        assert_eq!(keys(&[]), ["s", "x", "z"]);
        assert_eq!(keys(&[("s".into(), json!("b"))]), ["s", "y", "z"]);
        assert_eq!(keys(&[("s".into(), json!("gone"))]), ["s", "x", "z"]);
        assert!(lines(&p, &[], None)[0].has("s=b"));
    }

    #[test]
    fn tiles() {
        let p = json!({ "items": [{ "type": "choice", "look": "tiles", "id": "p", "value": "b",
                                    "options": [{ "value": "a", "label": "A", "note": "1 W" }, { "value": "b", "label": "B" }] }] });
        let l = &lines(&p, &[], None)[0];
        assert_eq!(l.stop(), "p=b");
        assert!(l.has("p=a") && !l.has("p=c") && !l.has("p"));
        assert_eq!(lines(&p, &[("p".into(), json!("a"))], None)[0].stop(), "p=a");
    }

    #[test]
    fn only_the_last_value_is_sent() {
        let set = |v: i32| Ask::Set { page: "p".into(), id: "z".into(), value: json!(v) };
        let all = vec![set(1), Ask::Page("p".into()), set(2), set(3), Ask::Page("p".into())];
        assert_eq!(latest(all), vec![set(3), Ask::Page("p".into())]);
    }

    #[test]
    fn typing_into_a_field() {
        let mut e = Edit::new("net:x".into(), "password", "P", "пar".into(), true);
        let key = |k| Typed::Key(k, 0);
        e.typed(key(Special::Left));
        e.typed(Typed::Text("ы".into(), 0));
        assert_eq!((e.text.as_str(), e.at), ("пaыr", 3));
        assert_eq!(e.shown(), "••ы•");
        e.typed(key(Special::BackSpace));
        e.typed(key(Special::Up));
        e.typed(key(Special::BackSpace));
        assert_eq!((e.text.as_str(), e.at), ("пar", 0));
        assert_eq!(e.shown(), "•••");
        e.insert("1\n2");
        assert_eq!(e.text, "12пar");
        assert_eq!(e.typed(key(Special::Return)), Did::Enter);
        assert_eq!(e.typed(Typed::Text("v".into(), CTRL)), Did::Paste);
        assert_eq!(format!("{:?}", Typed::Text("hunter2".into(), 0)), "Typed");
    }

    #[test]
    fn steps_stay_in_range() {
        assert_eq!(step(100.0, 1.0, 70.0, 200.0, 5.0), 105.0);
        assert_eq!(step(199.0, 1.0, 70.0, 200.0, 5.0), 200.0);
        assert_eq!(step(70.0, -1.0, 70.0, 200.0, 5.0), 70.0);
        assert_eq!(number(0.30000001, "×"), "0.3×");
    }
}

//! The shell's sounds, the way lenta has them: Steam's own (steamui/sounds)
//! or a Decky AudioLoader pack installed in lenta, by default the one lenta
//! uses. A pack is a folder of Steam's sound names with a pack.json: `ignore`
//! silences sounds, `mappings` gives a sound several files to pick from;
//! anything else missing is Steam's. Sounds are decoded once and played from
//! memory on a thread of their own, which holds the audio device only while
//! something sounds.

use crate::config::Config;
use crate::lenta::Lang;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant, SystemTime};

pub const PAGE: &str = "sound";

/// What happened, as Steam names its sounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Sound {
    Navigate,
    Activate,
    /// Into something, and out of it.
    Into,
    Out,
    Tab,
    MenuIn,
    MenuOut,
    ToggleOn,
    ToggleOff,
    Up,
    Down,
    Show,
    Hide,
    Bad,
    /// A key of the on-screen keyboard: the same for every key.
    Key,
    Notice,
    Photo,
}

impl Sound {
    fn file(self) -> &'static str {
        match self {
            Sound::Navigate => "deck_ui_navigation.wav",
            Sound::Activate => "deck_ui_default_activation.wav",
            Sound::Into => "deck_ui_into_game_detail.wav",
            Sound::Out => "deck_ui_out_of_game_detail.wav",
            Sound::Tab => "deck_ui_tab_transition_01.wav",
            Sound::MenuIn => "deck_ui_side_menu_fly_in.wav",
            Sound::MenuOut => "deck_ui_side_menu_fly_out.wav",
            Sound::ToggleOn => "deck_ui_switch_toggle_on.wav",
            Sound::ToggleOff => "deck_ui_switch_toggle_off.wav",
            Sound::Up => "deck_ui_slider_up.wav",
            Sound::Down => "deck_ui_slider_down.wav",
            Sound::Show => "deck_ui_show_modal.wav",
            Sound::Hide => "deck_ui_hide_modal.wav",
            Sound::Bad => "confirmation_negative.wav",
            Sound::Key => "deck_ui_typing.wav",
            Sound::Notice => "deck_ui_toast.wav",
            Sound::Photo => "camera1.wav",
        }
    }
}

/// An installed pack.
#[derive(Clone, Debug, PartialEq)]
struct Pack {
    name: String,
    dir: PathBuf,
    ignore: Vec<String>,
    mappings: HashMap<String, Vec<String>>,
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

fn data_dir() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".local/share"))
}

fn lenta_config() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".config")).join("lenta/config.toml")
}

/// Steam's own sounds.
fn steam() -> Option<PathBuf> {
    let h = home();
    [data_dir().join("Steam"), h.join(".steam/steam"), h.join(".var/app/com.valvesoftware.Steam/.local/share/Steam")]
        .into_iter()
        .map(|r| r.join("steamui/sounds"))
        .find(|p| p.is_dir())
}

fn read_pack(dir: &Path) -> Option<Pack> {
    let v: Value = serde_json::from_slice(&std::fs::read(dir.join("pack.json")).ok()?).ok()?;
    // Menu music is not for this.
    if v["music"] == true {
        return None;
    }
    let names = |v: &Value| -> Vec<String> { v.as_array().into_iter().flatten().filter_map(|s| s.as_str().map(str::to_owned)).collect() };
    Some(Pack {
        name: v["name"].as_str().filter(|n| !n.is_empty())?.to_owned(),
        dir: dir.to_path_buf(),
        ignore: names(&v["ignore"]),
        mappings: v["mappings"].as_object().map(|m| m.iter().map(|(k, v)| (k.clone(), names(v))).collect()).unwrap_or_default(),
    })
}

/// Lenta's packs, and Decky's own on this machine.
fn packs() -> Vec<Pack> {
    let mut out: Vec<Pack> = Vec::new();
    for d in [data_dir().join("lenta/sounds"), home().join("homebrew/sounds")] {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            if let Some(p) = read_pack(&e.path())
                && !out.iter().any(|o| o.name == p.name)
            {
                out.push(p);
            }
        }
    }
    out.sort_by_key(|p| p.name.to_lowercase());
    out
}

/// The pack lenta plays ("": Steam's sounds).
fn lentas() -> String {
    let v = std::fs::read_to_string(lenta_config()).ok().and_then(|t| t.parse::<toml::Table>().ok());
    v.and_then(|t| t.get("sound_pack")?.as_str().map(str::to_owned)).unwrap_or_default()
}

/// The file a sound plays from (none: silent). A switch the pack leaves
/// silent clicks as the pack's own press does: a switch that makes no
/// sound feels as if it didn't switch.
fn resolve(pack: Option<&Pack>, steam: Option<&Path>, sound: Sound, pick: usize) -> Option<PathBuf> {
    let own = file_of(pack, steam, sound, pick);
    match sound {
        Sound::ToggleOn | Sound::ToggleOff if own.is_none() => file_of(pack, steam, Sound::Activate, pick),
        _ => own,
    }
}

fn file_of(pack: Option<&Pack>, steam: Option<&Path>, sound: Sound, pick: usize) -> Option<PathBuf> {
    let name = sound.file();
    if let Some(p) = pack {
        if let Some(m) = p.mappings.get(name).filter(|m| !m.is_empty()) {
            return Some(p.dir.join(&m[pick % m.len()]));
        }
        let own = p.dir.join(name);
        if own.is_file() {
            return Some(own);
        }
        if p.ignore.iter().any(|i| i == name) {
            return None;
        }
    }
    steam.map(|d| d.join(name)).filter(|f| f.is_file())
}

// ---------------------------------------------------------------- playing

static TO: OnceLock<Sender<(Sound, Instant)>> = OnceLock::new();

/// Play it, if sounds are on. From any thread, at once.
pub fn play(s: Sound) {
    // Not from the tests.
    if cfg!(test) {
        return;
    }
    let tx = TO.get_or_init(|| {
        let (tx, rx) = channel();
        let _ = std::thread::Builder::new().name("sfx".into()).spawn(move || run(rx));
        tx
    });
    let _ = tx.send((s, Instant::now()));
}

/// Nothing sounds for this long: the device is let go, so it can sleep.
const IDLE: Duration = Duration::from_secs(5);
/// Too late to mean anything.
const LATE: Duration = Duration::from_millis(400);
/// The same one again this soon is one sound.
const AGAIN: Duration = Duration::from_millis(40);

/// The settings, read again when either file changes.
struct Set {
    at: [Option<SystemTime>; 2],
    cfg: Config,
    pack: Option<Pack>,
    steam: Option<PathBuf>,
}

fn times() -> [Option<SystemTime>; 2] {
    [crate::config::path(), lenta_config()].map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok())
}

impl Set {
    fn read() -> Set {
        let (at, cfg) = (times(), Config::load());
        let name = match cfg.sound_pack.as_str() {
            "" => lentas(),
            "steam" => String::new(),
            n => n.to_owned(),
        };
        let pack = packs().into_iter().find(|p| p.name == name);
        Set { at, cfg, pack, steam: steam() }
    }

    fn wants(&self, s: Sound) -> bool {
        self.cfg.sounds
            && match s {
                Sound::Key => self.cfg.sound_keys,
                Sound::Notice => self.cfg.sound_notes,
                _ => true,
            }
    }
}

fn run(rx: std::sync::mpsc::Receiver<(Sound, Instant)>) {
    let mut sink: Option<rodio::MixerDeviceSink> = None;
    let mut set = Set::read();
    let mut cache: HashMap<PathBuf, rodio::buffer::SamplesBuffer> = HashMap::new();
    let mut last: HashMap<Sound, Instant> = HashMap::new();
    let mut n = 0usize;
    loop {
        let (s, at) = match rx.recv_timeout(if sink.is_some() { IDLE } else { Duration::MAX }) {
            Ok(m) => m,
            Err(RecvTimeoutError::Timeout) => {
                sink = None;
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return,
        };
        if at.elapsed() > LATE || last.insert(s, at).is_some_and(|t| at.saturating_duration_since(t) < AGAIN) {
            continue;
        }
        if set.at != times() {
            set = Set::read();
            cache.clear();
        }
        if !set.wants(s) {
            continue;
        }
        n += 1;
        let Some(file) = resolve(set.pack.as_ref(), set.steam.as_deref(), s, n) else { continue };
        if !cache.contains_key(&file) {
            let Some(b) = decode(&file) else {
                log::debug!("sound: cannot read {}", file.display());
                continue;
            };
            cache.insert(file.clone(), b);
        }
        if sink.is_none() {
            match rodio::DeviceSinkBuilder::open_default_sink() {
                Ok(mut k) => {
                    k.log_on_drop(false);
                    sink = Some(k);
                }
                Err(e) => log::debug!("sound: {e}"),
            }
        }
        if let (Some(k), Some(b)) = (&sink, cache.get(&file)) {
            use rodio::Source;
            // Nothing of the typing goes to the log.
            if s != Sound::Key {
                log::debug!("sound: {s:?} in {:?}", at.elapsed());
            }
            k.mixer().add(b.clone().amplify(set.cfg.sound_volume.clamp(0.0, 1.0)));
        }
    }
}

fn decode(f: &Path) -> Option<rodio::buffer::SamplesBuffer> {
    use rodio::Source;
    let file = std::fs::File::open(f).ok()?;
    let d = rodio::Decoder::new(std::io::BufReader::new(file)).ok()?;
    let (ch, rate) = (d.channels(), d.sample_rate());
    let all: Vec<rodio::Sample> = d.collect();
    Some(rodio::buffer::SamplesBuffer::new(ch, rate, all))
}

// ---------------------------------------------------------------- the page

pub fn page(l: &Lang) -> Value {
    let cfg = Config::load();
    let off = !cfg.sounds;
    let steams = l.t("Steam's", "Как в Steam");
    let name = lentas();
    let now = if name.is_empty() { steams } else { name.as_str() };
    let mut packs_: Vec<String> = packs().into_iter().map(|p| p.name).collect();
    // One that was taken away since.
    if !matches!(cfg.sound_pack.as_str(), "" | "steam") && !packs_.contains(&cfg.sound_pack) {
        packs_.push(cfg.sound_pack.clone());
    }
    let mut options = vec![json!({ "value": "", "label": l.t("As in lenta", "Как в Lenta") }), json!({ "value": "steam", "label": steams })];
    options.extend(packs_.iter().map(|p| json!({ "value": p, "label": p })));
    let mut items = Vec::new();
    if steam().is_none() && packs_.is_empty() {
        items.push(json!({ "type": "text", "text": l.t(
            "No sounds here yet: they come from Steam or from a pack installed in lenta.",
            "Звуков пока нет: они берутся из Steam или из набора, установленного в Lenta.") }));
    }
    items.extend([
        json!({ "type": "toggle", "id": "sounds", "label": l.t("Sounds", "Звуки шелла"), "value": cfg.sounds }),
        json!({ "type": "slider", "id": "sound_volume", "label": l.t("Volume", "Громкость"), "value": (cfg.sound_volume * 100.0).round(),
            "min": 5, "max": 100, "step": 5, "unit": "%", "disabled": off }),
        json!({ "type": "choice", "id": "sound_pack", "label": l.t("Set", "Набор"), "value": cfg.sound_pack, "options": options, "disabled": off,
            "hint": format!("{} {now}. {}", l.t("In lenta now:", "Сейчас в Lenta:"),
                l.t("More sets are on its Sounds page", "Новые наборы ставятся там же, на странице звуков")) }),
        json!({ "type": "toggle", "id": "sound_keys", "label": l.t("On-screen keyboard", "Экранная клавиатура"), "value": cfg.sound_keys, "disabled": off }),
        json!({ "type": "toggle", "id": "sound_notes", "label": l.t("Notifications", "Уведомления"), "value": cfg.sound_notes, "disabled": off,
            "hint": l.t("For those that come up on the screen", "Для тех, что всплывают на экране") }),
    ]);
    json!({ "title": l.t("Sounds", "Звуки"), "items": items })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_rules() {
        let dir = std::env::temp_dir().join(format!("pad-shell-pack-{}", std::process::id()));
        let st = dir.join("steam");
        std::fs::create_dir_all(&st).unwrap();
        for f in ["deck_ui_navigation.wav", "a.wav", "b.wav", "steam/deck_ui_hide_modal.wav", "steam/deck_ui_toast.wav"] {
            std::fs::write(dir.join(f), b"x").unwrap();
        }
        std::fs::write(
            dir.join("pack.json"),
            r#"{"name":"T","music":false,"ignore":["deck_ui_hide_modal.wav","deck_ui_switch_toggle_on.wav"],"mappings":{"deck_ui_default_activation.wav":["a.wav","b.wav"]}}"#,
        )
        .unwrap();
        let p = read_pack(&dir).unwrap();
        let of = |s, n| resolve(Some(&p), Some(&st), s, n);
        assert_eq!(of(Sound::Navigate, 0), Some(dir.join("deck_ui_navigation.wav")));
        assert_eq!(of(Sound::Activate, 1), Some(dir.join("b.wav")));
        assert_eq!(of(Sound::Hide, 0), None);
        assert_eq!(of(Sound::Notice, 0), Some(st.join("deck_ui_toast.wav")));
        assert_eq!(of(Sound::Photo, 0), None);
        // A switch the pack leaves silent: the pack's press.
        assert_eq!(of(Sound::ToggleOn, 0), Some(dir.join("a.wav")));
        assert_eq!(resolve(None, Some(&st), Sound::Hide, 0), Some(st.join("deck_ui_hide_modal.wav")));
        std::fs::write(dir.join("pack.json"), r#"{"name":"T","music":true}"#).unwrap();
        assert!(read_pack(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

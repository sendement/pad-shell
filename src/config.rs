//! ~/.config/pad-shell/config.toml

use serde::Deserialize;
use std::path::PathBuf;

#[derive(Debug, Deserialize)]
#[serde(default)]
pub struct Config {
    /// Picture behind the app switcher. Unset: hyprpaper's, else a gradient.
    pub wallpaper: Option<PathBuf>,
    /// What InputPlumber shows the system in place of the built-in pad:
    /// its device kinds (xbox-elite, xbox-series, ds5, deck-uhid, mouse,
    /// keyboard…). Empty list: leave InputPlumber's own choice.
    pub pad_devices: Vec<String>,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            wallpaper: None,
            // A plain Xbox pad every program sees (the Steam Deck pad
            // InputPlumber picks on handhelds is for Steam alone), plus the
            // mouse and keyboard InputPlumber's own mappings type into.
            pad_devices: ["xbox-elite", "mouse", "keyboard"].map(String::from).to_vec(),
        }
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default()
}

fn config_dir() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join(".config"))
}

/// `~/` at the start means home.
fn expand(p: &str) -> PathBuf {
    match p.strip_prefix("~/") {
        Some(rest) => home().join(rest),
        None => PathBuf::from(p),
    }
}

impl Config {
    pub fn load() -> Config {
        let path = config_dir().join("pad-shell/config.toml");
        let Ok(text) = std::fs::read_to_string(&path) else { return Config::default() };
        match toml::from_str::<Config>(&text) {
            Ok(mut c) => {
                c.wallpaper = c.wallpaper.map(|p| expand(&p.to_string_lossy()));
                c
            }
            Err(e) => {
                log::warn!("{}: {e}", path.display());
                Config::default()
            }
        }
    }

    /// The wallpaper to use: ours, else the first one hyprpaper is given.
    pub fn wallpaper(&self) -> Option<PathBuf> {
        if let Some(p) = &self.wallpaper {
            return Some(p.clone());
        }
        let conf = std::fs::read_to_string(config_dir().join("hypr/hyprpaper.conf")).ok()?;
        // `wallpaper = monitor,path`, `preload = path`, or `path = …` in a block.
        conf.lines()
            .filter_map(|l| l.split_once('='))
            .filter(|(k, _)| matches!(k.trim(), "wallpaper" | "preload" | "path"))
            .map(|(_, v)| v.rsplit(',').next().unwrap_or(v).trim().trim_matches('"'))
            .map(expand)
            .find(|p| p.is_file())
    }
}

//! ~/.config/pad-shell/config.toml

use serde::Deserialize;
use std::path::PathBuf;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    /// The wallpaper, also behind the app switcher. Unset: none is drawn;
    /// the switcher takes hyprpaper's, else a gradient.
    pub wallpaper: Option<PathBuf>,
    /// One smaller than the screen is made bigger by Upscayl, if it is
    /// there; as a "photo" or as a drawing ("art").
    pub wall_improve: bool,
    pub wall_model: String,
    /// What InputPlumber shows the system in place of the built-in pad:
    /// its device kinds (xbox-elite, xbox-series, ds5, deck-uhid, mouse,
    /// keyboard…). Empty list: leave InputPlumber's own choice.
    pub pad_devices: Vec<String>,
    /// Where the pad is read: "evdev" (our own virtual pad; InputPlumber
    /// must be off) or "inputplumber".
    pub input: String,
    /// How big the shell's own screens are: "auto" (from the screen's real
    /// size: a handheld held close gets bigger text than a desk monitor)
    /// or a number (1 = as Hyprland lays it out).
    pub ui_scale: toml::Value,
    /// Hyprland's scale of each monitor (by its description) in the game
    /// and PC profiles. One that is not here: what suits it.
    pub scale_game: std::collections::BTreeMap<String, f64>,
    pub scale_pc: std::collections::BTreeMap<String, f64>,
    /// On top of "auto": bigger (1.2) or smaller (0.9).
    /// Not set: what suits it, bigger on a handheld (screen::held).
    pub ui_zoom: Option<f32>,
    /// The size of the panel, the apps menu and the windows on a monitor
    /// (by its description), and the shell's keyboard there: width, x, y.
    /// One not here: `ui_zoom` and `osk_*` on the device's own screen, what
    /// suits it on another.
    pub menu_zoom: std::collections::BTreeMap<String, f64>,
    /// The same in the game profile. One not here: a quarter bigger than in
    /// the PC one (screen::GAME).
    pub menu_zoom_game: std::collections::BTreeMap<String, f64>,
    pub osk_on: std::collections::BTreeMap<String, [f64; 3]>,
    /// Parts of the shell with a size of their own (the settings' names:
    /// SIZED); the rest are as big as the screen's `menu_zoom` says.
    pub own_size: Vec<String>,
    /// Stick modes (Xbox + R3): "none", "finger", "mouse" or "scroll" for
    /// each stick. Unset: as the older finger_stick says.
    pub stick_right: Option<String>,
    pub stick_left: Option<String>,
    /// Older: which stick was the finger, "right", "left" or "both".
    pub finger_stick: String,
    /// The finger circles' look: style "ring" | "dot" | "target" | "cross" |
    /// "halo", colour "white" | "blue" | "green" | "yellow" | "pink" | "red",
    /// dark outline, shadow, glow, opacity 0..1.
    pub finger_style: String,
    pub finger_color: String,
    pub finger_outline: bool,
    pub finger_shadow: bool,
    pub finger_glow: bool,
    pub finger_opacity: f32,
    /// A finger's lower trigger opens a magnifier: on, its width (logical
    /// px, grows with the shell's zoom) and how much bigger it shows things.
    pub lens: bool,
    /// What a finger's lower trigger does: "lens", "menu" or "none".
    /// Unset: as `lens` says.
    pub finger_trigger: Option<String>,
    /// The radial menu's actions, in order (see radial::ACTIONS).
    pub radial_items: Option<Vec<String>>,
    pub lens_size: f32,
    pub lens_zoom: f32,
    /// The control panel's edge: "right" or "left".
    pub panel_side: String,
    /// The dock bar: on, edge ("top" or "bottom"), size (1 = as made),
    /// its items (bar::ITEMS ids), and those shown as islands over
    /// full-screen windows.
    pub bar: bool,
    pub bar_edge: String,
    pub bar_size: f32,
    /// The same in the PC profile; None: as in the game one.
    pub bar_size_pc: Option<f32>,
    /// Room above and below what is on it, points: the game profile, the PC one.
    pub bar_pad: f32,
    pub bar_pad_pc: f32,
    /// Its background apart from the theme's: how much it covers, the blur.
    pub bar_glass: Option<f32>,
    pub bar_blur: Option<bool>,
    /// The control panel's: the dock's (one surface where they meet), or
    /// its own.
    pub panel_as_dock: bool,
    /// Its size, when it has its own.
    pub panel_size: f32,
    pub panel_glass: Option<f32>,
    pub panel_blur: Option<bool>,
    /// The apps dock (dash.rs): in which profiles, "bubble", "solid" (edge to
    /// edge) or "compact" (on the edge, as wide as its icons), its corners
    /// ("bar": the dock bar's, else as `bar_corners`), where
    /// along the edge ("left", "center", "right"), its size, how much an
    /// icon grows under the pointer (1: not), gone while there are windows,
    /// the apps menu's button on it.
    pub dash_pc: bool,
    pub dash_game: bool,
    pub dash_style: String,
    /// "top", "bottom", "left" or "right"; never the control panel's side
    /// (`dash_edge`).
    pub dash_side: String,
    pub dash_corners: String,
    pub dash_align: String,
    pub dash_size: f32,
    pub dash_grow: f32,
    pub dash_hides: bool,
    pub dash_apps: bool,
    /// Pictures of windows over its icons, and of a workspace over its mark
    /// on the dock bar: "off", "still" or "live" (`thumbs::MODES`).
    pub dash_thumbs: String,
    pub desk_thumbs: String,
    /// What the left ASUS button (Command Center) does in the PC profile:
    /// "start" (the apps menu) or "none".
    pub pc_center: String,
    /// The size of what the dock bar's items open: cards (the calendar,
    /// the battery…), the tray's menus and the list of notifications.
    pub card_zoom: f32,
    /// The profile at the session's start: "auto" (the PC one if no
    /// gamepad is there, else as it was), "last" (as it was), "game", "pc".
    pub start_profile: String,
    /// Where the solid dock and the panel's sheet meet the screen's edges:
    /// "square", "in" (round) or "out" (flared), and how far, points.
    pub bar_corners: String,
    pub panel_corners: String,
    pub edge_round: f32,
    /// The power on it: "limit" (what the chip may take), "draw" (what it
    /// takes now) or "both".
    pub bar_tdp: String,
    /// The dock's clock: 12 hours (AM/PM), seconds, and the date beside it
    /// ("none", "weekday", "date", "full").
    pub clock_12: bool,
    pub clock_secs: bool,
    pub clock_date: String,
    /// The weather's city: its name, where it is (none: no weather); the week
    /// or the hours.
    pub weather_city: String,
    pub weather_at: Option<[f64; 2]>,
    pub weather_week: bool,
    pub bar_items: Vec<String>,
    /// The game profile's own (`bar_items` is the PC one's); None: the same
    /// but for those made for the mouse. With their places and order.
    pub bar_items_game: Option<Vec<String>>,
    pub bar_place_game: Option<std::collections::HashMap<String, String>>,
    pub bar_order_game: Option<Vec<String>>,
    pub bar_parts_game: Option<usize>,
    pub bar_align_game: Option<Vec<String>>,
    pub bar_islands: Vec<String>,
    /// Which new notifications come up for a moment: "all", "important" or
    /// "none"; the same over a full-screen window; for how long (s).
    pub notes_toast: String,
    pub notes_full: String,
    pub notes_time: f32,
    /// Several at once lie in a stack, the latest on top.
    pub notes_stack: bool,
    /// One card a program: its new ones take the place of the last, counted.
    pub notes_by_app: bool,
    /// Steam's are shown here in place of its own (steamnotes.rs).
    pub notes_steam: bool,
    /// Do not disturb (src/dnd.rs): by hand, over full-screen games, and at
    /// night from one hour to another.
    pub dnd: bool,
    pub dnd_full: bool,
    pub dnd_night: bool,
    pub dnd_from: i64,
    pub dnd_to: i64,
    /// The guard of Steam's port, as wanted: the truth is the kernel's.
    pub steam_guard: bool,
    /// The look (theme.rs): accent colour id, corners and room (times the
    /// built-in ones), how much the panels cover, blur under them.
    pub theme_accent: String,
    /// How a pad is drawn: "auto" (by what is plugged in), "xbox", "ps",
    /// "steam".
    pub pad_look: String,
    pub theme_round: f32,
    pub theme_space: f32,
    pub theme_glass: f32,
    pub theme_blur: bool,
    /// The screen behind the control panel blurred while it is open.
    pub theme_backdrop_blur: bool,
    /// How far panels keep off the screen's edges, points.
    pub theme_margin: f32,
    /// The dock: "solid" (edge to edge) or "bubble" (one, off the edges).
    pub bar_style: String,
    /// The control panel: "sheet" (the whole side) or "bubble" (off the
    /// edges by the theme's margin).
    pub panel_style: String,
    /// The dock is so many equal parts side by side, and how what is in each
    /// lies there: "left", "center", "right" ("" or missing: the first to
    /// the left, the last to the right, the rest in their middles).
    pub bar_parts: usize,
    pub bar_align: Vec<String>,
    /// The part each item of the dock is in, from "1"; "left", "center" and
    /// "right" are the first, the middle and the last of however many.
    pub bar_place: std::collections::HashMap<String, String>,
    /// The dock's items left to right (those missing: after, as built in).
    pub bar_order: Vec<String>,
    /// Items the user has placed or hidden: new ones not among them show.
    pub bar_seen: Vec<String>,
    /// What the wheel and a drag do on the dock's left, middle and right
    /// third: one of `bar::ZONES`.
    pub bar_zone_left: String,
    pub bar_zone_mid: String,
    pub bar_zone_right: String,
    /// A chip with the level when it changes past the panel.
    pub level_card: bool,
    /// Frames a second and the load over a running game (src/hud.rs).
    pub hud: bool,
    /// Its look: "islands", "card" or "bare"; the edge or corner it is at,
    /// as "top_left" or "bottom"; its size, times the shell's.
    pub hud_look: String,
    pub hud_corner: String,
    pub hud_size: f32,
    /// How much its background covers, how round it is, its accent (one of
    /// theme::ACCENTS); None, "": as the shell's.
    pub hud_glass: Option<f32>,
    pub hud_round: Option<f32>,
    pub hud_color: String,
    /// So many columns; 0: all in one row.
    pub hud_columns: usize,
    /// What it shows, in this order (hud::look::ITEMS), and of those with a
    /// place of their own the column (0: wherever there is room) and how
    /// many of them it takes.
    pub hud_items: Vec<String>,
    pub hud_place: std::collections::HashMap<String, [usize; 2]>,
    /// Games with a HUD of their own, by their program: the same keys (hud,
    /// hud_look…), and "title".
    pub hud_games: std::collections::BTreeMap<String, toml::Table>,
    /// The workspaces' dots on the dock, times the built-in size.
    pub bar_spaces_size: f32,
    /// How they look: one of `desks::STYLES`.
    pub bar_spaces_style: String,
    /// The PC profile: empty workspaces between others go, the rest move up.
    pub desks_tidy: bool,
    /// The empty one at the end stays when it is left.
    pub desks_keep_last: bool,
    /// The PC profile: each workspace an endless plane
    /// (hypr/shell/canvas.lua).
    pub pc_canvas: bool,
    /// On it: windows keep together in an island and make way for each other.
    pub pc_canvas_sticky: bool,
    /// What its windows gather in then: one of `SHAPES`.
    pub pc_canvas_shape: String,
    /// The PC profile: the launcher closed in it (and back in the game one).
    pub pc_close_launcher: bool,
    /// Each window keeps its own keyboard layout (a new one starts with
    /// the first).
    pub layout_per_window: bool,
    /// The PC profile: the space between windows and from them to the
    /// screen's edges (logical px; negative: as hyprland.lua has it).
    pub pc_gaps_in: i64,
    pub pc_gaps_out: i64,
    /// The joints of windows side by side are dragged (mouse, touch, the
    /// virtual finger).
    pub pc_resize: bool,
    /// Windows in the PC profile: the frame's width, px; how much of an
    /// inactive one shows (0.5..1) and how much it is darkened (0..0.6);
    /// Hyprland's animations at all.
    pub pc_border: i64,
    /// The pointer (src/pointer.rs): a cursor theme's folder name, its size;
    /// "" and 0 leave hyprland.lua's.
    pub cursor_theme: String,
    /// Updates (src/updates.rs): checked by itself, a note on new ones.
    pub updates_check: bool,
    pub updates_note: bool,
    /// "Update all" builds the AUR's packages too (their build files are not
    /// shown).
    pub updates_aur: bool,
    pub cursor_size: i64,
    /// Mice, touchpads and keys plugged in (none: as hyprland.lua has it):
    /// pointer speed -1..1, natural scrolling, tap to click, the delay
    /// before keys repeat (ms) and how fast they do (a second).
    pub mouse_speed_hl: Option<f64>,
    pub mouse_natural: Option<bool>,
    /// Num Lock on by itself, on every keyboard (none: as hypr/shell/base.lua
    /// has it, on).
    pub numlock: Option<bool>,
    pub touchpad_natural: Option<bool>,
    pub touchpad_tap: Option<bool>,
    /// Its gestures (src/swipes.rs; none: where the whole desktop is ours),
    /// and what each does where the user changed it.
    pub touchpad_swipes: Option<bool>,
    pub touchpad_does: std::collections::BTreeMap<String, String>,
    /// The button of the mouse the canvas goes with while it is held
    /// (hypr/shell/hold.lua): "mouse:276", "SUPER + mouse:274"; "": none.
    pub mouse_hold: String,
    /// Another one in games over the whole screen ("": the same, "none":
    /// theirs), and in one of them, by its window's class.
    pub mouse_hold_games: String,
    pub mouse_hold_of: std::collections::BTreeMap<String, HeldIn>,
    pub key_delay: Option<i64>,
    pub key_rate: Option<i64>,
    pub pc_inactive: f32,
    pub pc_dim: f32,
    /// The glow round the windows in the PC profile: on, its reach (px),
    /// how strong round the focused one (0..1; the others weaker), and its
    /// colour: "accent" or "dark" (a plain shadow).
    pub pc_glow: bool,
    /// One blur under the docks and what sticks to them (src/glass.rs), of
    /// what is really under them; off: theirs, of the wallpaper.
    pub blur_glass: bool,
    pub pc_glow_size: i64,
    pub pc_glow_strength: f32,
    pub pc_glow_color: String,
    pub anim: bool,
    /// The apps menu: "win11", "win10", "win7", "kde", "ubuntu", "spotlight".
    pub start_style: String,
    /// How many of the most used it shows before anything is typed.
    pub start_top: u32,
    /// Its size, and how it, the notifications and the tray's lists stand:
    /// "bubble" or "stick" (to the docks and the screen's edges; corners
    /// "bar": the dock bar's, "square", "in", "out").
    pub start_size: f32,
    /// As high as this part of the room between the docks, at most.
    pub start_height: f32,
    pub start_shape: String,
    pub start_corners: String,
    pub notes_shape: String,
    pub notes_corners: String,
    pub list_shape: String,
    pub list_corners: String,
    /// Where they come up ("top", "top-left", "top-right", "bottom",
    /// "bottom-left", "bottom-right") and how big, in the game profile and
    /// in the PC one.
    pub notes_game_pos: String,
    pub notes_game_size: f32,
    pub notes_pc_pos: String,
    pub notes_pc_size: f32,
    /// What Xbox + a button does, where the user changed it: button, target
    /// (see `hotkeys`; "none" for nothing); the keyboard's chords; whether
    /// Super + n and Super + Alt + n are the workspaces'; own commands.
    pub pad_keys: std::collections::BTreeMap<String, String>,
    pub hotkeys: std::collections::BTreeMap<String, String>,
    /// Which set of the keyboard's chords is under them (src/keysets.rs).
    pub keys_set: String,
    pub keys_desks: bool,
    /// The terminal for its chord; "" the first found.
    pub terminal: String,
    pub keys_send: bool,
    pub scripts: Vec<Script>,
    /// Pairs of stick modes to walk through (Xbox + L3). Unset: ours.
    pub stick_presets: Option<Vec<Preset>>,
    /// Chosen in "Memory and disk" (see `storage`); unset: as the system has it.
    pub zram_size: Option<u32>,
    pub zram_algo: Option<String>,
    pub disk_compress: Option<String>,
    /// USB disks checked (fsck) and mounted by the system as they are
    /// plugged in, where it has that (src/storage.rs).
    pub usb_check: bool,
    /// Screenshots in the PC profile: "kadr" (when there is one) or "own".
    pub pc_shot: String,
    /// Screen recording (src/record.rs): "auto" (a game's window, else the
    /// screen), "screen", "window"; its sound: "system", "mic", "both",
    /// "none"; h264, hevc or av1; quality 1 to 4.
    pub rec_what: String,
    pub rec_sound: String,
    pub rec_fps: u32,
    pub rec_codec: String,
    pub rec_quality: u32,
    pub rec_cursor: bool,
    /// The app switcher's windows live, so many pictures a second; 0: as
    /// they were when it opened.
    pub switcher_live: u32,
    /// How blurred the wallpaper behind it is, 0 to 1.
    pub switcher_blur: f32,
    /// What the back paddles do (Ally: KEY_F14 = paddle1, KEY_F15 =
    /// paddle2): "desk" (PC layout on/off), "previous" (the app before),
    /// "menu" (switcher), "home", "keyboard", "screenshot" or "none".
    pub paddle1: String,
    pub paddle2: String,
    /// The device's power button: "sleep", "menu" (the panel's section;
    /// a hold opens it anyway) or "none" (left to the system).
    pub power_button: String,
    /// The lock after sleep: -1 never, 0 after any, else after a sleep of
    /// at least so many minutes.
    pub lock_after: i64,
    /// The lock shows the wallpaper; else what was on the screen, blurred,
    /// and as it goes on, if so set. How blurred, 0 to 1.
    pub lock_wall: bool,
    pub lock_live: bool,
    pub lock_blur: f32,
    /// Nobody about for so many minutes: the screen goes dark, then the
    /// machine sleeps (0: never).
    pub idle_screen: u32,
    pub idle_sleep: u32,
    /// A monitor's refresh rate, by its description (one not here: as
    /// Hyprland has it), and changing rates: "off", "full" (full-screen
    /// windows), "on", or "" (left to Hyprland's config).
    pub hz: std::collections::BTreeMap<String, f64>,
    /// Where a monitor is to the device's own screen (the first one, if it
    /// has none): "left", "right", "above" or "below"; none = as it is.
    pub place: std::collections::BTreeMap<String, String>,
    /// The device's own screen off while another is plugged in.
    pub own_screen_off: bool,
    pub vrr: String,
    /// Programs may take a monitor to HDR (none: as Hyprland has it).
    pub hdr: Option<bool>,
    /// Desktop ids started with the session (src/autostart.rs).
    pub autostart: Vec<String>,
    /// Night light (src/night.rs): by hand, or from one hour to another,
    /// this warm, K.
    pub night: bool,
    pub night_auto: bool,
    pub night_from: i64,
    pub night_to: i64,
    pub night_temp: i64,
    /// The lights round the sticks: "" (the device's own), "off" or "color";
    /// which (lights::COLORS), how bright (0..1).
    pub lights: String,
    pub lights_color: String,
    /// What `lights` was before the panel put them out.
    pub lights_was: String,
    pub lights_level: f32,
    /// The saver: comes by itself at this much battery (%, 0 = never); what
    /// it does: the least power, the screen no brighter than that, 60 Hz,
    /// the sticks dark.
    pub saver_below: u32,
    pub saver_tdp: bool,
    pub saver_light: bool,
    pub saver_level: f32,
    pub saver_hz: bool,
    /// The blur then: only of the wallpaper, not of the windows.
    pub saver_blur: bool,
    pub saver_lights: bool,
    /// The shell's sounds: on, whose ("": as in lenta, "steam", or a pack's
    /// name), how loud (0..1), and those of the on-screen keyboard and of
    /// notifications.
    pub sounds: bool,
    pub sound_pack: String,
    pub sound_volume: f32,
    pub sound_keys: bool,
    pub sound_notes: bool,
    /// The sticks in PC layout: "mouse", "scroll", "finger" or "none".
    pub desk_right: String,
    pub desk_left: String,
    /// Mouse pointer, logical px a second with the stick pushed all the way.
    pub mouse_speed: f32,
    /// Wheel steps a second, stick pushed all the way.
    pub scroll_speed: f32,
    /// Logical pixels a second, stick pushed all the way.
    pub finger_speed: f32,
    /// How slow it is near the middle: 1 = even, 2 = fine near the middle.
    pub finger_curve: f32,
    /// The circle's size, × the shell's zoom.
    pub finger_size: f32,
    /// A trackpad pressed so hard is a finger's touch, % of what makes it
    /// click.
    pub finger_press: f32,
    /// Clicks of a trackpad under the thumb: "off", "weak", "medium",
    /// "strong" or "own"; of moving on it too.
    pub pad_clicks: String,
    pub pad_clicks_move: bool,
    /// With "own": how strong each is, 0 (none) to 100, and how much of the
    /// trackpad's width is between two of moving, %.
    pub pad_click_move: f32,
    pub pad_click_wheel: f32,
    pub pad_click_step: f32,
    pub pad_click_press: f32,
    pub pad_click_release: f32,
    pub pad_click_way: f32,
    /// Swipes from the bottom and top edges.
    pub gestures: bool,
    /// By the mouse too, with its left button held.
    pub gestures_mouse: bool,
    /// How tall the edges that take swipes are (logical px). They take every
    /// touch and click there, so thin.
    pub gesture_edge: f32,
    /// On-screen keyboard: layouts the language key goes through (EN, RU,
    /// UK, DE, FR, ES, KO, JA, PL, KZ, UZ, HI).
    pub osk_layouts: Vec<String>,
    /// Its width (of the screen's), middle (of the screen's width) and gap
    /// to the bottom (of the screen's height).
    pub osk_width: f32,
    pub osk_x: f32,
    pub osk_y: f32,
    /// "dark", "light", "glass" or "black".
    pub osk_theme: String,
    /// Blurred under the on-screen keyboard; None: where its look is glass,
    /// as all the panels.
    pub osk_blur: Option<bool>,
    /// Pad buttons drawn on its keys.
    pub osk_hints: bool,
    /// Where it comes to rest when let go: "off", "edges" (pulled to the
    /// edges and the middle) or "grid" (osk_grid places across ×
    /// osk_grid_rows up).
    pub osk_snap: String,
    pub osk_grid: u32,
    pub osk_grid_rows: u32,
    /// Show it when a text field takes the focus (and hide it after).
    pub osk_auto: bool,
    /// Window classes it does not come up over by itself (their own keyboard).
    pub osk_auto_skip: Vec<String>,
    /// Not by itself while a real keyboard is there (shown when asked).
    pub osk_auto_keys: bool,
}

impl Default for Config {
    fn default() -> Config {
        Config {
            wallpaper: None,
            wall_improve: true,
            wall_model: "photo".into(),
            // A plain Xbox pad every program sees (the Steam Deck pad
            // InputPlumber picks on handhelds is for Steam alone), plus the
            // mouse and keyboard InputPlumber's own mappings type into.
            pad_devices: ["xbox-elite", "mouse", "keyboard"].map(String::from).to_vec(),
            input: "evdev".into(),
            ui_scale: toml::Value::String("auto".into()),
            scale_game: Default::default(),
            scale_pc: Default::default(),
            ui_zoom: None,
            menu_zoom: Default::default(),
            menu_zoom_game: Default::default(),
            own_size: Vec::new(),
            osk_on: Default::default(),
            stick_right: None,
            stick_left: None,
            finger_stick: "right".into(),
            finger_style: "ring".into(),
            finger_color: "white".into(),
            finger_outline: true,
            finger_shadow: false,
            finger_glow: false,
            finger_opacity: 1.0,
            lens: true,
            finger_trigger: None,
            radial_items: None,
            lens_size: 240.0,
            lens_zoom: 2.0,
            bar: true,
            bar_edge: "top".into(),
            bar_size: 1.0,
            bar_size_pc: None,
            bar_pad: 0.0,
            bar_pad_pc: 3.0,
            bar_glass: None,
            bar_blur: None,
            panel_size: 1.0,
            panel_as_dock: true,
            panel_glass: None,
            panel_blur: None,
            dash_pc: true,
            dash_game: false,
            dash_style: "bubble".into(),
            dash_side: "bottom".into(),
            dash_corners: "bar".into(),
            dash_align: "center".into(),
            dash_size: 1.0,
            dash_grow: 1.5,
            dash_hides: false,
            dash_apps: false,
            dash_thumbs: "live".into(),
            desk_thumbs: "live".into(),
            pc_center: "start".into(),
            start_profile: "auto".into(),
            card_zoom: 1.0,
            bar_corners: "square".into(),
            panel_corners: "square".into(),
            edge_round: 16.0,
            bar_items_game: None,
            bar_place_game: None,
            bar_order_game: None,
            bar_parts_game: None,
            bar_align_game: None,
            bar_tdp: "limit".into(),
            clock_12: false,
            clock_secs: false,
            clock_date: "none".into(),
            weather_city: String::new(),
            weather_at: None,
            weather_week: false,
            bar_items: ["start", "spaces", "mode", "clock", "tray", "layout", "update", "record", "notes", "net", "devices", "tdp", "battery", "panel"].map(String::from).to_vec(),
            bar_islands: ["clock", "battery"].map(String::from).to_vec(),
            notes_toast: "all".into(),
            notes_full: "important".into(),
            notes_time: 5.0,
            notes_stack: true,
            notes_by_app: true,
            notes_steam: false,
            dnd: false,
            dnd_full: false,
            dnd_night: false,
            dnd_from: 23,
            dnd_to: 8,
            steam_guard: true,
            theme_accent: "blue".into(),
            pad_look: "auto".into(),
            theme_round: 1.0,
            theme_space: 1.0,
            theme_glass: 1.0,
            theme_blur: false,
            theme_backdrop_blur: false,
            theme_margin: 0.0,
            bar_style: "solid".into(),
            panel_style: "sheet".into(),
            bar_parts: 3,
            bar_align: Vec::new(),
            bar_place: std::collections::HashMap::new(),
            bar_order: Vec::new(),
            bar_seen: Vec::new(),
            bar_zone_left: "light".into(),
            bar_zone_mid: "spaces".into(),
            bar_zone_right: "volume".into(),
            level_card: true,
            hud: false,
            hud_look: "islands".into(),
            hud_corner: "top_left".into(),
            hud_size: 1.0,
            hud_glass: None,
            hud_round: None,
            hud_color: String::new(),
            hud_columns: 0,
            hud_items: ["fps", "graph", "ms", "low", "gpu", "cpu"].map(String::from).to_vec(),
            hud_place: std::collections::HashMap::new(),
            hud_games: Default::default(),
            bar_spaces_size: 1.0,
            bar_spaces_style: "dots".into(),
            desks_tidy: true,
            desks_keep_last: true,
            pc_canvas: false,
            pc_canvas_sticky: false,
            pc_canvas_shape: SHAPES[0].0.into(),
            pc_close_launcher: true,
            layout_per_window: true,
            pc_gaps_in: -1,
            pc_gaps_out: -1,
            pc_resize: true,
            pc_border: 1,
            cursor_theme: String::new(),
            updates_check: true,
            updates_note: true,
            updates_aur: true,
            cursor_size: 0,
            mouse_speed_hl: None,
            mouse_natural: None,
            numlock: None,
            mouse_hold: String::new(),
            mouse_hold_games: String::new(),
            mouse_hold_of: Default::default(),
            touchpad_natural: None,
            touchpad_tap: None,
            touchpad_swipes: None,
            touchpad_does: Default::default(),
            key_delay: None,
            key_rate: None,
            pc_inactive: 1.0,
            pc_dim: 0.0,
            pc_glow: true,
            blur_glass: true,
            pc_glow_size: 9,
            pc_glow_strength: 0.44,
            pc_glow_color: "accent".into(),
            anim: true,
            start_style: "win11".into(),
            start_top: 8,
            start_size: 1.0,
            start_height: 0.8,
            start_shape: "bubble".into(),
            start_corners: "bar".into(),
            notes_shape: "bubble".into(),
            notes_corners: "bar".into(),
            list_shape: "bubble".into(),
            list_corners: "bar".into(),
            notes_game_pos: "top".into(),
            notes_game_size: 1.0,
            notes_pc_pos: "top-right".into(),
            notes_pc_size: 1.0,
            panel_side: "right".into(),
            pad_keys: Default::default(),
            hotkeys: Default::default(),
            keys_set: String::new(),
            keys_desks: true,
            terminal: String::new(),
            keys_send: true,
            scripts: Vec::new(),
            stick_presets: None,
            zram_size: None,
            zram_algo: None,
            disk_compress: None,
            usb_check: false,
            pc_shot: "kadr".into(),
            rec_what: "auto".into(),
            rec_sound: "system".into(),
            rec_fps: 60,
            rec_codec: "h264".into(),
            rec_quality: 2,
            rec_cursor: true,
            switcher_live: 0,
            switcher_blur: 0.0,
            paddle1: "desk".into(),
            paddle2: "previous".into(),
            power_button: "sleep".into(),
            lock_after: 0,
            lock_wall: true,
            lock_live: false,
            lock_blur: 0.5,
            idle_screen: 5,
            idle_sleep: 20,
            hz: Default::default(),
            place: Default::default(),
            own_screen_off: false,
            vrr: String::new(),
            hdr: None,
            autostart: Vec::new(),
            night: false,
            night_auto: false,
            night_from: 21,
            night_to: 7,
            night_temp: 4000,
            lights: String::new(),
            lights_color: "white".into(),
            lights_was: String::new(),
            lights_level: 0.5,
            saver_below: 0,
            saver_tdp: true,
            saver_light: true,
            saver_level: 0.25,
            saver_hz: true,
            saver_blur: true,
            saver_lights: true,
            sounds: true,
            sound_pack: String::new(),
            sound_volume: 0.5,
            sound_keys: true,
            sound_notes: true,
            desk_right: "mouse".into(),
            desk_left: "scroll".into(),
            mouse_speed: 1500.0,
            scroll_speed: 15.0,
            finger_speed: 1200.0,
            finger_curve: 2.0,
            finger_size: 1.0,
            finger_press: 50.0,
            pad_clicks: "medium".into(),
            pad_clicks_move: true,
            pad_click_move: 50.0,
            pad_click_wheel: 65.0,
            pad_click_step: 65.0,
            pad_click_press: 75.0,
            pad_click_release: 50.0,
            pad_click_way: 7.0,
            gestures: true,
            gestures_mouse: true,
            gesture_edge: 6.0,
            osk_layouts: vec!["EN".into(), "RU".into()],
            osk_width: 0.7,
            osk_x: 0.5,
            osk_y: 0.0,
            osk_theme: "dark".into(),
            osk_blur: None,
            osk_hints: true,
            osk_snap: "grid".into(),
            osk_grid: 3,
            osk_grid_rows: 3,
            osk_auto: true,
            osk_auto_keys: true,
            osk_auto_skip: ["io.github.sendement.Lenta", "lenta", "io.github.sendement.Polka", "polka"]
                .map(String::from)
                .to_vec(),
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

pub fn path() -> PathBuf {
    config_dir().join("pad-shell/config.toml")
}

/// Change one setting in config.toml, keeping the rest (and comments).
pub fn set(key: &str, value: toml_edit::Item) -> anyhow::Result<()> {
    set_all([(key.to_owned(), value)])
}

/// Several at once: nobody reads some of them without the rest.
pub fn set_all(values: impl IntoIterator<Item = (String, toml_edit::Item)>) -> anyhow::Result<()> {
    change(|doc| {
        for (key, value) in values {
            doc[&key] = value;
        }
    })
}

/// The same for a game's own HUD (hud_games).
pub fn set_hud_of(exe: &str, values: impl IntoIterator<Item = (String, toml_edit::Item)>) -> anyhow::Result<()> {
    change(|doc| {
        if let Some(t) = doc["hud_games"][exe].as_table_like_mut() {
            for (key, value) in values {
                t.insert(&key, value);
            }
        }
    })
}

/// A game gets a HUD of its own, for a start like the common one; or loses it.
pub fn own_hud(exe: &str, title: &str, on: bool) -> anyhow::Result<()> {
    change(|doc| own_hud_in(doc, exe, title, on))
}

pub fn own_hud_in(doc: &mut toml_edit::DocumentMut, exe: &str, title: &str, on: bool) {
    let mut own = toml_edit::Table::new();
    own.insert("title", toml_edit::value(title));
    for (k, v) in doc.iter().filter(|(k, _)| *k == "hud" || (k.starts_with("hud_") && *k != "hud_games")) {
        own.insert(k, v.clone());
    }
    let games = doc.entry("hud_games").or_insert_with(|| {
        let mut t = toml_edit::Table::new();
        t.set_implicit(true);
        toml_edit::Item::Table(t)
    });
    if let Some(g) = games.as_table_like_mut() {
        if on {
            g.insert(exe, toml_edit::Item::Table(own));
        } else {
            g.remove(exe);
        }
    }
}

fn change(f: impl FnOnce(&mut toml_edit::DocumentMut)) -> anyhow::Result<()> {
    let path = path();
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    let mut doc: toml_edit::DocumentMut = text.parse()?;
    f(&mut doc);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Whole or not at all: the shell may read it this very moment.
    let tmp = path.with_extension("toml.new");
    std::fs::write(&tmp, doc.to_string())?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

/// Shapes for the canvas (hypr/shell/pack.lua), their names; the first one
/// from the start.
pub const SHAPES: [(&str, &str, &str); 4] = [
    ("rect", "Rectangle, as the screen", "Прямоугольник, как экран"),
    ("square", "Square", "Квадрат"),
    ("oval", "Oval, as the screen", "Овал, по экрану"),
    ("round", "Circle", "Круг"),
];

pub fn shape(id: &str) -> &'static (&'static str, &'static str, &'static str) {
    SHAPES.iter().find(|s| s.0 == id).unwrap_or(&SHAPES[0])
}

/// A game with a button of its own for `mouse_hold`, and how it is called.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct HeldIn {
    pub keys: String,
    pub title: String,
}

/// A command of the user's own.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Script {
    pub id: u32,
    pub name: String,
    pub cmd: String,
}

/// What the two sticks do, under a name.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Preset {
    pub name: String,
    pub left: String,
    pub right: String,
}

/// Dock items that came after users had their own lists.
const NEW_ITEMS: [&str; 7] = ["start", "spaces", "panel", "layout", "update", "record", "net"];

/// The dock as one of the profiles has it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BarSide {
    pub size: f32,
    pub pad: f32,
    pub items: Vec<String>,
    /// The part each item is in (`part_of`), and in what order they go
    /// (`bar::in_order`).
    pub places: std::collections::HashMap<String, String>,
    pub order: Vec<String>,
    /// How many parts (`count`), and how each lies (`align`).
    pub parts: usize,
    pub aligns: Vec<String>,
}

/// The dock has no more parts than this.
pub const PARTS: usize = 7;

/// How what is in a part of the dock lies there.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
    Right,
}

impl Align {
    pub fn next(self) -> Align {
        match self {
            Align::Left => Align::Center,
            Align::Center => Align::Right,
            Align::Right => Align::Left,
        }
    }

    fn word(self) -> &'static str {
        match self {
            Align::Left => "left",
            Align::Center => "center",
            Align::Right => "right",
        }
    }
}

impl BarSide {
    pub fn count(&self) -> usize {
        if self.parts == 0 { 3 } else { self.parts.min(PARTS) }
    }

    /// The part this item is in, or would be, from 0.
    pub fn part_of(&self, id: &str) -> usize {
        let last = self.count() - 1;
        let word = self.places.get(id).map_or("", String::as_str);
        if let Ok(n) = word.parse::<usize>() {
            return n.saturating_sub(1).min(last);
        }
        match if matches!(word, "left" | "center" | "right") { word } else { crate::bar::home(id) } {
            "left" => 0,
            "center" => last / 2,
            _ => last,
        }
    }

    fn align_as_built(&self, part: usize) -> Align {
        match part {
            _ if self.count() == 1 => Align::Center,
            0 => Align::Left,
            p if p + 1 == self.count() => Align::Right,
            _ => Align::Center,
        }
    }

    pub fn align(&self, part: usize) -> Align {
        match self.aligns.get(part).map(String::as_str) {
            Some("left") => Align::Left,
            Some("center") => Align::Center,
            Some("right") => Align::Right,
            _ => self.align_as_built(part),
        }
    }

    pub fn set_align(&mut self, part: usize, a: Align) {
        let n = self.count();
        self.aligns.resize(n, String::new());
        if part < n {
            self.aligns[part] = if a == self.align_as_built(part) { String::new() } else { a.word().to_owned() };
        }
    }

    pub fn shows(&self, id: &str) -> bool {
        self.items.iter().any(|i| i == id)
    }

    /// What shows in this part, left to right.
    pub fn group(&self, part: usize) -> Vec<&'static str> {
        crate::bar::in_order(&self.order).into_iter().filter(|i| self.shows(i) && self.part_of(i) == part).collect()
    }

    /// Where this item is: the part, and which in it.
    pub fn spot(&self, id: &str) -> Option<(usize, usize)> {
        let part = self.part_of(id);
        self.group(part).iter().position(|i| *i == id).map(|n| (part, n))
    }

    /// Off the dock (its part is remembered).
    pub fn take(&mut self, id: &str) {
        self.items.retain(|i| i != id);
    }

    /// Into this part, before the `n`-th of the others there.
    pub fn put(&mut self, id: &str, part: usize, n: usize) {
        self.take(id);
        let part = part.min(self.count() - 1);
        let there = self.group(part);
        let mut order = crate::bar::in_order(&self.order);
        let Some(me) = order.iter().position(|i| *i == id).map(|i| order.remove(i)) else { return };
        let of = |i: &str| order.iter().position(|o| *o == i);
        let at = match there.get(n) {
            Some(i) => of(i),
            None => there.last().and_then(|i| of(i)).map(|i| i + 1),
        };
        order.insert(at.unwrap_or(order.len()), me);
        self.order = order.into_iter().map(str::to_owned).collect();
        self.items.push(id.to_owned());
        // By a word where there is one: it holds with any number of parts.
        let last = self.count() - 1;
        if self.part_of(id) != part {
            let word = match part {
                0 => "left".to_owned(),
                p if p == last => "right".to_owned(),
                p if p * 2 == last => "center".to_owned(),
                p => (p + 1).to_string(),
            };
            self.places.insert(id.to_owned(), word);
        }
    }

    /// Into so many parts: what is in them stays about where it was.
    pub fn split(&mut self, to: usize) {
        let (old, to) = (self.count(), to.clamp(1, PARTS));
        let (a, b) = (old - 1, to - 1);
        for w in self.places.values_mut() {
            if let Ok(n) = w.parse::<usize>() {
                let i = n.saturating_sub(1).min(a);
                *w = ((i * b * 2 + a) / (a * 2).max(1) + 1).to_string();
            }
        }
        // An alignment only to a part in the very same place.
        let was = std::mem::take(&mut self.aligns);
        if a > 0 && b > 0 {
            self.aligns = (0..to).map(|j| (0..old).find(|i| i * b == j * a).and_then(|i| was.get(i).cloned()).unwrap_or_default()).collect();
        }
        self.parts = to;
    }
}

/// How strong what a thumb feels is (dB; None: not at all), in `Feel`'s
/// order, and how far it moves between two clicks (its trackpad is 2 wide).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Clicks {
    gain: [Option<i8>; 5],
    pub way: f32,
}

impl Clicks {
    pub fn of(&self, what: crate::steampad::Feel) -> Option<i8> {
        self.gain[what as usize]
    }
}

impl Config {
    /// The blur under the dock and under the control panel.
    pub fn blurs(&self) -> (bool, bool) {
        let bar = self.bar_blur.unwrap_or(self.theme_blur);
        (bar, if self.panel_like_dock() { bar } else { self.panel_blur.unwrap_or(self.theme_blur) })
    }

    /// The blur under the on-screen keyboard (the black one covers all).
    pub fn osk_blurred(&self) -> bool {
        self.osk_theme != "black" && self.osk_blur.unwrap_or(self.theme_blur && self.osk_theme == "glass")
    }

    /// The apps dock's side: across from the control panel, should the
    /// settings have both on one.
    pub fn dash_edge(&self) -> &str {
        if self.dash_side == self.panel_side { if self.panel_side == "left" { "right" } else { "left" } } else { &self.dash_side }
    }

    /// The apps menu has a button in the game profile too.
    pub fn start_in_game(&self) -> bool {
        self.dash_game && self.dash_apps || self.bar_side(true).items.iter().any(|i| i == "start")
    }

    /// The panel has the dock's background: there is a dock to have it of.
    pub fn panel_like_dock(&self) -> bool {
        self.bar && self.panel_as_dock
    }

    pub fn bar_side(&self, game: bool) -> BarSide {
        let size = self.size_of(if game { "bar_size" } else { "bar_size_pc" });
        let pad = if game { self.bar_pad } else { self.bar_pad_pc };
        let pc = BarSide {
            size: size.clamp(0.5, 2.0),
            pad: pad.clamp(0.0, 20.0),
            items: self.bar_items.clone(),
            places: self.bar_place.clone(),
            order: self.bar_order.clone(),
            parts: self.bar_parts,
            aligns: self.bar_align.clone(),
        };
        if !game {
            return pc;
        }
        let mouse = |i: &String| !crate::bar::FOR_MOUSE.contains(&i.as_str());
        BarSide {
            items: self.bar_items_game.clone().unwrap_or_else(|| pc.items.iter().filter(|i| mouse(i)).cloned().collect()),
            places: self.bar_place_game.clone().unwrap_or_else(|| pc.places.clone()),
            order: self.bar_order_game.clone().unwrap_or_else(|| pc.order.clone()),
            parts: self.bar_parts_game.unwrap_or(pc.parts),
            aligns: self.bar_align_game.clone().unwrap_or_else(|| pc.aligns.clone()),
            ..pc
        }
    }

    /// How strong one's own clicks are, percents: of moving, a wheel's step,
    /// another cell, a press, letting go.
    pub fn own_clicks(&self) -> [f32; 5] {
        [self.pad_click_move, self.pad_click_wheel, self.pad_click_step, self.pad_click_press, self.pad_click_release]
    }

    /// What is felt under a thumb on a trackpad.
    pub fn clicks(&self) -> Clicks {
        let all = |gain: i8| {
            let moves = Some(gain).filter(|_| self.pad_clicks_move);
            // Letting go is felt less, or it is like another press.
            Clicks { gain: [moves, moves, Some(gain), Some(gain), Some(gain - 8)], way: 0.14 }
        };
        match self.pad_clicks.as_str() {
            "off" => Clicks { gain: [None; 5], way: 0.14 },
            "weak" => all(-12),
            "strong" => all(4),
            // From -24 dB, hardly there, to 6, the most it can.
            "own" => Clicks { gain: self.own_clicks().map(|v| (v >= 1.0).then(|| (v.min(100.0) * 0.3 - 24.0).round() as i8)), way: self.pad_click_way.clamp(2.0, 25.0) / 50.0 },
            _ => all(-4),
        }
    }

    /// (right, left) stick modes.
    pub fn stick_modes(&self) -> (String, String) {
        let old = |side: &str| {
            if self.finger_stick == side || self.finger_stick == "both" { "finger" } else { "none" }.to_owned()
        };
        (
            self.stick_right.clone().unwrap_or_else(|| old("right")),
            self.stick_left.clone().unwrap_or_else(|| old("left")),
        )
    }

    /// Is anything set on this system?
    pub fn path_exists() -> bool {
        path().exists()
    }

    pub fn load() -> Config {
        let path = path();
        let Ok(text) = std::fs::read_to_string(&path) else { return Config::default() };
        match toml::from_str::<Config>(&text) {
            Ok(mut c) => {
                c.wallpaper = c.wallpaper.map(|p| expand(&p.to_string_lossy()));
                // Items newer than the user's list show till placed or hidden.
                for id in NEW_ITEMS {
                    if !c.bar_seen.iter().any(|s| s == id) && !c.bar_items.iter().any(|s| s == id) {
                        c.bar_items.push(id.to_string());
                    }
                    if let Some(game) = c.bar_items_game.as_mut().filter(|_| !crate::bar::FOR_MOUSE.contains(&id))
                        && !c.bar_seen.iter().any(|s| s == id)
                        && !game.iter().any(|s| s == id)
                    {
                        game.push(id.to_string());
                    }
                }
                c
            }
            Err(e) => {
                log::warn!("{}: {e}", path.display());
                Config::default()
            }
        }
    }

    /// With the HUD of this game, if it has its own.
    pub fn hud_of(&self, exe: &str) -> Config {
        let own = self.hud_games.get(exe).and_then(|t| t.clone().try_into::<Config>().map_err(|e| log::warn!("hud of {exe}: {e}")).ok());
        let Some(o) = own else { return self.clone() };
        Config {
            hud: o.hud,
            hud_look: o.hud_look,
            hud_corner: o.hud_corner,
            hud_size: o.hud_size,
            hud_glass: o.hud_glass,
            hud_round: o.hud_round,
            hud_color: o.hud_color,
            hud_columns: o.hud_columns,
            hud_items: o.hud_items,
            hud_place: o.hud_place,
            ..self.clone()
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

/// How many of the shell's points an inch of the screen holds. Things are to
/// look of one size on a monitor and on the laptop beside it: of the same
/// millimetres, those on the laptop looked a fifth bigger. A handheld is held
/// closer still, and has little room; a TV is looked at from afar.
fn target_ppi(diag_in: f64) -> f64 {
    const AT: [(f64, f64); 4] = [(8.0, 210.0), (13.0, 130.0), (16.0, 115.0), (24.0, 96.0)];
    if diag_in <= AT[0].0 {
        return AT[0].1;
    }
    for w in AT.windows(2) {
        let ((d0, p0), (d1, p1)) = (w[0], w[1]);
        if diag_in <= d1 {
            return p0 + (p1 - p0) * (diag_in - d0) / (d1 - d0);
        }
    }
    let far = if diag_in > 36.0 { crate::screen::per_inch(diag_in) / crate::screen::per_inch(36.0) } else { 1.0 };
    AT[3].1 * far
}

/// What must be left of a screen's shorter side, points: the panel's windows
/// are to fit.
const ROOM: f64 = 600.0;
/// The shell is never smaller than this by itself: the text is to be read.
pub const LEAST: f64 = 0.8;

/// The parts of the shell that may have a size of their own.
pub const SIZED: &[&str] = &["bar_size", "bar_size_pc", "dash_size", "start_size", "card_zoom", "notes_game_size", "notes_pc_size", "panel_size"];

impl Config {
    /// This part (SIZED) is as big as the screen's setting says.
    pub fn as_screen(&self, part: &str) -> bool {
        !self.own_size.iter().any(|p| p == part)
    }

    /// The part's own size, in use or not.
    pub fn own_size_of(&self, part: &str) -> f32 {
        match part {
            "bar_size" => self.bar_size,
            "bar_size_pc" => self.bar_size_pc.unwrap_or(self.bar_size),
            "dash_size" => self.dash_size,
            "start_size" => self.start_size,
            "card_zoom" => self.card_zoom,
            "notes_game_size" => self.notes_game_size,
            "notes_pc_size" => self.notes_pc_size,
            "panel_size" => self.panel_size,
            _ => 1.0,
        }
    }

    /// The part's size on top of the zoom it has on the monitor
    /// (screen::ui). As the screen: as made.
    pub fn size_of(&self, part: &str) -> f32 {
        if self.as_screen(part) { Config::default().own_size_of(part) } else { self.own_size_of(part) }
    }

    /// The shell's own zoom on a monitor of `px` pixels (as Hyprland lays
    /// them out, its scale included) and `mm` millimetres.
    #[cfg(test)]
    fn ui_scale(&self, px: (f64, f64), hypr_scale: f64, mm: (f64, f64)) -> f32 {
        self.scale_by(1.0, LEAST, px, hypr_scale, mm)
    }

    /// The same with another size of the user's, `zoom`, and down to `least`.
    pub fn scale_by(&self, zoom: f32, least: f64, px: (f64, f64), hypr_scale: f64, mm: (f64, f64)) -> f32 {
        let fixed = match &self.ui_scale {
            toml::Value::Float(f) => Some(*f),
            toml::Value::Integer(i) => Some(*i as f64),
            _ => None,
        };
        if let Some(f) = fixed {
            return f.clamp(0.5, 4.0) as f32;
        }
        let (pw, ph) = mm;
        // Unknown size (projectors, some TVs): as laid out.
        if pw <= 0.0 || ph <= 0.0 || px.0 <= 0.0 {
            return zoom.clamp(0.5, 4.0);
        }
        // Across: whichever way it is turned, and the sides may be rounded.
        let diag = pw.hypot(ph) / 25.4;
        let ppi = px.0.hypot(px.1) / diag;
        // Hyprland's own scale already made things this much bigger.
        let scale = hypr_scale.max(0.1);
        let z = (ppi / target_ppi(diag) / scale).min(px.0.min(px.1) / scale / ROOM) * zoom as f64;
        ((z * 100.0).round() / 100.0).clamp(least, 4.0) as f32
    }
}

/// A monitor's refresh rate; `None`: Hyprland's again.
pub fn set_hz(id: &str, hz: Option<f64>) -> anyhow::Result<()> {
    let mut map = Config::load().hz;
    match hz {
        Some(h) => map.insert(id.to_owned(), (h * 100.0).round() / 100.0),
        None => map.remove(id),
    };
    let table: toml_edit::InlineTable = map.iter().map(|(k, v)| (k.as_str(), toml_edit::Value::from(*v))).collect();
    set("hz", toml_edit::value(table))
}

/// The size of the shell's menus on a monitor in a profile.
pub fn set_menu_zoom(game: bool, id: &str, zoom: f64) -> anyhow::Result<()> {
    let cfg = Config::load();
    let mut map = if game { cfg.menu_zoom_game } else { cfg.menu_zoom };
    map.insert(id.to_owned(), (zoom * 100.0).round() / 100.0);
    let table: toml_edit::InlineTable = map.iter().map(|(k, v)| (k.as_str(), toml_edit::Value::from(*v))).collect();
    set(if game { "menu_zoom_game" } else { "menu_zoom" }, toml_edit::value(table))
}

/// A part of the shell is as big as the screen's setting says, or has its own size.
pub fn set_as_screen(part: &str, on: bool) -> anyhow::Result<()> {
    anyhow::ensure!(SIZED.contains(&part), "no such part: {part}");
    let mut own = Config::load().own_size;
    own.retain(|p| p != part);
    if !on {
        own.push(part.to_owned());
    }
    set("own_size", toml_edit::value(own.iter().map(String::as_str).collect::<toml_edit::Array>()))
}

/// Where and how wide the keyboard is on a monitor.
pub fn set_osk_on(id: &str, at: [f64; 3]) -> anyhow::Result<()> {
    let mut map = Config::load().osk_on;
    map.insert(id.to_owned(), at);
    let list = |v: &[f64; 3]| v.iter().map(|x| (x * 1000.0).round() / 1000.0).collect::<toml_edit::Array>();
    let table: toml_edit::InlineTable = map.iter().map(|(k, v)| (k.as_str(), toml_edit::Value::from(list(v)))).collect();
    set("osk_on", toml_edit::value(table))
}

/// Where a monitor is to the first one.
pub fn set_place(id: &str, side: &str) -> anyhow::Result<()> {
    let mut map = Config::load().place;
    map.insert(id.to_owned(), side.to_owned());
    let table: toml_edit::InlineTable = map.iter().map(|(k, v)| (k.as_str(), toml_edit::Value::from(v.as_str()))).collect();
    set("place", toml_edit::value(table))
}

/// A monitor's scale in a profile; `None`: by itself again.
pub fn set_scale(pc: bool, id: &str, scale: Option<f64>) -> anyhow::Result<()> {
    let cfg = Config::load();
    let mut map = if pc { cfg.scale_pc } else { cfg.scale_game };
    match scale {
        Some(s) => map.insert(id.to_owned(), (s * 10000.0).round() / 10000.0),
        None => map.remove(id),
    };
    // On one line: a table of its own at the end would take in the keys
    // added after it.
    let table: toml_edit::InlineTable = map.iter().map(|(k, v)| (k.as_str(), toml_edit::Value::from(*v))).collect();
    set(if pc { "scale_pc" } else { "scale_game" }, toml_edit::value(table))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dock() -> BarSide {
        Config::default().bar_side(false)
    }

    #[test]
    fn the_dock_of_old_settings() {
        let mut d = dock();
        assert_eq!(d.count(), 3);
        assert_eq!(d.group(0), ["start", "spaces", "mode"]);
        assert_eq!(d.group(1), ["clock"]);
        assert_eq!([0, 1, 2].map(|i| d.align(i)), [Align::Left, Align::Center, Align::Right]);
        d.places.insert("tray".into(), "left".into());
        assert_eq!(d.part_of("tray"), 0);
        // More parts: the middle stays the middle, the right the last.
        d.split(5);
        assert_eq!((d.part_of("clock"), d.part_of("battery"), d.part_of("tray")), (2, 4, 0));
        assert_eq!([0, 1, 2, 3, 4].map(|i| d.align(i)), [Align::Left, Align::Center, Align::Center, Align::Center, Align::Right]);
    }

    #[test]
    fn placing_on_the_dock() {
        let mut d = dock();
        d.split(5);
        d.put("clock", 1, 0);
        d.put("battery", 1, 0);
        d.put("tdp", 1, 9);
        assert_eq!(d.group(1), ["battery", "clock", "tdp"]);
        assert_eq!(d.spot("clock"), Some((1, 1)));
        // Within its part, counted without itself.
        d.put("battery", 1, 1);
        assert_eq!(d.group(1), ["clock", "battery", "tdp"]);
        d.take("clock");
        assert_eq!((d.spot("clock"), d.part_of("clock")), (None, 1));
        // To one part and back nothing with a word for its place is lost.
        let mut one = dock();
        one.split(1);
        one.put("panel", 0, 0);
        assert_eq!((one.group(0).len(), one.group(0)[0]), (one.items.len(), "panel"));
        one.split(3);
        assert_eq!((one.part_of("clock"), one.part_of("panel")), (1, 2));
    }

    #[test]
    fn alignment_of_the_parts() {
        let mut d = dock();
        d.set_align(1, Align::Left);
        d.set_align(2, Align::Right);
        assert_eq!(d.aligns, ["", "left", ""]);
        d.split(5);
        assert_eq!((d.align(2), d.align(1)), (Align::Left, Align::Center));
        d.split(2);
        assert_eq!((d.align(0), d.align(1)), (Align::Left, Align::Right));
        // A number too big for the parts there are: the last one.
        d.places.insert("tdp".into(), "7".into());
        assert_eq!(d.part_of("tdp"), 1);
    }

    #[test]
    fn sizes_as_the_screen() {
        let mut c = Config { bar_size: 1.2, bar_size_pc: Some(1.6), ..Config::default() };
        assert_eq!((c.bar_side(true).size, c.bar_side(false).size), (1.0, 1.0));
        c.own_size = vec!["bar_size_pc".into()];
        assert_eq!((c.bar_side(true).size, c.bar_side(false).size), (1.0, 1.6));
        // Not set apart yet: the game one's.
        c.bar_size_pc = None;
        assert_eq!(c.bar_side(false).size, 1.2);
        c.notes_pc_size = 0.8;
        assert_eq!(c.size_of("notes_pc_size"), 1.0);
    }

    #[test]
    fn ui_scale_by_size() {
        let c = Config::default();
        // ROG Ally: 7", 1080p.
        assert_eq!(c.ui_scale((1920.0, 1080.0), 1.0, (150.0, 90.0)), 1.52);
        // The same at Hyprland scale 1.5: little left to do.
        assert_eq!(c.ui_scale((1920.0, 1080.0), 1.5, (150.0, 90.0)), 1.02);
        // Points an inch: one for the monitors, whatever their scale; the
        // laptop beside them a fifth smaller, at any scale too.
        let desk = [
            ((1920.0, 1080.0), 1.0, (531.0, 299.0), 96.0),
            ((3840.0, 2160.0), 1.0, (597.0, 336.0), 96.0),
            ((3440.0, 1440.0), 1.0, (797.0, 334.0), 96.0),
            ((2560.0, 1600.0), 1.6, (340.0, 220.0), 115.3),
            ((1600.0, 2560.0), 1.3333, (220.0, 340.0), 115.3),
        ];
        type Two = (f64, f64);
        let desk: [(Two, f64, Two, f64); 5] = desk;
        for (px, scale, mm, want) in desk {
            let ppi = px.0.hypot(px.1) / (mm.0.hypot(mm.1) / 25.4);
            let got = ppi / (c.ui_scale(px, scale, mm) as f64 * scale);
            assert!((got / want - 1.0).abs() < 0.01, "{px:?}: {got}");
        }
        // A TV across the room: bigger, but all of a window fits.
        assert_eq!(c.ui_scale((3840.0, 2160.0), 1.0, (1210.0, 680.0)), 2.98);
        // Unknown size.
        assert_eq!(c.ui_scale((1920.0, 1080.0), 1.0, (0.0, 0.0)), 1.0);
    }
}

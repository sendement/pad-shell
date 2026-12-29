//! Guide tap / Guide chords as a pure state machine: buttons and time in,
//! actions out. No I/O here, so it is unit-tested below.

use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Btn {
    Guide,
    A,
    B,
    X,
    Y,
    L1,
    R1,
    L2,
    R2,
    L3,
    R3,
    Up,
    Down,
    Left,
    Right,
    Start,
    Select,
    /// The Ally's right ASUS button (Armoury Crate).
    Quick,
    /// Its left one (Command Center): the apps menu in the PC profile (main.rs), nothing
    /// in the game one; with Guide held, Steam's Guide.
    Center,
    Quick2,
    Osk,
    Screenshot,
    /// The back paddles (Ally: KEY_F14, KEY_F15 on its keyboard device).
    Paddle1,
    Paddle2,
    /// The lower two of a pad that has four.
    Paddle3,
    Paddle4,
}

impl Btn {
    /// Event names of InputPlumber's DBus target device.
    pub fn from_ui(name: &str) -> Option<Btn> {
        Some(match name {
            "ui_guide" => Btn::Guide,
            "ui_accept" => Btn::A,
            "ui_back" => Btn::B,
            // InputPlumber names buttons by position (North = context,
            // West = act on), but on the Ally the kernel reports Xbox Y as
            // BTN_Y = BTN_WEST and X as BTN_X = BTN_NORTH, so they come
            // swapped. Checked on the Ally 12-16; other pads may differ.
            "ui_action" => Btn::Y,
            "ui_context" => Btn::X,
            "ui_l1" => Btn::L1,
            "ui_r1" => Btn::R1,
            "ui_l2" => Btn::L2,
            "ui_r2" => Btn::R2,
            "ui_l3" => Btn::L3,
            "ui_r3" => Btn::R3,
            "ui_up" => Btn::Up,
            "ui_down" => Btn::Down,
            "ui_left" => Btn::Left,
            "ui_right" => Btn::Right,
            "ui_option" => Btn::Start,
            "ui_select" => Btn::Select,
            "ui_quick" => Btn::Quick,
            "ui_quick2" => Btn::Quick2,
            "ui_osk" => Btn::Osk,
            "ui_screenshot" => Btn::Screenshot,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    Left,
    Right,
    Up,
    Down,
}

impl Dir {
    pub fn name(self) -> &'static str {
        match self {
            Dir::Left => "left",
            Dir::Right => "right",
            Dir::Up => "up",
            Dir::Down => "down",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Menu,
    /// The launcher (workspace 1).
    Home,
    QuickSettings,
    /// The same panel at sleep, restart and power off.
    PowerMenu,
    /// The same panel at this page; as the window.
    Panel(&'static str),
    Settings,
    /// The player: "play", "next", "prev".
    Media(&'static str),
    Sleep,
    WsPrev,
    WsNext,
    MovePrev,
    MoveNext,
    Focus(Dir),
    Fullscreen,
    /// The whole workspace, the dock left in sight.
    Maximize,
    /// The window a place that way among the others.
    MoveWin(Dir),
    /// The border between windows moved that way.
    Resize(Dir),
    /// To the window in focus before.
    LastWindow,
    /// The microphone off or on again.
    MicMute,
    /// The numbers over a game (src/hud.rs), there or away.
    Hud,
    /// So many percent up or down.
    Level(crate::quick::Level, i8),
    FloatToggle,
    /// The canvas: windows keep together, or stay where they are.
    CanvasMode,
    Close,
    Osk,
    PointerMode,
    PresetNext,
    ProfileToggle,
    Screenshot,
    /// Recording the screen (src/record.rs): on or off; a pause in it.
    Record,
    RecordPause,
    /// PC layout on or off: the pad as keyboard and mouse.
    Desk,
    /// An empty workspace, or back from it.
    ShowDesktop,
    /// Back to the workspace before (the app used last).
    Previous,
    /// The next keyboard layout, on all the keyboards alike.
    Layout,
    /// The buttons programs do not get while the shell has them, pressed for
    /// them: Xbox + A (Steam's side panel) and the Xbox button itself.
    PassQuick,
    PassGuide,
    /// The lock screen, now.
    Lock,
    /// The screen dark, all else going on; a button lights it again.
    ScreenOff,
    /// The keyboard to the docks, or back (src/docks.rs).
    Dock,
    /// All the hotkeys on one screen (src/help.rs), there or away.
    Help,
    /// The apps menu of the PC profile, open or shut.
    StartMenu,
    /// The first start's screens once more (src/intro.rs).
    Intro,
    /// To this workspace (the dock's dots).
    WsGo(i64),
    /// The focus, or the window in it, to the next monitor.
    OtherMonitor,
    /// The hidden desk, there or away; the window in focus to it or back.
    Hidden,
    HideWindow,
    SendMonitor,
    /// A program or a script of the user's (see `hotkeys`).
    Open(&'static str),
    /// A finger for the reader (`prints::FINGERS`): taught to it, or away.
    Print(bool, u8),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Out {
    Do(Action),
    /// Give the pad back to games (InputPlumber InterceptMode::Pass).
    Release,
}

/// Guide + this button. B is not here: it is a hold (see `Chords::hold`).
pub fn chord(b: Btn) -> Option<Action> {
    Some(match b {
        Btn::L1 => Action::WsPrev,
        Btn::R1 => Action::WsNext,
        Btn::L2 => Action::MovePrev,
        Btn::R2 => Action::MoveNext,
        Btn::Up => Action::Focus(Dir::Up),
        Btn::Down => Action::Focus(Dir::Down),
        Btn::Left => Action::Focus(Dir::Left),
        Btn::Right => Action::Focus(Dir::Right),
        Btn::A => Action::Fullscreen,
        Btn::X => Action::FloatToggle,
        Btn::Y => Action::Osk,
        Btn::R3 => Action::PointerMode,
        Btn::L3 => Action::PresetNext,
        Btn::Start => Action::QuickSettings,
        Btn::Select => Action::ProfileToggle,
        Btn::Quick => Action::PassQuick,
        Btn::Center => Action::PassGuide,
        _ => return None,
    })
}

/// Buttons that act on their own, without Guide (device extra buttons).
fn single(b: Btn) -> Option<Action> {
    Some(match b {
        Btn::Quick => Action::QuickSettings,
        Btn::Quick2 | Btn::Screenshot => Action::Screenshot,
        Btn::Osk => Action::Osk,
        _ => return None,
    })
}

pub struct Timing {
    pub tap: Duration,
    pub hold: Duration,
    /// In games the switcher opens on holding Guide this long (a tap
    /// does nothing there, so it is not opened by accident).
    pub menu_hold: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Timing {
            tap: Duration::from_millis(300),
            hold: Duration::from_millis(800),
            menu_hold: Duration::from_millis(500),
        }
    }
}

#[derive(Default)]
pub struct Chords {
    pub timing: Timing,
    /// When Guide went down, while it is held.
    guide: Option<Instant>,
    /// A chord fired during this Guide hold: its release is not a tap.
    used: bool,
    /// Guide+B held since: closes the window once `timing.hold` passes.
    hold: Option<Instant>,
    /// This Guide press opens the menu by holding, not by a tap (a game
    /// is on screen). Set before the press reaches `event`.
    pub menu_by_hold: bool,
    /// What the user has given to buttons; the rest as built in.
    pub binds: std::collections::HashMap<Btn, Option<Action>>,
}

impl Chords {
    pub fn event(&mut self, b: Btn, pressed: bool, now: Instant) -> Vec<Out> {
        let mut out = Vec::new();
        match (b, pressed) {
            (Btn::Guide, true) => {
                self.guide = Some(now);
                self.used = false;
                self.hold = None;
            }
            (Btn::Guide, false) => {
                if let Some(t) = self.guide.take()
                    && !self.used
                    && !self.menu_by_hold
                    && now.duration_since(t) < self.timing.tap
                {
                    out.push(Out::Do(Action::Menu));
                }
                self.hold = None;
                out.push(Out::Release);
            }
            (b, true) if self.guide.is_some() => {
                self.used = true;
                if b == Btn::B {
                    self.hold = Some(now);
                } else if let Some(a) = self.binds.get(&b).copied().unwrap_or_else(|| chord(b)).or_else(|| single(b)) {
                    out.push(Out::Do(a));
                }
            }
            (Btn::B, false) => self.hold = None,
            (b, true) => {
                if let Some(a) = single(b) {
                    out.push(Out::Do(a));
                } else {
                    // Input reached us without Guide held: the pad is stuck
                    // in interception (lost Guide release?). Hand it back.
                    out.push(Out::Release);
                }
            }
            _ => {}
        }
        out
    }

    pub fn guide_held(&self) -> bool {
        self.guide.is_some()
    }

    fn menu_deadline(&self) -> Option<Instant> {
        match self.guide {
            Some(t) if self.menu_by_hold && !self.used => Some(t + self.timing.menu_hold),
            _ => None,
        }
    }

    pub fn deadline(&self) -> Option<Instant> {
        let close = self.hold.map(|t| t + self.timing.hold);
        match (close, self.menu_deadline()) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
    }

    pub fn tick(&mut self, now: Instant) -> Vec<Out> {
        let mut out = Vec::new();
        if let Some(d) = self.menu_deadline()
            && now >= d
        {
            // Held long enough: open the menu now, while still held.
            self.used = true;
            out.push(Out::Do(Action::Menu));
        }
        if let Some(t) = self.hold
            && now >= t + self.timing.hold
        {
            self.hold = None;
            out.push(Out::Do(Action::Close));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(t0: Instant, n: u64) -> Instant {
        t0 + Duration::from_millis(n)
    }

    #[test]
    fn tap_opens_menu() {
        let mut c = Chords::default();
        let t = Instant::now();
        assert!(c.event(Btn::Guide, true, t).is_empty());
        assert_eq!(
            c.event(Btn::Guide, false, ms(t, 120)),
            vec![Out::Do(Action::Menu), Out::Release]
        );
    }

    #[test]
    fn extra_button_with_guide_is_for_programs() {
        let mut c = Chords::default();
        let t = Instant::now();
        assert_eq!(c.event(Btn::Quick, true, t), vec![Out::Do(Action::QuickSettings)]);
        c.event(Btn::Guide, true, ms(t, 100));
        assert_eq!(c.event(Btn::Quick, true, ms(t, 150)), vec![Out::Do(Action::PassQuick)]);
        assert_eq!(c.event(Btn::Center, true, ms(t, 200)), vec![Out::Do(Action::PassGuide)]);
        assert_eq!(c.event(Btn::Guide, false, ms(t, 250)), vec![Out::Release]);
    }

    #[test]
    fn long_guide_alone_is_nothing() {
        let mut c = Chords::default();
        let t = Instant::now();
        c.event(Btn::Guide, true, t);
        assert_eq!(c.event(Btn::Guide, false, ms(t, 900)), vec![Out::Release]);
    }

    #[test]
    fn chord_fires_each_press_and_suppresses_tap() {
        let mut c = Chords::default();
        let t = Instant::now();
        c.event(Btn::Guide, true, t);
        assert_eq!(c.event(Btn::R1, true, ms(t, 50)), vec![Out::Do(Action::WsNext)]);
        assert!(c.event(Btn::R1, false, ms(t, 80)).is_empty());
        assert_eq!(c.event(Btn::R1, true, ms(t, 120)), vec![Out::Do(Action::WsNext)]);
        assert_eq!(c.event(Btn::Guide, false, ms(t, 150)), vec![Out::Release]);
    }

    #[test]
    fn close_needs_hold() {
        let mut c = Chords::default();
        let t = Instant::now();
        c.event(Btn::Guide, true, t);
        c.event(Btn::B, true, ms(t, 10));
        assert!(c.tick(ms(t, 500)).is_empty());
        c.event(Btn::B, false, ms(t, 600));
        assert!(c.tick(ms(t, 2000)).is_empty(), "released early: no close");

        c.event(Btn::B, true, ms(t, 2100));
        assert_eq!(c.deadline(), Some(ms(t, 2900)));
        assert_eq!(c.tick(ms(t, 2900)), vec![Out::Do(Action::Close)]);
        assert!(c.tick(ms(t, 3500)).is_empty(), "fires once");
    }

    #[test]
    fn guide_release_cancels_close() {
        let mut c = Chords::default();
        let t = Instant::now();
        c.event(Btn::Guide, true, t);
        c.event(Btn::B, true, ms(t, 10));
        c.event(Btn::Guide, false, ms(t, 200));
        assert!(c.tick(ms(t, 1000)).is_empty());
    }

    #[test]
    fn in_game_tap_does_nothing_hold_opens() {
        let mut c = Chords { menu_by_hold: true, ..Default::default() };
        let t = Instant::now();
        c.event(Btn::Guide, true, t);
        assert_eq!(c.event(Btn::Guide, false, ms(t, 120)), vec![Out::Release]);

        c.event(Btn::Guide, true, ms(t, 1000));
        assert_eq!(c.deadline(), Some(ms(t, 1500)));
        assert!(c.tick(ms(t, 1400)).is_empty());
        assert_eq!(c.tick(ms(t, 1500)), vec![Out::Do(Action::Menu)]);
        assert!(c.tick(ms(t, 1600)).is_empty(), "opens once");
        assert_eq!(c.event(Btn::Guide, false, ms(t, 1700)), vec![Out::Release]);
    }

    #[test]
    fn in_game_chord_before_hold_is_a_chord() {
        let mut c = Chords { menu_by_hold: true, ..Default::default() };
        let t = Instant::now();
        c.event(Btn::Guide, true, t);
        assert_eq!(c.event(Btn::R1, true, ms(t, 200)), vec![Out::Do(Action::WsNext)]);
        assert_eq!(c.deadline(), None);
        assert!(c.tick(ms(t, 900)).is_empty());
    }

    #[test]
    fn stray_input_releases_pad() {
        let mut c = Chords::default();
        assert_eq!(c.event(Btn::A, true, Instant::now()), vec![Out::Release]);
    }

    #[test]
    fn extra_buttons_work_alone() {
        let mut c = Chords::default();
        assert_eq!(
            c.event(Btn::Quick, true, Instant::now()),
            vec![Out::Do(Action::QuickSettings)]
        );
    }
}

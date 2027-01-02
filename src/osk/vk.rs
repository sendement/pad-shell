//! Typing into whatever window has the focus, through the compositor's
//! virtual keyboard (zwp_virtual_keyboard_v1), the way wtype does: our own
//! keymap with a key for every character typed so far, so any text comes
//! out the same whatever layout the system has.

use std::io::Write;
use std::os::fd::{AsFd, FromRawFd, OwnedFd};
use std::time::Instant;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Dispatch, QueueHandle};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};

/// Keys with a meaning of their own: (evdev code + 8, keysym).
const FIXED: [(u32, &str); 11] = [
    (9, "Escape"),
    (22, "BackSpace"),
    (23, "Tab"),
    (36, "Return"),
    (37, "Control_L"),
    (50, "Shift_L"),
    (64, "Alt_L"),
    (111, "Up"),
    (113, "Left"),
    (114, "Right"),
    (116, "Down"),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Special {
    BackSpace,
    Tab,
    Return,
    Up,
    Left,
    Right,
    Down,
    Escape,
}

impl Special {
    fn code(self) -> u32 {
        match self {
            Special::BackSpace => 22,
            Special::Tab => 23,
            Special::Return => 36,
            Special::Up => 111,
            Special::Left => 113,
            Special::Right => 114,
            Special::Down => 116,
            Special::Escape => 9,
        }
    }
}

/// Modifier masks of the "complete" compat map: Control, Mod1 (Alt).
pub const SHIFT: u32 = 1;
pub const CTRL: u32 = 4;
pub const ALT: u32 = 8;
/// Mod2, Num Lock: never held, only passed on as it is.
const NUM: u32 = 16;

pub struct Vk {
    kb: ZwpVirtualKeyboardV1,
    /// Characters with a key of their own, in the order the codes go.
    chars: Vec<char>,
    /// Codes for characters: every code but the fixed ones.
    free: Vec<u32>,
    uploaded: bool,
    start: Instant,
}

impl Vk {
    pub fn new<D>(manager: &ZwpVirtualKeyboardManagerV1, seat: &WlSeat, qh: &QueueHandle<D>) -> Vk
    where
        D: Dispatch<ZwpVirtualKeyboardV1, ()> + 'static,
    {
        let kb = manager.create_virtual_keyboard(seat, qh, ());
        let free = (10..=255).filter(|c| !FIXED.iter().any(|(f, _)| f == c)).collect();
        let mut vk = Vk { kb, chars: Vec::new(), free, uploaded: false, start: Instant::now() };
        vk.upload();
        vk
    }

    fn keymap(&self) -> String {
        let mut codes = String::new();
        let mut syms = String::new();
        let mut add = |code: u32, sym: &str| {
            codes += &format!("    <K{code}> = {code};\n");
            syms += &format!("    key <K{code}> {{ [ {sym} ] }};\n");
        };
        for (code, sym) in FIXED {
            add(code, sym);
        }
        for (i, c) in self.chars.iter().enumerate() {
            add(self.free[i], &format!("U{:04X}", *c as u32));
        }
        format!(
            "xkb_keymap {{\n  xkb_keycodes \"pad-shell\" {{\n    minimum = 8;\n    maximum = 255;\n{codes}  }};\n  \
             xkb_types \"pad-shell\" {{ include \"complete\" }};\n  \
             xkb_compatibility \"pad-shell\" {{ include \"complete\" }};\n  \
             xkb_symbols \"pad-shell\" {{\n{syms}    modifier_map Control {{ <K37> }};\n    \
             modifier_map Shift {{ <K50> }};\n    modifier_map Mod1 {{ <K64> }};\n  }};\n}};\n"
        )
    }

    fn upload(&mut self) {
        let text = self.keymap();
        let Some(fd) = memfd(&text) else {
            log::warn!("osk: no memfd for the keymap");
            return;
        };
        // XKB_V1; the size counts the terminating NUL.
        self.kb.keymap(1, fd.as_fd(), text.len() as u32 + 1);
        self.uploaded = true;
    }

    fn time(&self) -> u32 {
        self.start.elapsed().as_millis() as u32
    }

    fn tap(&self, code: u32, mods: u32) {
        let t = self.time();
        let locked = if crate::locks::num() { NUM } else { 0 };
        self.kb.modifiers(mods, 0, locked, 0);
        self.kb.key(t, code - 8, 1);
        self.kb.key(t + 1, code - 8, 0);
        if mods != 0 {
            self.kb.modifiers(0, 0, locked, 0);
        }
    }

    /// The key that types `c`, added to the keymap if new.
    fn code_of(&mut self, c: char) -> u32 {
        if let Some(i) = self.chars.iter().position(|&x| x == c) {
            return self.free[i];
        }
        if self.chars.len() >= self.free.len() {
            // Full: start over with only this one.
            self.chars.clear();
        }
        self.chars.push(c);
        self.upload();
        self.free[self.chars.len() - 1]
    }

    /// Type text, with these modifiers held (Ctrl + c and the like).
    pub fn text(&mut self, s: &str, mods: u32) {
        for c in s.chars() {
            match c {
                '\n' => self.tap(Special::Return.code(), mods),
                '\t' => self.tap(Special::Tab.code(), mods),
                c => {
                    let code = self.code_of(c);
                    self.tap(code, mods);
                }
            }
        }
    }

    pub fn key(&self, k: Special, mods: u32) {
        if self.uploaded {
            self.tap(k.code(), mods);
        }
    }
}

impl Drop for Vk {
    fn drop(&mut self) {
        self.kb.destroy();
    }
}

fn memfd(text: &str) -> Option<OwnedFd> {
    let name = c"pad-shell-keymap";
    let raw = unsafe { libc::memfd_create(name.as_ptr(), libc::MFD_CLOEXEC) };
    if raw < 0 {
        return None;
    }
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    let mut f = std::fs::File::from(fd);
    f.write_all(text.as_bytes()).ok()?;
    f.write_all(&[0]).ok()?;
    Some(f.into())
}

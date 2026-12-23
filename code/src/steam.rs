//! Steam Controller of 2026: it is no gamepad to the kernel while the shell
//! or Steam has it open, so its own reports are read (as the shell does,
//! src/steampad.rs). Unlike a grab this keeps nobody else from hearing it.

use crate::entry::In;

const VALVE: u32 = 0x28de;
/// By wire, by Bluetooth.
const PADS: [u32; 2] = [0x1302, 0x1303];
/// A puck: a controller's reports come from one of these interfaces.
const PUCKS: [u32; 2] = [0x1304, 0x1305];

const GUIDE: u32 = 1 << 16;
/// Bits of a report, in the order of the code's symbols; the triggers last.
const SYMS: [u32; 10] = [13, 10, 12, 11, 0, 1, 2, 3, 19, 9];

/// Of a hidraw node: Some(is it surely a controller), None: something else.
pub fn is(uevent: &str) -> Option<bool> {
    let of = |k: &str| uevent.lines().find_map(|l| l.strip_prefix(k));
    let mut id = of("HID_ID=")?.split(':').skip(1).map(|h| u32::from_str_radix(h, 16));
    let (v, p) = (id.next()?.ok()?, id.next()?.ok()?);
    let face = || of("HID_PHYS=").and_then(|p| p.rsplit_once("/input")?.1.parse::<u32>().ok());
    match v == VALVE {
        true if PADS.contains(&p) => Some(true),
        true if PUCKS.contains(&p) && face().is_some_and(|f| (2..=5).contains(&f)) => Some(false),
        _ => None,
    }
}

/// What is held: None till the first report.
#[derive(Default)]
pub struct Held(Option<(u32, [bool; 2])>);

impl Held {
    pub fn heard(&self) -> bool {
        self.0.is_some()
    }

    /// What this report presses. `fresh`: the first one says what was held
    /// before the code was asked for; later it is a press, or the pad was
    /// just turned on, by its Guide.
    pub fn feed(&mut self, r: &[u8], fresh: bool) -> Vec<In> {
        if !matches!(r.first(), Some(0x42 | 0x45 | 0x47)) || r.len() < 18 {
            return Vec::new();
        }
        let now = u32::from_le_bytes([r[2], r[3], r[4], r[5]]);
        let (was, pulled) = match self.0 {
            Some(w) => w,
            None if fresh => (now, [true; 2]),
            None => (now & GUIDE, [false; 2]),
        };
        let part = |i: usize| i16::from_le_bytes([r[6 + i * 2], r[7 + i * 2]]) as f32 / 32767.0;
        // The same give as `entry::Axes` has.
        let trig = [0, 1].map(|i| part(i) > if pulled[i] { 0.3 } else { 0.6 });
        self.0 = Some((now, trig));
        let new = now & !was;
        let on = |b: u32| new >> b & 1 == 1;
        let mut out: Vec<In> = SYMS.iter().enumerate().filter(|(_, b)| on(**b)).map(|(i, _)| In::Sym(i as u8)).collect();
        out.extend((0..2).filter(|i| trig[*i] && !pulled[*i]).map(|i| In::Sym(10 + i as u8)));
        out.extend([(14, In::Erase), (6, In::Done), (16, In::Password)].into_iter().filter(|x| on(x.0)).map(|x| x.1));
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(bits: &[u32], trig: [i16; 2]) -> Vec<u8> {
        let mut r = vec![0u8; 46];
        r[0] = 0x42;
        r[2..6].copy_from_slice(&bits.iter().fold(0u32, |a, b| a | 1 << b).to_le_bytes());
        r[6..8].copy_from_slice(&trig[0].to_le_bytes());
        r[8..10].copy_from_slice(&trig[1].to_le_bytes());
        r
    }

    #[test]
    fn twelve_symbols_each_once_a_press() {
        let mut h = Held::default();
        assert!(h.feed(&report(&[0], [0, 0]), true).is_empty(), "held before");
        let mut got = Vec::new();
        for b in SYMS {
            got.extend(h.feed(&report(&[], [0, 0]), false));
            got.extend(h.feed(&report(&[b], [0, 0]), false));
            got.extend(h.feed(&report(&[b], [0, 0]), false));
        }
        for t in [[10000, 0], [25000, 0], [15000, 0], [25000, 0], [0, 0], [0, 32767]] {
            got.extend(h.feed(&report(&[], t), false));
        }
        assert_eq!(got, (0..12).map(In::Sym).collect::<Vec<_>>());
        assert_eq!(h.feed(&report(&[6], [0, 0]), false), [In::Done]);
        assert_eq!(h.feed(&report(&[14], [0, 0]), false), [In::Erase]);
        assert_eq!(h.feed(&report(&[16], [0, 0]), false), [In::Password]);
        assert!(h.feed(&[0x41, 0, 1, 2], false).is_empty() && h.feed(&[], false).is_empty());
    }

    #[test]
    fn turned_on_by_guide() {
        let mut h = Held::default();
        assert!(h.feed(&report(&[16], [0, 0]), false).is_empty());
        assert_eq!(h.feed(&report(&[16, 0], [0, 0]), false), [In::Sym(4)]);
        // It was quiet: the first thing said is a press.
        assert_eq!(Held::default().feed(&report(&[1], [0, 0]), false), [In::Sym(5)]);
    }

    #[test]
    fn which_nodes() {
        assert_eq!(is("HID_ID=0003:000028DE:00001302\nHID_PHYS=usb-1/input0"), Some(true));
        assert_eq!(is("HID_ID=0005:000028DE:00001303\nHID_PHYS=aa:bb"), Some(true));
        assert_eq!(is("HID_ID=0003:000028DE:00001304\nHID_PHYS=usb-1/input3"), Some(false));
        assert_eq!(is("HID_ID=0003:000028DE:00001304\nHID_PHYS=usb-1/input0"), None);
        assert_eq!(is("HID_ID=0003:0000054C:00000CE6\nHID_PHYS=usb-1/input3"), None);
    }
}

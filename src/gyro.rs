//! Aiming by turning the pad: from a pad's gyroscope and accelerometer to how
//! far it was turned aside and up. What comes of that is `remap`'s, when is
//! it wanted too; the pads' threads read the sensors.
//!
//! Axes as the kernel and SDL have them, of a pad lying on a table: x to the
//! right, y up, z towards the one who holds it; turns go against the clock,
//! seen from the axis' end.

use std::sync::atomic::AtomicBool;

/// The game in front has a use for it; it is being used right now.
pub static WANTED: AtomicBool = AtomicBool::new(false);
pub static AIM: AtomicBool = AtomicBool::new(false);
/// The built-in pad is in hand, not one beside it.
pub static OWN: AtomicBool = AtomicBool::new(true);

type V3 = [f32; 3];

/// Degrees a second under which it is a hand's tremble more than a turn.
const CALM: f32 = 1.0;
/// A pad that lies still: how long, and how much its sensors may wander
/// (degrees a second, g).
const STILL: f32 = 1.0;
const WANDER: (f32, f32) = (0.7, 0.012);
/// No gyroscope is off by more.
const OFF: f32 = 5.0;

/// Sums for the mean and the spread of a time's readings.
#[derive(Debug, Clone, Copy, Default)]
struct Sum {
    n: f32,
    time: f32,
    sum: [f32; 6],
    sq: [f32; 6],
}

#[derive(Debug, Clone, Default)]
pub struct Motion {
    /// What the gyroscope shows of a pad that does not turn.
    bias: V3,
    /// Which way is up, for the pad; nought: not known yet.
    up: V3,
    sum: Sum,
}

/// Axes of a chip that has y away from the one who holds the pad and z up
/// (or of a screen: up along it, out of it), as those above.
pub fn as_pad([x, y, z]: V3) -> V3 {
    [x, z, -y]
}

fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn unit(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    if l > 0.0 { a.map(|x| x / l) } else { a }
}

impl Motion {
    /// A reading: degrees a second, g, seconds since the one before. `aims`:
    /// a slow turn is meant, not the sensor's own. Gives how far it was
    /// turned: to the right and up, in degrees.
    pub fn read(&mut self, gyro: V3, accel: V3, dt: f32, aims: bool) -> (f32, f32) {
        let dt = dt.clamp(0.0, 0.05);
        self.settle(gyro, accel, dt, aims);
        let w: V3 = std::array::from_fn(|i| gyro[i] - self.bias[i]);
        // Up stays where it is while the pad turns; weight puts it right.
        if self.up == [0.0; 3] {
            self.up = unit(accel);
        } else {
            let turn = cross(w.map(|x| x.to_radians() * dt), self.up);
            let g = dot(accel, accel).sqrt();
            let k = if (0.8..1.2).contains(&g) { (dt * 2.0).min(1.0) } else { 0.0 };
            let a = if g > 0.0 { accel.map(|x| x / g) } else { self.up };
            self.up = unit(std::array::from_fn(|i| {
                let was = self.up[i] - turn[i];
                was + (a[i] - was) * k
            }));
        }
        // Aside is about what is up, however the pad is held, and whether it
        // is turned like a plate or like a wheel: whatever of it is there.
        let world = w[1] * self.up[1] + w[2] * self.up[2];
        let aside = world.signum() * (world.abs() * 1.41).min(w[1].hypot(w[2]));
        let calm = (aside.hypot(w[0]) / CALM).min(1.0);
        (-aside * calm * dt, w[0] * calm * dt)
    }

    /// While it lies still, what its gyroscope shows is its own error.
    fn settle(&mut self, gyro: V3, accel: V3, dt: f32, aims: bool) {
        if aims {
            self.sum = Sum::default();
            return;
        }
        let s = &mut self.sum;
        s.n += 1.0;
        s.time += dt;
        for (i, v) in gyro.into_iter().chain(accel).enumerate() {
            s.sum[i] += v;
            s.sq[i] += v * v;
        }
        if s.time < STILL {
            return;
        }
        let s = std::mem::take(s);
        let mean = s.sum.map(|x| x / s.n);
        let quiet = (0..6).all(|i| {
            let most = if i < 3 { WANDER.0 } else { WANDER.1 };
            s.sq[i] / s.n - mean[i] * mean[i] < most * most
        });
        if s.n >= 20.0 && quiet && mean[..3].iter().all(|x| x.abs() < OFF) {
            self.bias = [mean[0], mean[1], mean[2]];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DT: f32 = 0.004;

    /// So long of the same.
    fn run(m: &mut Motion, gyro: V3, accel: V3, sec: f32, aims: bool) -> (f32, f32) {
        (0..(sec / DT).round() as usize).fold((0.0, 0.0), |s, _| {
            let (x, y) = m.read(gyro, accel, DT, aims);
            (s.0 + x, s.1 + y)
        })
    }

    fn near(a: (f32, f32), b: (f32, f32)) -> bool {
        (a.0 - b.0).abs() < 0.5 && (a.1 - b.1).abs() < 0.5
    }

    #[test]
    fn aside_and_up() {
        let flat = [0.0, 1.0, 0.0];
        let turned = |gyro, accel| run(&mut Motion::default(), gyro, accel, 0.5, true);
        // To the right is with the clock, seen from above.
        assert!(near(turned([0.0, -60.0, 0.0], flat), (30.0, 0.0)));
        assert!(near(turned([40.0, 0.0, 0.0], [0.0, 0.0, 0.0]), (0.0, 20.0)));
        // Held upright, its face to the one who holds it: about z then.
        assert!(near(turned([0.0, 0.0, -60.0], [0.0, 0.0, 1.0]), (30.0, 0.0)));
        // Rolled on its own long axis while flat: not a turn aside.
        assert!(near(turned([0.0, 0.0, -60.0], flat), (0.0, 0.0)));
        // Half way between, either way of turning will do, and as far.
        let half = unit([0.0, 1.0, 1.0]);
        for g in [[0.0, -60.0, 0.0], [0.0, 0.0, -60.0]] {
            let (x, _) = run(&mut Motion::default(), g, half, 0.1, true);
            assert!((5.5..6.1).contains(&x), "{x}");
        }
    }

    #[test]
    fn its_own_error_is_learnt_at_rest() {
        let mut m = Motion::default();
        let (off, flat) = ([0.4, -1.5, 0.3], [0.0, 1.0, 0.0]);
        run(&mut m, off, flat, 2.1, false);
        assert!(near(run(&mut m, off, flat, 5.0, false), (0.0, 0.0)));
        // A slow turn while aiming is a turn, not an error.
        let (x, _) = run(&mut m, [0.4, -4.5, 0.3], flat, 3.0, true);
        assert!((x - 9.0).abs() < 0.5, "{x}");
        // Nor is a pad in hands at rest.
        let mut m = Motion::default();
        for i in 0..1000 {
            m.read([3.0 * (i as f32 * 0.1).sin(), 2.0, 0.0], flat, DT, false);
        }
        assert_eq!(m.bias, [0.0; 3]);
    }
}

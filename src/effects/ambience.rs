// Tempo-synced delay and a Freeverb-style stereo reverb, both wet only.
// Reset is O(1): buffers are not cleared. "Samples since reset" counters make
// every read from before the reset point behave as silence.

use crate::engine::Stereo;

const DELAY_SMOOTHING: f32 = 0.015;
const ROOM_SMOOTHING: f32 = 0.03;
const MAX_FEEDBACK: f32 = 0.95;
const COMB_TIME: [f32; 8] = [1116., 1188., 1277., 1356., 1422., 1491., 1557., 1617.];
const ALLPASS_TIME: [f32; 4] = [556., 441., 341., 225.];
const COMB_SIZE: f32 = 1.5;
const STEREO_SPREAD: f32 = 23.;
const DC_POLE: f32 = 0.999;
const FEEDBACK_CEILING: f32 = 2.;
const FRAC_1_SQRT_8: f32 = 0.353_553_38;
// Wet return sits 6 dB under the dry path.
const REVERB_TRIM: f32 = 0.5;

// Both delay lines glide between taps. Wrap integer indices, not floats:
// a negative fractional position just below zero can round up to len.
fn tap(write: usize, len: usize, delay: &mut f32, target: f32, smooth: f32) -> (usize, usize, f32) {
    if *delay != target {
        let next = *delay + (target - *delay) * smooth;
        *delay = if next == *delay || (target - next).abs() < 0.01 {
            target
        } else {
            next
        };
    }
    let whole = *delay as usize;
    let i = if write >= whole {
        write - whole
    } else {
        write + len - whole
    };
    let prev = if i == 0 { len - 1 } else { i - 1 };
    (i, prev, *delay - whole as f32)
}

fn flush(x: f32) -> f32 {
    if x.abs() < 1e-20 { 0. } else { x }
}

pub(super) struct Delay {
    buf: Vec<Stereo>,
    write: usize,
    cap: f32,
    delay: f32,
    target: f32,
    smooth: f32,
    feedback: f32,
    frames_per_beat: f32,
    since: u32,
    primed: bool,
}

impl Delay {
    pub(super) fn new(rate: u32, bpm: f64) -> Self {
        let rate = rate.max(1) as f32;
        let bpm = bpm.clamp(20., 400.) as f32;
        let frames_per_beat = 60. * rate / bpm;
        // One beat is the longest supported tap.
        let cap = frames_per_beat.ceil();
        Self {
            buf: vec![[0.; 2]; cap as usize + 4],
            write: 0,
            cap,
            delay: 1.,
            target: 1.,
            smooth: 1. - (-1. / (DELAY_SMOOTHING * rate)).exp(),
            feedback: 0.,
            frames_per_beat,
            since: 0,
            primed: false,
        }
    }

    pub(super) fn set(&mut self, beats: f32, feedback: f32) {
        let samples = (beats.clamp(0., 1.) * self.frames_per_beat).round();
        let target = samples.clamp(1., self.cap);
        if !self.primed {
            self.delay = target;
            self.primed = true;
        }
        self.target = target;
        self.feedback = feedback.clamp(0., MAX_FEEDBACK);
    }

    pub(super) fn tick(&mut self, input: Stereo) -> Stereo {
        let len = self.buf.len();
        let (i0, i1, frac) = tap(self.write, len, &mut self.delay, self.target, self.smooth);
        let wet = if (self.since as f32) < self.delay {
            [0.; 2]
        } else {
            let a = self.buf[i0];
            let b = self.buf[i1];
            [a[0] + (b[0] - a[0]) * frac, a[1] + (b[1] - a[1]) * frac]
        };
        self.buf[self.write] = [
            flush(input[0] + wet[0] * self.feedback),
            flush(input[1] + wet[1] * self.feedback),
        ];
        self.write += 1;
        if self.write == len {
            self.write = 0;
        }
        self.since = (self.since + 1).min(len as u32);
        wet
    }

    pub(super) fn reset(&mut self) {
        self.since = 0;
        self.primed = false;
    }
}

struct Comb {
    buf: Vec<f32>,
    write: usize,
    base: f32,
    delay: f32,
    target: f32,
    smooth: f32,
    gain: f32,
    in_gain: f32,
    low: f32,
    dc_in: f32,
    dc_out: f32,
    since: u32,
}

impl Comb {
    fn new(base: f32, smooth: f32) -> Self {
        Self {
            buf: vec![0.; base.ceil() as usize + 4],
            write: 0,
            base,
            delay: base,
            target: base,
            smooth,
            gain: 0.,
            in_gain: 0.,
            low: 0.,
            dc_in: 0.,
            dc_out: 0.,
            since: 0,
        }
    }

    // Damped feedback comb with a DC blocker in the loop.
    fn tick(&mut self, input: f32, damp: f32) -> f32 {
        let len = self.buf.len();
        let (i0, i1, frac) = tap(self.write, len, &mut self.delay, self.target, self.smooth);
        let y = if (self.since as f32) < self.delay {
            0.
        } else {
            self.buf[i0] + (self.buf[i1] - self.buf[i0]) * frac
        };
        self.low = flush(y + (self.low - y) * damp);
        let hp = flush(self.low - self.dc_in + DC_POLE * self.dc_out);
        self.dc_in = self.low;
        self.dc_out = hp;
        self.buf[self.write] =
            input * self.in_gain + self.gain * hp.clamp(-FEEDBACK_CEILING, FEEDBACK_CEILING);
        self.write += 1;
        if self.write == len {
            self.write = 0;
        }
        self.since = (self.since + 1).min(len as u32);
        y
    }

    fn reset(&mut self) {
        self.since = 0;
        self.low = 0.;
        self.dc_in = 0.;
        self.dc_out = 0.;
    }
}

struct Allpass {
    buf: Vec<f32>,
    write: usize,
    since: u32,
}

// Schroeder allpass diffusion.
impl Allpass {
    fn new(frames: f32) -> Self {
        Self {
            buf: vec![0.; frames.round().max(1.) as usize],
            write: 0,
            since: 0,
        }
    }

    fn tick(&mut self, input: f32) -> f32 {
        let len = self.buf.len();
        let out = if self.since as usize >= len {
            self.buf[self.write]
        } else {
            0.
        };
        self.buf[self.write] = flush(input + out * 0.5);
        self.write += 1;
        if self.write == len {
            self.write = 0;
        }
        self.since = (self.since + 1).min(len as u32);
        out - input
    }

    fn reset(&mut self) {
        self.since = 0;
    }
}

pub(super) struct Reverb {
    combs: [[Comb; 8]; 2],
    allpass: [[Allpass; 4]; 2],
    damp: f32,
    rate: f32,
    last: [f32; 2],
    primed: bool,
}

impl Reverb {
    pub(super) fn new(rate: u32) -> Self {
        let rate = rate.max(1) as f32;
        let scale = rate / 44100.;
        let smooth = 1. - (-1. / (ROOM_SMOOTHING * rate)).exp();
        let spread = STEREO_SPREAD * scale;
        let combs = std::array::from_fn(|ch| {
            std::array::from_fn(|i| {
                let base = COMB_TIME[i] * COMB_SIZE * scale + if ch == 1 { spread } else { 0. };
                Comb::new(base, smooth)
            })
        });
        let allpass = std::array::from_fn(|ch| {
            std::array::from_fn(|i| {
                let frames = ALLPASS_TIME[i] * scale + if ch == 1 { spread } else { 0. };
                Allpass::new(frames)
            })
        });
        Self {
            combs,
            allpass,
            damp: 0.,
            rate,
            last: [-1.; 2],
            primed: false,
        }
    }

    pub(super) fn set(&mut self, room: f32, damping: f32, decay: f32) {
        let room = room.clamp(0., 1.);
        let damping = damping.clamp(0., 1.);
        let decay = decay.clamp(0.2, 8.);
        self.damp = damping * 0.85;
        if self.primed && self.last == [room, decay] {
            return;
        }
        self.last = [room, decay];
        // Room scales the comb lengths; decay sets each comb's RT60.
        let factor = 0.5 + 0.5 * room;
        let decay_frames = self.rate * decay;
        for ch in 0..2 {
            for comb in &mut self.combs[ch] {
                let target = (comb.base * factor).round().max(1.);
                comb.target = target;
                // g^(decay * rate / d) = 10^-3 reaches -60 dB after `decay` seconds.
                comb.gain = (-3. * std::f32::consts::LN_10 * target / decay_frames).exp();
                // Energy-normalised input keeps broadband wet level independent of decay.
                comb.in_gain = (1. - comb.gain * comb.gain).sqrt();
                if !self.primed {
                    comb.delay = target;
                }
            }
        }
        self.primed = true;
    }

    pub(super) fn tick(&mut self, input: Stereo) -> Stereo {
        let mut out = [0.; 2];
        for ch in 0..2 {
            let mut sum = 0.;
            for comb in &mut self.combs[ch] {
                sum += comb.tick(input[ch], self.damp);
            }
            let mut x = sum * FRAC_1_SQRT_8 * REVERB_TRIM;
            for allpass in &mut self.allpass[ch] {
                x = allpass.tick(x);
            }
            out[ch] = soft_clip(x);
        }
        out
    }

    pub(super) fn reset(&mut self) {
        for ch in &mut self.combs {
            for comb in ch {
                comb.reset();
            }
        }
        for ch in &mut self.allpass {
            for allpass in ch {
                allpass.reset();
            }
        }
        self.primed = false;
    }
}

// Sustained resonances are bounded without a hard discontinuity.
fn soft_clip(x: f32) -> f32 {
    let a = x.abs();
    if a <= 1. {
        x
    } else {
        let knee = 1. + (a - 1.) / a;
        if x < 0. { -knee } else { knee }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delay_echoes_follow_tempo_and_feedback() {
        let mut d = Delay::new(8000, 120.);
        d.set(0.25, 0.5);
        let out: Vec<Stereo> = (0..3500)
            .map(|n| d.tick(if n == 0 { [1., 0.5] } else { [0., 0.] }))
            .collect();
        assert_eq!(out[999], [0., 0.]);
        assert!((out[1000][0] - 1.).abs() < 1e-6);
        assert!((out[1000][1] - 0.5).abs() < 1e-6);
        assert!((out[2000][0] - 0.5).abs() < 1e-6);
        assert!((out[3000][0] - 0.25).abs() < 1e-6);
    }

    #[test]
    fn delay_rounds_taps_and_starts_immediately() {
        let mut d = Delay::new(8000, 120.);
        d.set(1. / 3., 0.);
        let out: Vec<Stereo> = (0..2500)
            .map(|n| d.tick(if n == 0 { [1., 1.] } else { [0., 0.] }))
            .collect();
        assert_eq!(out[1332], [0., 0.]);
        assert!((out[1333][0] - 1.).abs() < 1e-6);

        d.reset();
        d.set(0.5, 0.);
        let out: Vec<Stereo> = (0..2500)
            .map(|n| d.tick(if n == 0 { [1., 1.] } else { [0., 0.] }))
            .collect();
        assert_eq!(out[1999], [0., 0.]);
        assert!((out[2000][0] - 1.).abs() < 1e-6);
    }

    #[test]
    fn delay_tap_changes_slide_without_jumps() {
        let mut d = Delay::new(8000, 120.);
        d.set(0.25, 0.);
        let mut prev = 0.;
        let mut jump = 0f32;
        let mut last = 0.;
        for n in 0..4000 {
            if n == 1500 {
                d.set(0.5, 0.);
            }
            let y = d.tick([n as f32, 0.])[0];
            if n > 1500 {
                jump = jump.max((y - prev).abs());
            }
            prev = y;
            last = y;
        }
        assert!(jump < 12., "tap moved too abruptly: {jump}");
        assert!((last - 1999.).abs() < 2., "tap did not settle: {last}");
    }

    #[test]
    fn delay_reset_drops_stale_tail() {
        let mut d = Delay::new(8000, 120.);
        d.set(0.25, 0.9);
        for n in 0..1500 {
            d.tick(if n == 0 { [1., 1.] } else { [0., 0.] });
        }
        d.reset();
        let mut peak = 0f32;
        for _ in 0..6000 {
            let y = d.tick([0., 0.]);
            peak = peak.max(y[0].abs().max(y[1].abs()));
        }
        assert_eq!(peak, 0.);
    }

    #[test]
    fn delay_feedback_is_clamped() {
        let mut d = Delay::new(8000, 120.);
        d.set(0.25, 5.);
        let out: Vec<Stereo> = (0..2500)
            .map(|n| d.tick(if n == 0 { [1., 1.] } else { [0., 0.] }))
            .collect();
        assert!((out[1000][0] - 1.).abs() < 1e-6);
        assert!((out[2000][0] - MAX_FEEDBACK).abs() < 1e-6);
    }

    #[test]
    fn reverb_silence_and_reset_are_clean() {
        let mut r = Reverb::new(8000);
        r.set(0.5, 0.5, 1.);
        for _ in 0..2000 {
            assert_eq!(r.tick([0., 0.]), [0., 0.]);
        }
        for n in 0..3000 {
            r.tick(if n == 0 { [1., 1.] } else { [0., 0.] });
        }
        r.reset();
        let mut peak = 0f32;
        for _ in 0..6000 {
            let y = r.tick([0., 0.]);
            peak = peak.max(y[0].abs().max(y[1].abs()));
        }
        assert_eq!(peak, 0.);
    }

    #[test]
    fn reverb_impulse_is_diffuse_stereo() {
        let mut r = Reverb::new(8000);
        r.set(0.6, 0.3, 2.);
        let mut onset = None;
        let mut energy = 0.;
        let mut width = 0.;
        for n in 0..6000 {
            let y = r.tick(if n == 0 { [1., 1.] } else { [0., 0.] });
            if onset.is_none() && (y[0].abs() > 1e-6 || y[1].abs() > 1e-6) {
                onset = Some(n);
            }
            energy += y[0] * y[0] + y[1] * y[1];
            width += (y[0] - y[1]).abs();
        }
        let onset = onset.expect("no reverb response");
        assert!(onset > 50 && onset < 600, "unexpected onset {onset}");
        assert!(energy > 1e-3);
        assert!(width > 1e-2);
    }

    #[test]
    fn reverb_decay_sets_tail_length() {
        fn tail(decay: f32) -> f32 {
            let mut r = Reverb::new(8000);
            r.set(0.6, 0.35, decay);
            let mut energy = 0.;
            for n in 0..8000 {
                let y = r.tick(if n == 0 { [1., 1.] } else { [0., 0.] });
                if n >= 4000 {
                    energy += y[0] * y[0] + y[1] * y[1];
                }
            }
            energy
        }
        let short = tail(0.3);
        let long = tail(4.);
        assert!(long > 1e-5, "long tail vanished: {long}");
        assert!(short < long * 0.01, "short {short} long {long}");
    }

    #[test]
    fn reverb_damping_removes_highs() {
        fn highs(damping: f32) -> f32 {
            let mut r = Reverb::new(8000);
            r.set(0.6, damping, 2.);
            let mut prev = [0.; 2];
            let mut energy = 0.;
            for n in 0..4000 {
                let y = r.tick(if n == 0 { [1., 1.] } else { [0., 0.] });
                if n >= 800 {
                    energy += (y[0] - prev[0]).powi(2) + (y[1] - prev[1]).powi(2);
                }
                prev = y;
            }
            energy
        }
        let bright = highs(0.);
        let dark = highs(0.9);
        assert!(bright > 1e-4, "no highs to damp: {bright}");
        assert!(dark * 4. < bright, "dark {dark} bright {bright}");
    }

    #[test]
    fn reverb_room_moves_onset() {
        fn onset(room: f32) -> usize {
            let mut r = Reverb::new(8000);
            r.set(room, 0.2, 1.5);
            for n in 0..2000 {
                let y = r.tick(if n == 0 { [1., 1.] } else { [0., 0.] });
                if y[0].abs() > 1e-7 || y[1].abs() > 1e-7 {
                    return n;
                }
            }
            2000
        }
        let small = onset(0.);
        let large = onset(1.);
        assert!(small < large, "small {small} large {large}");
        assert!(small > 10);
    }

    #[test]
    fn reverb_extremes_stay_bounded() {
        let mut r = Reverb::new(8000);
        r.set(1., 0., 8.);
        let mut peak = 0f32;
        for n in 0..24000 {
            let x = if n < 8000 {
                let v = if (n / 20) % 2 == 0 { 0.9 } else { -0.9 };
                [v, v]
            } else {
                [0., 0.]
            };
            let y = r.tick(x);
            assert!(y[0].is_finite() && y[1].is_finite());
            peak = peak.max(y[0].abs().max(y[1].abs()));
        }
        assert!(peak > 0.05);
        assert!(peak <= 2.0001, "unbounded peak {peak}");
    }
}

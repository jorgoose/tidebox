use crate::engine::Stereo;
use std::f32::consts::{FRAC_1_SQRT_2, TAU};

const FLAT_DB: f32 = 1e-4;
const LOW_HZ: f32 = 180.;
const HIGH_HZ: f32 = 8000.;
const MID_Q: f32 = 0.9;

#[derive(Clone, Copy, Default)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x: [Stereo; 2],
    y: [Stereo; 2],
}

impl Biquad {
    fn clear(&mut self) {
        self.x = [[0.; 2]; 2];
        self.y = [[0.; 2]; 2];
    }

    fn identity(&mut self) {
        *self = Self {
            b0: 1.,
            ..Self::default()
        };
    }

    fn set(&mut self, b: [f32; 3], a: [f32; 3]) {
        let norm = 1. / a[0];
        self.b0 = b[0] * norm;
        self.b1 = b[1] * norm;
        self.b2 = b[2] * norm;
        self.a1 = a[1] * norm;
        self.a2 = a[2] * norm;
    }

    fn low_shelf(&mut self, hz: f32, db: f32, sr: f32) {
        if db.abs() < FLAT_DB {
            self.identity();
            return;
        }
        let a = 10f32.powf(db / 40.);
        let w = TAU * hz.min(0.45 * sr) / sr;
        let (s, c) = w.sin_cos();
        let alpha = s * FRAC_1_SQRT_2;
        let t = 2. * a.sqrt() * alpha;
        let ap = a + 1.;
        let am = a - 1.;
        self.set(
            [
                a * (ap - am * c + t),
                2. * a * (am - ap * c),
                a * (ap - am * c - t),
            ],
            [ap + am * c + t, -2. * (am + ap * c), ap + am * c - t],
        );
    }

    fn high_shelf(&mut self, hz: f32, db: f32, sr: f32) {
        if db.abs() < FLAT_DB {
            self.identity();
            return;
        }
        let a = 10f32.powf(db / 40.);
        let w = TAU * hz.min(0.45 * sr) / sr;
        let (s, c) = w.sin_cos();
        let alpha = s * FRAC_1_SQRT_2;
        let t = 2. * a.sqrt() * alpha;
        let ap = a + 1.;
        let am = a - 1.;
        self.set(
            [
                a * (ap + am * c + t),
                -2. * a * (am + ap * c),
                a * (ap + am * c - t),
            ],
            [ap - am * c + t, 2. * (am - ap * c), ap - am * c - t],
        );
    }

    fn peak(&mut self, hz: f32, db: f32, q: f32, sr: f32) {
        if db.abs() < FLAT_DB {
            self.identity();
            return;
        }
        let a = 10f32.powf(db / 40.);
        let w = TAU * hz.min(0.45 * sr) / sr;
        let (s, c) = w.sin_cos();
        let alpha = s / (2. * q);
        self.set(
            [1. + alpha * a, -2. * c, 1. - alpha * a],
            [1. + alpha / a, -2. * c, 1. - alpha / a],
        );
    }

    fn tick(&mut self, input: Stereo) -> Stereo {
        let mut out = [0.; 2];
        for (ch, sample) in out.iter_mut().enumerate() {
            let x = input[ch];
            let y = self.b0 * x + self.b1 * self.x[0][ch] + self.b2 * self.x[1][ch]
                - self.a1 * self.y[0][ch]
                - self.a2 * self.y[1][ch];
            self.x[1][ch] = self.x[0][ch];
            self.x[0][ch] = x;
            self.y[1][ch] = self.y[0][ch];
            // Avoid subnormal feedback during long rests.
            self.y[0][ch] = if y.abs() < 1e-20 { 0. } else { y };
            *sample = y;
        }
        out
    }
}

pub(super) struct Eq {
    sr: f32,
    low_db: f32,
    mid_db: f32,
    high_db: f32,
    mid_hz: f32,
    low: Biquad,
    mid: Biquad,
    high: Biquad,
}

impl Eq {
    pub(super) fn new(rate: u32) -> Self {
        let mut eq = Self {
            sr: rate.max(1) as f32,
            low_db: f32::NAN,
            mid_db: f32::NAN,
            high_db: f32::NAN,
            mid_hz: f32::NAN,
            low: Biquad::default(),
            mid: Biquad::default(),
            high: Biquad::default(),
        };
        eq.set(0., 0., 0., 1000.);
        eq
    }

    pub(super) fn set(&mut self, low_db: f32, mid_db: f32, high_db: f32, mid_hz: f32) {
        let low_db = low_db.clamp(-12., 12.);
        let mid_db = mid_db.clamp(-12., 12.);
        let high_db = high_db.clamp(-12., 12.);
        let mid_hz = mid_hz.clamp(200., 6000.);
        if low_db == self.low_db
            && mid_db == self.mid_db
            && high_db == self.high_db
            && mid_hz == self.mid_hz
        {
            return;
        }
        self.low_db = low_db;
        self.mid_db = mid_db;
        self.high_db = high_db;
        self.mid_hz = mid_hz;
        self.low.low_shelf(LOW_HZ, low_db, self.sr);
        self.mid.peak(mid_hz, mid_db, MID_Q, self.sr);
        self.high.high_shelf(HIGH_HZ, high_db, self.sr);
    }

    pub(super) fn tick(&mut self, input: Stereo) -> Stereo {
        let x = self.low.tick(input);
        let x = self.mid.tick(x);
        self.high.tick(x)
    }

    pub(super) fn reset(&mut self) {
        self.low.clear();
        self.mid.clear();
        self.high.clear();
    }
}

pub(super) struct Compressor {
    sr: f32,
    threshold: f32,
    slope: f32,
    makeup: f32,
    threshold_lin: f32,
    attack: f32,
    release: f32,
    gain: f32,
}

impl Compressor {
    pub(super) fn new(rate: u32) -> Self {
        let mut comp = Self {
            sr: rate.max(1) as f32,
            threshold: -20.,
            slope: 0.75,
            makeup: 1.,
            threshold_lin: 0.1,
            attack: 0.,
            release: 0.,
            gain: 1.,
        };
        comp.set(-20., 4., 10., 100., 0.);
        comp
    }

    pub(super) fn set(
        &mut self,
        threshold_db: f32,
        ratio: f32,
        attack_ms: f32,
        release_ms: f32,
        makeup_db: f32,
    ) {
        self.threshold = threshold_db.clamp(-60., 0.);
        let ratio = ratio.clamp(1., 20.);
        self.slope = 1. - 1. / ratio;
        self.threshold_lin = 10f32.powf(self.threshold / 20.);
        self.makeup = 10f32.powf(makeup_db.clamp(0., 18.) / 20.);
        let coeff = |ms: f32| {
            let samples = (ms * 0.001 * self.sr).max(1.);
            1. - (-1. / samples).exp()
        };
        self.attack = coeff(attack_ms.clamp(0.5, 100.));
        self.release = coeff(release_ms.clamp(10., 1000.));
    }

    pub(super) fn tick(&mut self, input: Stereo) -> Stereo {
        let peak = input[0].abs().max(input[1].abs());
        let target = if peak > self.threshold_lin {
            (peak / self.threshold_lin).powf(-self.slope)
        } else {
            1.
        };
        let coeff = if target < self.gain {
            self.attack
        } else {
            self.release
        };
        self.gain += (target - self.gain) * coeff;
        let gain = self.gain * self.makeup;
        [input[0] * gain, input[1] * gain]
    }

    pub(super) fn reset(&mut self) {
        self.gain = 1.;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 8000;

    fn gain(db: f32) -> f32 {
        10f32.powf(db / 20.)
    }

    fn close(a: f32, b: f32, tolerance: f32) -> bool {
        (a - b).abs() <= tolerance
    }

    fn sine(freq: f32, amplitude: f32, frames: usize) -> Vec<f32> {
        let mut phase = 0f32;
        (0..frames)
            .map(|_| {
                let x = (phase * TAU).sin() * amplitude;
                phase = (phase + freq / RATE as f32).fract();
                x
            })
            .collect()
    }

    #[test]
    fn eq_flat_is_sample_exact() {
        let mut eq = Eq::new(RATE);
        let signal = [
            [0.25, -0.5],
            [1., -1.],
            [0., 0.],
            [-0.75, 0.125],
            [0.001, 0.999],
            [0.3, -0.2],
        ];
        for x in signal {
            assert_eq!(eq.tick(x), x);
        }
    }

    #[test]
    fn eq_reset_removes_tail() {
        let mut eq = Eq::new(RATE);
        eq.set(12., 12., 12., 1000.);
        for i in 0..200 {
            eq.tick(if i == 0 { [1., -1.] } else { [0.; 2] });
        }
        eq.reset();
        for _ in 0..256 {
            assert_eq!(eq.tick([0.; 2]), [0.; 2]);
        }
    }

    #[test]
    fn eq_band_gains_match_settings() {
        let mut low = Eq::new(RATE);
        low.set(12., 0., 0., 1000.);
        let mut value = 0.;
        for _ in 0..4000 {
            value = low.tick([0.1, 0.1])[0];
        }
        assert!(close(value / 0.1, gain(12.), 0.02));

        let mut high = Eq::new(RATE);
        high.set(0., 0., -9., 1000.);
        let mut value = 0.;
        for i in 0..4000 {
            let x = if i % 2 == 0 { 0.1 } else { -0.1 };
            value = high.tick([x, x])[0];
        }
        assert!(close(value.abs() / 0.1, gain(-9.), 0.02));
    }

    #[test]
    fn eq_mid_frequency_and_stereo_are_independent() {
        let mut eq = Eq::new(RATE);
        eq.set(0., 9., 0., 1000.);
        let input = sine(1000., 0.05, 12000);
        let (mut out_energy, mut in_energy) = (0f64, 0f64);
        for (i, &x) in input.iter().enumerate() {
            let y = eq.tick([x, x])[0];
            if i >= 4000 {
                out_energy += (y as f64).powi(2);
                in_energy += (x as f64).powi(2);
            }
        }
        let measured = (out_energy / in_energy).sqrt() as f32;
        assert!(close(measured, gain(9.), 0.05));

        let mut stereo = Eq::new(RATE);
        stereo.set(12., -6., 6., 2000.);
        let first = stereo.tick([1., 0.]);
        assert_ne!(first[0], 0.);
        assert_eq!(first[1], 0.);
        for _ in 0..100 {
            let out = stereo.tick([0.; 2]);
            assert_eq!(out[1], 0.);
            assert!(out[0].is_finite());
        }
    }

    #[test]
    fn eq_clamps_low_rate_parameters_and_returns_to_identity() {
        let mut eq = Eq::new(RATE);
        for mid in [200., 6000., 100., 12000.] {
            eq.set(-12., 12., -12., mid);
            for _ in 0..64 {
                let y = eq.tick([0.5, -0.5]);
                assert!(y.iter().all(|v| v.is_finite() && v.abs() < 16.));
            }
        }
        eq.set(0., 0., 0., 2000.);
        for x in [[0.5, -0.5], [0., 0.], [-1., 0.25]] {
            assert_eq!(eq.tick(x), x);
        }
    }

    #[test]
    fn compressor_quiet_signal_is_untouched() {
        let mut comp = Compressor::new(RATE);
        comp.set(-20., 4., 1., 100., 0.);
        for _ in 0..200 {
            assert_eq!(comp.tick([0.001, -0.002]), [0.001, -0.002]);
        }

        comp.set(-20., 4., 1., 100., 6.);
        let expected = gain(6.);
        for _ in 0..200 {
            let out = comp.tick([0.001, -0.001]);
            assert!(close(out[0], 0.001 * expected, 1e-7));
            assert!(close(out[1], -0.001 * expected, 1e-7));
        }
    }

    #[test]
    fn compressor_reduces_above_threshold() {
        let mut comp = Compressor::new(RATE);
        comp.set(-20., 4., 0.5, 100., 0.);
        let mut out = 0.;
        for _ in 0..8000 {
            out = comp.tick([0.5, 0.5])[0];
        }
        let expected = 0.5 * 5f32.powf(-0.75);
        assert!(close(out, expected, 1e-4));
    }

    #[test]
    fn compressor_links_stereo_channels() {
        let mut comp = Compressor::new(RATE);
        comp.set(-20., 4., 0.5, 100., 0.);
        let mut out = [0.; 2];
        for _ in 0..8000 {
            out = comp.tick([0.8, 0.001]);
        }
        assert!(out[1] < 0.001);
        assert!(close(out[0] / out[1], 800., 1.));

        let mut quiet = Compressor::new(RATE);
        quiet.set(-20., 4., 0.5, 100., 0.);
        for _ in 0..8000 {
            let o = quiet.tick([0.001, 0.8]);
            out = o;
        }
        assert!(close(out[0] / out[1], 1. / 800., 1e-5));
    }

    #[test]
    fn compressor_attack_and_release_change_timing() {
        let mut fast = Compressor::new(RATE);
        let mut slow = Compressor::new(RATE);
        fast.set(-20., 4., 0.5, 100., 0.);
        slow.set(-20., 4., 100., 100., 0.);
        for _ in 0..100 {
            let a = fast.tick([0.5, 0.5])[0];
            let b = slow.tick([0.5, 0.5])[0];
            assert!(a < b);
        }

        let mut quick = Compressor::new(RATE);
        let mut long = Compressor::new(RATE);
        quick.set(-20., 4., 1., 10., 0.);
        long.set(-20., 4., 1., 1000., 0.);
        for _ in 0..4000 {
            quick.tick([0.5, 0.5]);
            long.tick([0.5, 0.5]);
        }
        let mut quick_out = 0.;
        let mut long_out = 0.;
        for _ in 0..100 {
            quick_out = quick.tick([0.001, 0.001])[0];
            long_out = long.tick([0.001, 0.001])[0];
        }
        assert!(long_out < quick_out);
        assert!(quick_out < 0.001);
    }

    #[test]
    fn compressor_threshold_and_makeup_are_responsive() {
        let mut high = Compressor::new(RATE);
        let mut low = Compressor::new(RATE);
        high.set(-6., 4., 0.5, 100., 0.);
        low.set(-30., 4., 0.5, 100., 0.);
        for _ in 0..8000 {
            high.tick([0.5, 0.5]);
            low.tick([0.5, 0.5]);
        }
        assert!(low.tick([0.5, 0.5])[0] < high.tick([0.5, 0.5])[0]);

        let mut comp = Compressor::new(RATE);
        comp.set(-20., 4., 0.5, 100., 12.);
        let mut out = 0.;
        for _ in 0..8000 {
            out = comp.tick([0.5, 0.5])[0];
        }
        let expected = 0.5 * 5f32.powf(-0.75) * gain(12.);
        assert!(close(out, expected, 1e-3));
    }

    #[test]
    fn compressor_reset_and_wild_parameters_stay_stable() {
        let mut comp = Compressor::new(RATE);
        comp.set(0., 20., 0.5, 1000., 18.);
        for i in 0..4000 {
            let x = if i % 2 == 0 { 0.9 } else { -0.3 };
            let out = comp.tick([x, x]);
            assert!(out.iter().all(|v| v.is_finite()));
        }
        comp.reset();
        comp.set(-20., 4., 0.5, 100., 0.);
        for x in [[0.001, -0.001], [0.0005, 0.]] {
            assert_eq!(comp.tick(x), x);
        }

        for i in 0..2000 {
            let ratio = 1. + (i % 20) as f32;
            comp.set(
                -60. + (i % 61) as f32,
                ratio,
                0.5 + (i % 100) as f32,
                10. + (i % 991) as f32,
                (i % 19) as f32,
            );
            let out = comp.tick([0.8, -0.6]);
            assert!(
                out.iter()
                    .all(|v| v.is_finite() && v.abs() <= 0.9 * gain(18.) * 1.0001)
            );
        }
    }
}

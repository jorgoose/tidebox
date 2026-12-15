//! Per-track inserts. The control thread owns editable curves; the renderer
//! owns filter state and all delay lines for its entire lifetime.
mod ambience;
mod dynamics;

use crate::engine::{Point, Stereo, curve_values};
use ambience::{Delay, Reverb};
use dynamics::{Compressor, Eq};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        OnceLock,
        atomic::{
            AtomicU32,
            Ordering::{Acquire, Relaxed, Release as Publish},
        },
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    Eq,
    Delay,
    Reverb,
    Compressor,
}

pub const ORDER: [Effect; 4] = [
    Effect::Eq,
    Effect::Delay,
    Effect::Reverb,
    Effect::Compressor,
];
const DIVISIONS: [(&str, f32); 6] = [
    ("1/32", 0.125),
    ("1/16", 0.25),
    ("1/8 triplet", 1. / 3.),
    ("1/8", 0.5),
    ("1/8 dotted", 0.75),
    ("1/4", 1.),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Param {
    Low,
    Mid,
    High,
    MidHz,
    Division,
    Feedback,
    DelayMix,
    Room,
    Damping,
    Decay,
    ReverbMix,
    Threshold,
    Ratio,
    Attack,
    Release,
    Makeup,
}
use Param::*;
const COUNT: usize = Makeup as usize + 1;

impl Effect {
    pub fn name(self) -> &'static str {
        match self {
            Self::Eq => "EQ",
            Self::Delay => "Delay",
            Self::Reverb => "Reverb",
            Self::Compressor => "Compressor",
        }
    }
    pub fn params(self) -> &'static [Param] {
        match self {
            Self::Eq => &[Low, Mid, High, MidHz],
            Self::Delay => &[Division, Feedback, DelayMix],
            Self::Reverb => &[Room, Damping, Decay, ReverbMix],
            Self::Compressor => &[Threshold, Ratio, Attack, Release, Makeup],
        }
    }
}

pub struct Spec {
    pub label: &'static str,
    pub min: f32,
    pub max: f32,
    pub initial: f32,
    pub unit: &'static str,
}
impl Param {
    pub fn spec(self) -> Spec {
        let (label, min, max, initial, unit) = match self {
            Low => ("Low", -12., 12., 0., " dB"),
            Mid => ("Mid", -12., 12., 0., " dB"),
            High => ("High", -12., 12., 0., " dB"),
            MidHz => ("Mid frequency", 200., 6000., 1000., " Hz"),
            Division => ("Delay time", 0., 5., 3., ""),
            Feedback => ("Feedback", 0., 0.95, 0.35, "%"),
            DelayMix => ("Delay mix", 0., 1., 0.25, "%"),
            Room => ("Room size", 0., 1., 0.6, "%"),
            Damping => ("Damping", 0., 1., 0.45, "%"),
            Decay => ("Decay", 0.2, 8., 2., " s"),
            ReverbMix => ("Reverb mix", 0., 1., 0.2, "%"),
            Threshold => ("Threshold", -60., 0., -18., " dB"),
            Ratio => ("Ratio", 1., 20., 4., ":1"),
            Attack => ("Attack", 0.5, 100., 10., " ms"),
            Release => ("Release", 10., 1000., 150., " ms"),
            Makeup => ("Makeup", 0., 18., 0., " dB"),
        };
        Spec {
            label,
            min,
            max,
            initial,
            unit,
        }
    }
    pub fn display(self, value: f32) -> String {
        let spec = self.spec();
        match self {
            Division => DIVISIONS[value.round() as usize].0.into(),
            MidHz | Release => format!("{value:.0}{}", spec.unit),
            _ if spec.unit == "%" => format!("{:.0}%", value * 100.),
            _ => format!("{value:.1}{}", spec.unit),
        }
    }
    fn valid(self, value: f32) -> bool {
        let s = self.spec();
        (s.min..=s.max).contains(&value) && (self != Division || value.fract() == 0.)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Rack {
    pub enabled: BTreeSet<Effect>,
    pub values: BTreeMap<Param, f32>,
    pub curves: BTreeMap<Param, Vec<Point>>,
}
impl Rack {
    pub fn is_empty(&self) -> bool {
        self.enabled.is_empty() && self.values.is_empty() && self.curves.is_empty()
    }
    pub fn value(&self, p: Param) -> f32 {
        self.values
            .get(&p)
            .copied()
            .unwrap_or_else(|| p.spec().initial)
    }
    pub(crate) fn valid(&self) -> bool {
        self.values.iter().all(|(&p, &v)| p.valid(v))
            && self.curves.iter().all(|(&p, points)| {
                points.iter().all(|v| v.beat <= 4096 && p.valid(v.value))
                    && points.windows(2).all(|a| a[0].beat < a[1].beat)
            })
    }
}

#[derive(Default)]
struct Target {
    manual: [AtomicU32; 2],
    automated: std::sync::atomic::AtomicBool,
    beats: OnceLock<Box<[AtomicU32]>>,
}
impl Target {
    fn automate(&self, curve: &[Point], end: usize) {
        if curve.first().is_none_or(|p| p.beat > end) {
            self.automated.store(false, Publish);
            return;
        }
        let values = curve_values(curve, end, 0.).map(f32::to_bits);
        if let Some(beats) = self.beats.get() {
            for (beat, value) in beats.iter().zip(values) {
                beat.store(value, Relaxed);
            }
        } else {
            self.beats
                .get_or_init(|| values.map(AtomicU32::new).collect());
        }
        self.automated.store(true, Publish);
    }
    fn read(&self, bank: usize, beat: usize, fraction: f32) -> f32 {
        if self.automated.load(Acquire) {
            let beats = self.beats.get().unwrap();
            let a = f32::from_bits(beats[beat].load(Relaxed));
            let b = f32::from_bits(beats[beat + 1].load(Relaxed));
            a + (b - a) * fraction
        } else {
            f32::from_bits(self.manual[bank].load(Relaxed))
        }
    }
}

#[derive(Default)]
pub(crate) struct Control {
    enabled: [AtomicU32; 2],
    targets: [Target; COUNT],
}
impl Control {
    pub fn publish(&self, rack: &Rack, beats: usize) {
        for effect in ORDER {
            for &p in effect.params() {
                let target = &self.targets[p as usize];
                if let Some(curve) = rack.curves.get(&p) {
                    target.automate(curve, beats);
                } else if target.automated.load(Relaxed) {
                    target.automated.store(false, Publish);
                }
            }
        }
        self.stage(rack, 0);
        self.stage(rack, 1);
    }
    pub fn stage(&self, rack: &Rack, bank: usize) {
        let mut enabled = 0;
        for &effect in &rack.enabled {
            enabled |= 1 << effect as usize;
            for &p in effect.params() {
                self.targets[p as usize].manual[bank].store(rack.value(p).to_bits(), Relaxed);
            }
        }
        self.enabled[bank].store(enabled, Publish);
    }
}

pub(crate) struct Processor {
    eq: Eq,
    delay: Delay,
    reverb: Reverb,
    compressor: Compressor,
    values: [f32; COUNT],
    blend: [f32; 4],
    running: u32,
    step: f32,
}
impl Processor {
    pub fn new(rate: u32, bpm: f64) -> Self {
        Self {
            eq: Eq::new(rate),
            delay: Delay::new(rate, bpm),
            reverb: Reverb::new(rate),
            compressor: Compressor::new(rate),
            values: [0.; COUNT],
            blend: [0.; 4],
            running: 0,
            step: 1. / (rate / 200).max(1) as f32,
        }
    }
    fn reset(&mut self, effect: Effect) {
        match effect {
            Effect::Eq => self.eq.reset(),
            Effect::Delay => self.delay.reset(),
            Effect::Reverb => self.reverb.reset(),
            Effect::Compressor => self.compressor.reset(),
        }
    }
    fn configure(
        &mut self,
        effect: Effect,
        control: &Control,
        bank: usize,
        beat: usize,
        fraction: f32,
        init: bool,
    ) {
        let mut changed = init;
        for &param in effect.params() {
            let i = param as usize;
            let mut target = control.targets[i].read(bank, beat, fraction);
            if param == Division {
                target = target.round();
            } else if !init {
                let spec = param.spec();
                let limit = (spec.max - spec.min) * self.step * 16.;
                target = target.clamp(self.values[i] - limit, self.values[i] + limit);
            }
            changed |= target != self.values[i];
            self.values[i] = target;
        }
        if !changed {
            return;
        }
        let v = |p: Param| self.values[p as usize];
        match effect {
            Effect::Eq => self.eq.set(v(Low), v(Mid), v(High), v(MidHz)),
            Effect::Delay => self
                .delay
                .set(DIVISIONS[v(Division) as usize].1, v(Feedback)),
            Effect::Reverb => self.reverb.set(v(Room), v(Damping), v(Decay)),
            Effect::Compressor => {
                self.compressor
                    .set(v(Threshold), v(Ratio), v(Attack), v(Release), v(Makeup))
            }
        }
    }

    pub fn process(
        &mut self,
        control: &Control,
        bank: usize,
        frame: u64,
        beat: usize,
        fraction: f32,
        jump: bool,
        pair: &mut Stereo,
    ) {
        let enabled = control.enabled[bank].load(Acquire);
        if enabled | self.running == 0 {
            return;
        }
        for effect in ORDER {
            let i = effect as usize;
            let bit = 1 << i;
            let on = enabled & bit != 0;
            if !on && self.running & bit == 0 {
                continue;
            }
            if jump {
                self.reset(effect);
                self.running &= !bit;
                self.blend[i] = 0.;
                if !on {
                    continue;
                }
            }
            let init = self.running & bit == 0;
            // Coefficients run at control rate, aligned to absolute time so
            // exports and live rendering do not depend on audio block size.
            if on && (init || frame % 32 == 0 || fraction == 0.) {
                self.configure(effect, control, bank, beat, fraction, init);
                self.running |= bit;
            }
            let target = if !on {
                0.
            } else {
                match effect {
                    Effect::Delay => self.values[DelayMix as usize],
                    Effect::Reverb => self.values[ReverbMix as usize],
                    _ => 1.,
                }
            };
            let blend = if jump {
                target
            } else {
                target.clamp(self.blend[i] - self.step, self.blend[i] + self.step)
            };
            self.blend[i] = blend;
            if !on && blend == 0. {
                self.reset(effect);
                self.running &= !bit;
                continue;
            }
            let wet = match effect {
                Effect::Eq => self.eq.tick(*pair),
                Effect::Delay => self.delay.tick(*pair),
                Effect::Reverb => self.reverb.tick(*pair),
                Effect::Compressor => self.compressor.tick(*pair),
            };
            if blend == 1. {
                *pair = wet;
            } else {
                for k in 0..2 {
                    pair[k] += (wet[k] - pair[k]) * blend;
                }
            }
        }
    }
}

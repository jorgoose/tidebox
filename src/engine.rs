use crate::{
    Score,
    pattern::{Event, t},
    samples::{Prepared, Sample},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    f32::consts::{FRAC_PI_2, TAU},
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering::Relaxed},
    },
};
pub type Stereo = [f32; 2];
#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Fader {
    pub gain: f32,
    pub mute: bool,
    pub solo: bool,
}
impl Default for Fader {
    fn default() -> Self {
        Self {
            gain: 1.,
            mute: false,
            solo: false,
        }
    }
}
pub type Mix = BTreeMap<String, Fader>;
#[derive(Default)]
struct Level {
    target: AtomicU32,
    peak: AtomicU32,
}
impl Level {
    fn measure(&self, s: Stereo) {
        let p = s[0].abs().max(s[1].abs()).to_bits();
        if p > self.peak.load(Relaxed) {
            self.peak.fetch_max(p, Relaxed);
        }
    }
}
pub struct Controls {
    pub score: Arc<Score>,
    lanes: Vec<Level>,
    master: Level,
}
impl Controls {
    pub fn update(&self, mix: &Mix, master: f32) {
        let solo = self
            .score
            .tracks
            .iter()
            .any(|tr| mix.get(&tr.name).is_some_and(|f| f.solo));
        for (tr, l) in self.score.tracks.iter().zip(&self.lanes) {
            let f = mix.get(&tr.name).copied().unwrap_or_default();
            let gain = if f.mute || solo && !f.solo {
                0.
            } else {
                f.gain * master
            };
            l.target.store(gain.to_bits(), Relaxed)
        }
    }
    pub fn peak(&self, lane: Option<usize>) -> f32 {
        let l = lane.map_or(&self.master, |i| &self.lanes[i]);
        f32::from_bits(l.peak.swap(0, Relaxed))
    }
}
#[derive(Default, Clone, Copy)]
struct Ramp {
    gain: f32,
    target: f32,
    left: u32,
}
impl Ramp {
    fn step(&mut self, level: &Level, fade: u32) -> f32 {
        let x = f32::from_bits(level.target.load(Relaxed));
        if x != self.target {
            self.target = x;
            self.left = fade
        }
        if self.left > 0 {
            self.gain += (x - self.gain) / self.left as f32;
            self.left -= 1
        }
        self.gain
    }
}
const POLYPHONY: usize = 128;

#[derive(Clone, Copy, PartialEq)]
enum Source {
    Sine,
    Triangle,
    Saw,
    Square,
    Super,
    Noise,
    Clip {
        index: usize,
        start: usize,
        end: usize,
        step: f64,
    },
}
#[derive(Clone, Copy, PartialEq)]
struct Hit {
    frame: u64,
    lane: usize,
    source: Source,
    phase_step: f32,
    attack: f32,
    decay: f32,
    sustain: f32,
    gate: u64,
    release: f32,
    hp: f32,
    lp: f32,
    levels: f32,
    drive: f32,
    volume: Stereo,
}
impl Hit {
    fn new(
        e: &Event,
        frame: u64,
        end: u64,
        lane: usize,
        rate: u32,
        sample: Option<(usize, &Sample)>,
    ) -> Self {
        let sr = rate as f32;
        let pitch = e.pitch.unwrap_or(60.);
        let source = match sample {
            Some((index, s)) => {
                let len = s.frames.len() as f64;
                let start = ((e.begin as f64 * len) as usize).min(s.frames.len() - 1);
                let end = ((e.finish as f64 * len).ceil() as usize).min(s.frames.len());
                let step = e.speed as f64 * s.rate as f64 / rate as f64
                    * 2f64.powf((pitch as f64 - 60.) / 12.);
                Source::Clip {
                    index,
                    start,
                    end,
                    step,
                }
            }
            None => match &*e.sound {
                "triangle" => Source::Triangle,
                "square" => Source::Square,
                "saw" | "sawtooth" => Source::Saw,
                "supersaw" => Source::Super,
                "noise" => Source::Noise,
                _ => Source::Sine,
            },
        };
        let gate = if sample.is_some() && e.legato.is_none() {
            u64::MAX
        } else {
            ((end - frame) as f64 * e.legato.unwrap_or(1.) as f64).round() as u64
        };
        let filter = |hz: f32| 1. - (-TAU * (hz / sr).min(0.499)).exp();
        let angle = e.pan * FRAC_PI_2;
        Self {
            frame,
            lane,
            source,
            phase_step: (440. * 2f32.powf((pitch - 69.) / 12.) / sr).min(0.49),
            attack: e.attack * sr,
            decay: e.decay * sr,
            sustain: e.sustain,
            release: e.release * sr,
            gate,
            hp: filter(e.hpf),
            lp: filter(e.lpf),
            levels: if e.crush > 0 {
                (1u32 << (e.crush - 1)) as f32
            } else {
                0.
            },
            drive: e.distort,
            volume: [e.gain * angle.cos().max(0.), e.gain * angle.sin()],
        }
    }
    fn active_at(&self, age: u64) -> bool {
        if age >= self.gate && (age - self.gate) as f32 >= self.release {
            return false;
        }
        match self.source {
            Source::Clip {
                start, end, step, ..
            } => age as f64 * step.abs() < (end - start) as f64,
            _ => true,
        }
    }
    fn level(&self, age: u64) -> f32 {
        let a = age.min(self.gate) as f32;
        let value = if a < self.attack {
            a / self.attack
        } else if a < self.attack + self.decay {
            1. + (self.sustain - 1.) * ((a - self.attack) / self.decay)
        } else {
            self.sustain
        };
        if age < self.gate {
            value
        } else if self.release == 0. {
            0.
        } else {
            value * (1. - (age - self.gate) as f32 / self.release).max(0.)
        }
    }
}
fn blep(p: f32, d: f32) -> f32 {
    if p < d {
        let x = p / d;
        2. * x - x * x - 1.
    } else if p > 1. - d {
        let x = (p - 1.) / d;
        x * x + 2. * x + 1.
    } else {
        0.
    }
}
fn saw(p: f32, d: f32) -> f32 {
    2. * p - 1. - blep(p, d)
}
#[derive(Clone, Copy)]
struct Voice {
    hit: Hit,
    phases: [f32; 7],
    noise: u32,
    low: Stereo,
    high: Stereo,
}
impl Voice {
    fn new(hit: Hit, index: usize) -> Self {
        Self {
            hit,
            phases: [0.; 7],
            noise: 0x854163bd ^ (index as u32 + 1),
            low: [0.; 2],
            high: [0.; 2],
        }
    }
    fn seek(&mut self, age: u64) {
        let d = self.hit.phase_step;
        let phase = |step: f32| (step as f64 * age as f64).fract() as f32;
        if self.hit.source == Source::Super {
            for (i, p) in self.phases.iter_mut().enumerate() {
                *p = phase(d * (1. + (i as f32 - 3.) * 0.003));
            }
        } else {
            self.phases[0] = phase(d);
        }
    }
    fn tick(&mut self, frame: u64, samples: &[Sample]) -> Option<Stereo> {
        let h = &self.hit;
        let age = frame - h.frame;
        if !h.active_at(age) {
            return None;
        }
        let p = self.phases[0];
        let d = h.phase_step;
        self.phases[0] = (p + d).fract();
        let mut pair = match h.source {
            Source::Clip {
                index,
                start,
                end,
                step,
            } => {
                let offset = age as f64 * step.abs();
                let i = offset as usize;
                let (i, j) = if step > 0. {
                    (start + i, (start + i + 1).min(end - 1))
                } else {
                    (end - 1 - i, (end - 1 - i).saturating_sub(1).max(start))
                };
                let a = samples[index].frames[i];
                let b = samples[index].frames[j];
                std::array::from_fn(|k| a[k] + (b[k] - a[k]) * offset.fract() as f32)
            }
            Source::Super => {
                let mut x = 0.;
                self.phases[0] = p;
                for (i, phase) in self.phases.iter_mut().enumerate() {
                    let step = d * (1. + (i as f32 - 3.) * 0.003);
                    x += saw(*phase, step);
                    *phase = (*phase + step).fract()
                }
                [x / 7.; 2]
            }
            Source::Noise => {
                self.noise ^= self.noise << 13;
                self.noise ^= self.noise >> 17;
                self.noise ^= self.noise << 5;
                [self.noise as i32 as f32 / 2147483648.; 2]
            }
            Source::Sine => [(p * TAU).sin(); 2],
            Source::Triangle => [1. - 4. * (p - 0.5).abs(); 2],
            Source::Saw => [saw(p, d); 2],
            Source::Square => {
                [(if p < 0.5 { 1. } else { -1. }) + blep(p, d) - blep((p + 0.5).fract(), d); 2]
            }
        };
        let env = h.level(age);
        for (k, x) in pair.iter_mut().enumerate() {
            *x *= env;
            if h.hp > 0. {
                self.high[k] += h.hp * (*x - self.high[k]);
                *x -= self.high[k]
            }
            if h.lp > 0. {
                self.low[k] += h.lp * (*x - self.low[k]);
                *x = self.low[k]
            }
            if h.levels > 0. {
                *x = (*x * h.levels).round() / h.levels
            }
            if h.drive > 0. {
                *x = (*x * h.drive).tanh()
            }
            *x *= h.volume[k]
        }
        Some(pair)
    }
}
pub struct PreviewVoice {
    voice: Voice,
    samples: Vec<Sample>,
    frame: u64,
    master: f32,
}
impl PreviewVoice {
    pub fn new(prepared: Prepared, rate: u32, master: f32) -> Result<Self, String> {
        let event = prepared
            .score
            .tracks
            .first()
            .and_then(|t| t.events.first())
            .ok_or("No preview hit")?;
        let sample = prepared.samples.first().ok_or("No preview sample")?;
        let hit = Hit::new(
            event,
            0,
            prepared.score.frame(event.end, rate),
            0,
            rate,
            Some((0, sample)),
        );
        Ok(Self {
            voice: Voice::new(hit, 0),
            samples: prepared.samples,
            frame: 0,
            master,
        })
    }
    pub(crate) fn tick(&mut self) -> Option<Stereo> {
        let pair = self.voice.tick(self.frame, &self.samples)?;
        self.frame += 1;
        Some(pair.map(|v| v * self.master))
    }
}

pub struct Renderer {
    pub controls: Arc<Controls>,
    pub rate: u32,
    pub position: u64,
    pub cycle: usize,
    pub parts: Vec<Stereo>,
    edges: Vec<u64>,
    region: Option<std::ops::Range<usize>>,
    bounds: std::ops::Range<u64>,
    samples: Vec<Sample>,
    hits: Vec<Hit>,
    held: Vec<Vec<usize>>,
    cursor: usize,
    voices: Vec<Voice>,
    ramps: Vec<Ramp>,
    fade: u32,
}
impl Renderer {
    pub fn new(prepared: Prepared, rate: u32, mix: &Mix, master: f32) -> Self {
        let Prepared {
            score,
            samples,
            ids,
        } = prepared;
        let mut hits = vec![];
        let lanes = score.tracks.len();
        for (i, tr) in score.tracks.iter().enumerate() {
            for (e, id) in tr.events.iter().zip(&ids[i]) {
                hits.push(Hit::new(
                    e,
                    score.frame(e.start, rate),
                    score.frame(e.end, rate),
                    i,
                    rate,
                    id.map(|j| (j, &samples[j])),
                ))
            }
        }
        hits.sort_by_key(|h| h.frame);
        let edges: Vec<_> = (0..=score.cycles)
            .map(|i| score.frame(t(i), rate))
            .collect();
        // Index only voices crossing each boundary. Seeking in the callback must
        // never scan a whole score, allocate, or render the skipped audio.
        let mut held = Vec::with_capacity(score.cycles as usize);
        let mut active: Vec<usize> = Vec::with_capacity(POLYPHONY);
        let mut cursor = 0;
        for &edge in &edges[..score.cycles as usize] {
            while let Some(h) = hits.get(cursor).filter(|h| h.frame < edge) {
                if active.len() == POLYPHONY {
                    active.retain(|&i| {
                        let age = h.frame - hits[i].frame;
                        age == 0 || hits[i].active_at(age - 1)
                    });
                    if active.len() == POLYPHONY {
                        active.remove(0);
                    }
                }
                active.push(cursor);
                cursor += 1;
            }
            active.retain(|&i| hits[i].active_at(edge - hits[i].frame));
            held.push(active.clone());
        }
        let controls = Arc::new(Controls {
            score,
            lanes: (0..lanes).map(|_| Level::default()).collect(),
            master: Level::default(),
        });
        controls.update(mix, master);
        let ramps = controls
            .lanes
            .iter()
            .map(|l| {
                let gain = f32::from_bits(l.target.load(Relaxed));
                Ramp {
                    gain,
                    target: gain,
                    left: 0,
                }
            })
            .collect();
        Self {
            controls,
            rate,
            position: 0,
            cycle: 0,
            parts: vec![[0.; 2]; lanes],
            region: None,
            bounds: 0..*edges.last().unwrap(),
            edges,
            samples,
            hits,
            held,
            cursor: 0,
            voices: Vec::with_capacity(POLYPHONY),
            ramps,
            fade: (rate / 200).max(1),
        }
    }
    pub fn frames(&self) -> u64 {
        *self.edges.last().unwrap()
    }
    pub fn boundary(&self) -> bool {
        self.position == self.edges[self.cycle]
    }
    pub(crate) fn looping(&self) -> bool {
        self.region.is_some()
    }
    pub(crate) fn set_loop(&mut self, range: Option<std::ops::Range<usize>>) {
        self.region = range.filter(|r| !r.is_empty() && r.end < self.edges.len());
        self.bounds = self
            .region
            .as_ref()
            .map_or(0..self.frames(), |r| self.edges[r.start]..self.edges[r.end]);
        if let Some(r) = &self.region
            && !r.contains(&self.cycle)
        {
            self.seek_cycle(r.start as u64);
        }
    }
    pub fn seek_cycle(&mut self, ordinal: u64) {
        self.start_cycle(ordinal, None)
    }
    pub(crate) fn start_cycle(&mut self, ordinal: u64, previous: Option<&Self>) {
        self.cycle = (ordinal % (self.edges.len() - 1) as u64) as usize;
        if let Some(r) = &self.region
            && !r.contains(&self.cycle)
        {
            self.cycle = r.start;
        }
        self.position = self.edges[self.cycle];
        self.cursor = self.hits.partition_point(|h| h.frame < self.position);
        self.voices.clear();
        let mut used = [false; POLYPHONY];
        for &index in &self.held[self.cycle] {
            let hit = self.hits[index];
            // Carry oscillator, filter and noise state across an Apply. Keep the
            // old voices intact for the crossfade, including duplicate unisons.
            if let Some(old) = previous
                && old.position == self.position
                && let Some((i, v)) = old.voices.iter().enumerate().find(|(i, v)| {
                    !used[*i]
                        && Hit {
                            lane: hit.lane,
                            ..v.hit
                        } == hit
                        && old.controls.score.tracks[v.hit.lane].name
                            == self.controls.score.tracks[hit.lane].name
                })
            {
                used[i] = true;
                self.voices.push(Voice { hit, ..*v });
            } else {
                let mut voice = Voice::new(hit, index);
                voice.seek(self.position - hit.frame);
                self.voices.push(voice);
            }
        }
    }
    pub fn render(&mut self) -> Stereo {
        let frame = self.position;
        while let Some(&hit) = self.hits.get(self.cursor).filter(|h| h.frame == frame) {
            if self.voices.len() == POLYPHONY {
                self.voices.remove(0);
            }
            self.voices.push(Voice::new(hit, self.cursor));
            self.cursor += 1;
        }
        self.parts.fill([0.; 2]);
        self.voices.retain_mut(|v| {
            if let Some(pair) = v.tick(frame, &self.samples) {
                let part = &mut self.parts[v.hit.lane];
                part[0] += pair[0];
                part[1] += pair[1];
                true
            } else {
                false
            }
        });
        let edge = ((frame - self.bounds.start).min(self.bounds.end - 1 - frame) as f32
            / self.fade as f32)
            .min(1.);
        let mut sum = [0.; 2];
        for (i, part) in self.parts.iter_mut().enumerate() {
            let level = &self.controls.lanes[i];
            let gain = self.ramps[i].step(level, self.fade) * edge;
            for k in 0..2 {
                part[k] *= gain;
                sum[k] += part[k]
            }
            level.measure(*part)
        }
        self.controls.master.measure(sum);
        self.position += 1;
        if self.position == self.edges[self.cycle + 1] {
            self.cycle += 1;
            if self.position == self.bounds.end {
                self.seek_cycle(self.region.as_ref().map_or(0, |r| r.start as u64))
            }
        }
        sum
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_and_slice() {
        let mut e=crate::compile(r#"track("A",s("bd").speed(-1).begin(0.25).end(0.75).gain(1).pan(0).attack(0).decay(0).sustain(1));"#).unwrap().tracks.remove(0).events.remove(0);
        let samples = [Sample {
            rate: 44101,
            frames: (0..8).map(|i| [i as f32; 2]).collect(),
        }];
        let hit = Hit::new(&e, 0, 1, 0, 44101, Some((0, &samples[0])));
        let mut v = Voice {
            hit,
            phases: [0.; 7],
            noise: 1,
            low: [0.; 2],
            high: [0.; 2],
        };
        assert_eq!(
            (0..6)
                .filter_map(|i| v.tick(i, &samples).map(|x| x[0]))
                .collect::<Vec<_>>(),
            [5., 4., 3., 2.]
        );
        e.attack = 1.;
        let h = Hit::new(&e, 0, 24000, 0, 48000, None);
        assert_eq!(h.level(24000), 0.5);
        assert!((h.level(24001) - 0.5).abs() < 0.001);
    }
}

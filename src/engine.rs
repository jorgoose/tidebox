use crate::{
    Score,
    effects::{self, Rack},
    pattern::{Event, Time},
    samples::{Prepared, Sample},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    f32::consts::{FRAC_PI_2, TAU},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU32, AtomicU64, Ordering::Relaxed},
    },
};
pub type Stereo = [f32; 2];
#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Point {
    /// Absolute beat from the start of the arrangement (four beats per cycle).
    pub beat: usize,
    pub value: f32,
}

#[derive(Clone, Serialize, Deserialize, Debug, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Fader {
    pub gain: f32,
    pub mute: bool,
    pub solo: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub gain_curve: Vec<Point>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pan_curve: Vec<Point>,
    #[serde(default, skip_serializing_if = "Rack::is_empty")]
    pub fx: Rack,
}
impl Default for Fader {
    fn default() -> Self {
        Self {
            gain: 1.,
            mute: false,
            solo: false,
            gain_curve: Vec::new(),
            pan_curve: Vec::new(),
            fx: Rack::default(),
        }
    }
}
pub type Mix = BTreeMap<String, Fader>;
pub(crate) fn curve_values(
    points: &[Point],
    end: usize,
    default: f32,
) -> impl Iterator<Item = f32> + '_ {
    let points = &points[..points.partition_point(|p| p.beat <= end)];
    let mut next = 0;
    (0..=end).map(move |beat| {
        if points.get(next).is_some_and(|p| p.beat == beat) {
            next += 1;
        }
        if next == 0 {
            return points.first().map_or(default, |p| p.value);
        }
        let a = points[next - 1];
        let Some(b) = points.get(next) else {
            return a.value;
        };
        a.value + (b.value - a.value) * ((beat - a.beat) as f32 / (b.beat - a.beat) as f32)
    })
}

#[derive(Default)]
struct Level {
    target: [AtomicU32; 2],
    peak: AtomicU32,
    // Published once by the control thread. Each beat's gain and pan travel
    // together; the audio thread never takes ownership of editable vectors.
    automation: OnceLock<Box<[AtomicU64]>>,
    fx: effects::Control,
}
impl Level {
    fn automate(&self, fader: &Fader, beats: usize) {
        if self.automation.get().is_none()
            && fader.gain_curve.is_empty()
            && fader.pan_curve.is_empty()
        {
            return;
        }
        let values = curve_values(&fader.gain_curve, beats, 1.)
            .zip(curve_values(&fader.pan_curve, beats, 0.5))
            .map(|(gain, pan)| (u64::from(gain.to_bits()) << 32) | u64::from(pan.to_bits()));
        if let Some(table) = self.automation.get() {
            for (slot, value) in table.iter().zip(values) {
                slot.store(value, Relaxed);
            }
        } else {
            self.automation
                .get_or_init(|| values.map(AtomicU64::new).collect());
        }
    }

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
        self.publish_mix(mix, master, None);
    }

    // Stage all tracks in the inactive bank. A single bank flip at the
    // transport boundary changes every gain and FX target together.
    pub(crate) fn publish_mix(
        &self,
        mix: &Mix,
        master: f32,
        scene: Option<(&crate::project::Scene, usize)>,
    ) {
        let default = Fader::default();
        let settings = |name: &str| {
            scene
                .and_then(|(s, _)| s.tracks.get(name))
                .or_else(|| mix.get(name))
                .unwrap_or(&default)
        };
        let solo = self.score.tracks.iter().any(|tr| settings(&tr.name).solo);
        for (tr, l) in self.score.tracks.iter().zip(&self.lanes) {
            let f = settings(&tr.name);
            let gain = if f.mute || solo && !f.solo {
                0.
            } else {
                f.gain * master
            };
            if let Some((_, bank)) = scene {
                l.target[bank].store(gain.to_bits(), Relaxed);
                l.fx.stage(&f.fx, bank);
            } else {
                for target in &l.target {
                    target.store(gain.to_bits(), Relaxed);
                }
            }
        }
    }
    pub fn update_automation(&self, mix: &Mix, track: Option<&str>) {
        let default = Fader::default();
        for (tr, level) in self.score.tracks.iter().zip(&self.lanes) {
            if track.is_some_and(|name| name != tr.name) {
                continue;
            }
            let fader = mix.get(&tr.name).unwrap_or(&default);
            let beats = self.score.cycles as usize * 4;
            level.automate(fader, beats);
            level.fx.publish(&fader.fx, beats);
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
    automation: [f32; 2],
}
impl Ramp {
    fn automate(
        &mut self,
        table: &[AtomicU64],
        beat: usize,
        fraction: f32,
        limit: f32,
        part: &mut Stereo,
    ) {
        let unpack = |i: usize| {
            let v = table[i].load(Relaxed);
            [f32::from_bits((v >> 32) as u32), f32::from_bits(v as u32)]
        };
        let a = unpack(beat);
        let b = unpack(beat + 1);
        for k in 0..2 {
            let target = a[k] + (b[k] - a[k]) * fraction;
            // Limit discontinuities from live edits, not the curve itself.
            let last = self.automation[k];
            self.automation[k] = target.clamp(last - limit, last + limit);
        }
        let [gain, pan] = self.automation;
        part[0] *= gain * (2. * (1. - pan)).min(1.);
        part[1] *= gain * (2. * pan).min(1.);
    }

    fn step(&mut self, target: &AtomicU32, fade: u32) -> f32 {
        let x = f32::from_bits(target.load(Relaxed));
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
// All hits at this frame enter before the first tick. Only the newest
// POLYPHONY can survive; keep absolute indices for deterministic noise.
fn onset_batch(hits: &[Hit], cursor: &mut usize) -> std::ops::Range<usize> {
    let first = *cursor;
    let frame = hits[first].frame;
    *cursor += 1;
    if hits.get(*cursor).is_some_and(|h| h.frame == frame) {
        *cursor += hits[*cursor..].partition_point(|h| h.frame == frame);
    }
    first.max(cursor.saturating_sub(POLYPHONY))..*cursor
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
        let env = h.level(age);
        let volume = h.volume;
        if matches!(
            h.source,
            Source::Sine | Source::Triangle | Source::Saw | Source::Square
        ) {
            self.phases[0] = (p + d).fract();
        }
        let x = match h.source {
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
                let fraction = offset.fract() as f32;
                return Some(std::array::from_fn(|k| {
                    let x = a[k] + (b[k] - a[k]) * fraction;
                    self.shape(k, x, env) * volume[k]
                }));
            }
            Source::Super => {
                let mut x = 0.;
                for (i, phase) in self.phases.iter_mut().enumerate() {
                    let step = d * (1. + (i as f32 - 3.) * 0.003);
                    x += saw(*phase, step);
                    *phase = (*phase + step).fract()
                }
                x / 7.
            }
            Source::Noise => {
                self.noise ^= self.noise << 13;
                self.noise ^= self.noise >> 17;
                self.noise ^= self.noise << 5;
                self.noise as i32 as f32 / 2147483648.
            }
            Source::Sine => (p * TAU).sin(),
            Source::Triangle => 1. - 4. * (p - 0.5).abs(),
            Source::Saw => saw(p, d),
            Source::Square => {
                (if p < 0.5 { 1. } else { -1. }) + blep(p, d) - blep((p + 0.5).fract(), d)
            }
        };
        // Synths are mono until pan; both channels have identical filter history.
        let mono = self.shape(0, x, env);
        Some(volume.map(|gain| mono * gain))
    }

    fn shape(&mut self, k: usize, mut x: f32, env: f32) -> f32 {
        let h = &self.hit;
        x *= env;
        if h.hp > 0. {
            self.high[k] += h.hp * (x - self.high[k]);
            x -= self.high[k]
        }
        if h.lp > 0. {
            self.low[k] += h.lp * (x - self.low[k]);
            x = self.low[k]
        }
        if h.levels > 0. {
            x = (x * h.levels).round() / h.levels
        }
        if h.drive > 0. {
            x = (x * h.drive).tanh()
        }
        x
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
    beats: Vec<u64>,
    beat: usize,
    jumped: bool,
    edit_step: f32,
    region: Option<std::ops::Range<usize>>,
    bounds: std::ops::Range<u64>,
    samples: Vec<Sample>,
    hits: Vec<Hit>,
    held: Vec<Vec<usize>>,
    cursor: usize,
    voices: Vec<Voice>,
    ramps: Vec<Ramp>,
    fx: Vec<effects::Processor>,
    fade: u32,
}
impl Renderer {
    pub fn new(prepared: Prepared, rate: u32, mix: &Mix, master: f32) -> Self {
        let Prepared {
            score,
            samples,
            ids,
        } = prepared;
        let mut hits = Vec::with_capacity(score.tracks.iter().map(|t| t.events.len()).sum());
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
        let beats: Vec<_> = (0..=4 * score.cycles)
            .map(|i| score.frame(Time::new(i, 4), rate))
            .collect();
        // Index only voices crossing each boundary. Seeking in the callback must
        // never scan a whole score, allocate, or render the skipped audio.
        let mut held = Vec::with_capacity(score.cycles as usize);
        let mut active: Vec<usize> = Vec::with_capacity(POLYPHONY);
        let mut cursor = 0;
        for &edge in beats[..beats.len() - 1].iter().step_by(4) {
            while let Some(h) = hits.get(cursor).filter(|h| h.frame < edge) {
                let batch = onset_batch(&hits, &mut cursor);
                let room = POLYPHONY - batch.len();
                if active.len() > room {
                    // Onsets evict before the renderer expires voices at this frame.
                    active.retain(|&i| hits[i].active_at(h.frame - 1 - hits[i].frame));
                    if active.len() > room {
                        active.drain(..active.len() - room);
                    }
                }
                active.extend(batch);
            }
            active.retain(|&i| hits[i].active_at(edge - hits[i].frame));
            held.push(active.clone());
        }
        let fx = (0..lanes)
            .map(|_| effects::Processor::new(rate, score.bpm))
            .collect();
        let controls = Arc::new(Controls {
            score,
            lanes: (0..lanes).map(|_| Level::default()).collect(),
            master: Level::default(),
        });
        controls.update(mix, master);
        controls.update_automation(mix, None);
        let ramps = controls
            .lanes
            .iter()
            .map(|l| {
                let gain = f32::from_bits(l.target[0].load(Relaxed));
                Ramp {
                    gain,
                    target: gain,
                    left: 0,
                    automation: [1., 0.5],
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
            bounds: 0..*beats.last().unwrap(),
            beats,
            beat: 0,
            jumped: true,
            edit_step: 2. / (rate / 200).max(1) as f32,
            samples,
            hits,
            held,
            cursor: 0,
            voices: Vec::with_capacity(POLYPHONY),
            ramps,
            fx,
            fade: (rate / 200).max(1),
        }
    }
    /// Only for a fresh offline renderer. Replay from the oldest possibly
    /// audible onset, not a live seek (which approximates oscillator phase).
    pub(crate) fn preroll_start(&mut self, start: u64, mix: &Mix) -> u64 {
        if start == 0
            || self.controls.score.tracks.iter().any(|track| {
                mix.get(&track.name).is_some_and(|f| {
                    !f.fx.enabled.is_empty() || !f.gain_curve.is_empty() || !f.pan_curve.is_empty()
                })
            })
        {
            return 0;
        }

        // Include the preceding sample: a voice expiring at `start` can still
        // occupy a slot during admission. Older voices cannot steal newer ones.
        let restart = self
            .hits
            .iter()
            .take_while(|h| h.frame < start)
            .find(|h| h.active_at(start - 1 - h.frame))
            .map_or(start, |h| h.frame);
        if restart != 0 {
            self.position = restart;
            self.cursor = self.hits.partition_point(|h| h.frame < restart);
            self.beat = self.beats.partition_point(|&b| b <= restart) - 1;
            self.cycle = self.beat / 4;
        }
        restart
    }

    pub fn frames(&self) -> u64 {
        *self.beats.last().unwrap()
    }
    pub(crate) fn beat_boundary(&self) -> bool {
        self.position == self.beats[self.beat]
    }
    pub fn boundary(&self) -> bool {
        self.position == self.beats[4 * self.cycle]
    }
    pub(crate) fn looping(&self) -> bool {
        self.region.is_some()
    }
    pub(crate) fn set_loop(&mut self, range: Option<std::ops::Range<usize>>) {
        self.region =
            range.filter(|r| !r.is_empty() && r.end <= self.controls.score.cycles as usize);
        self.bounds = self.region.as_ref().map_or(0..self.frames(), |r| {
            self.beats[4 * r.start]..self.beats[4 * r.end]
        });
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
        self.cycle = (ordinal % self.controls.score.cycles as u64) as usize;
        if let Some(r) = &self.region
            && !r.contains(&self.cycle)
        {
            self.cycle = r.start;
        }
        self.beat = 4 * self.cycle;
        self.position = self.beats[self.beat];
        self.jumped = true;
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
        self.render_bank(0)
    }
    pub(crate) fn render_bank(&mut self, bank: usize) -> Stereo {
        let frame = self.position;
        if self.hits.get(self.cursor).is_some_and(|h| h.frame == frame) {
            let batch = onset_batch(&self.hits, &mut self.cursor);
            let room = POLYPHONY - batch.len();
            if self.voices.len() > room {
                self.voices.drain(..self.voices.len() - room);
            }
            for i in batch {
                self.voices.push(Voice::new(self.hits[i], i));
            }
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
        let start = self.beats[self.beat];
        let end = self.beats[self.beat + 1];
        let fraction = (frame - start) as f32 / (end - start) as f32;
        let jump = std::mem::take(&mut self.jumped);
        let limit = if jump { 2. } else { self.edit_step };
        for (i, part) in self.parts.iter_mut().enumerate() {
            let level = &self.controls.lanes[i];
            self.fx[i].process(&level.fx, bank, frame, self.beat, fraction, jump, part);
            let gain = self.ramps[i].step(&level.target[bank], self.fade) * edge;
            if let Some(table) = level.automation.get() {
                self.ramps[i].automate(table, self.beat, fraction, limit, part);
            }
            for k in 0..2 {
                part[k] *= gain;
                sum[k] += part[k]
            }
            level.measure(*part)
        }
        self.controls.master.measure(sum);
        self.position += 1;
        if self.position == end {
            self.beat += 1;
            self.cycle = self.beat / 4;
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
    fn bursts_and_held_voices_match_scalar_stealing() {
        // One cycle = 8000 frames. The first group includes a voice expiring
        // exactly at admission; a zero-gate onset still gets to steal a slot.
        for count in [1, 127, 128, 129, 4096] {
            let mut score = crate::compile(
                r#"setcpm(60);length(2);track("A",s("noise"));track("B",s("noise"));"#,
            )
            .unwrap();
            let template = score.tracks[0].events[0].clone();
            for track in &mut score.tracks {
                track.events.clear();
            }
            let mut add = |lane: usize, start, end| {
                score.tracks[lane].events.push(Event {
                    start: Time::new(start, 8000),
                    end: Time::new(end, 8000),
                    attack: 0.,
                    release: 0.,
                    ..template.clone()
                });
            };
            add(0, 0, 9000);
            add(1, 0, 16);
            add(1, 0, 9000);
            for i in 0..count {
                add(i % 2, 16, if i == 3 { 16 } else { 9000 });
            }
            add(0, 24, 9000);
            add(1, 8003, 9000);
            let mut r = Renderer::new(
                crate::samples::prepare(score.into(), None, false).unwrap(),
                8000,
                &Mix::new(),
                0.8,
            );
            let mut cursor = 0;
            let mut voices: Vec<(usize, Voice)> = Vec::new();
            for frame in (0..32).chain(8000..8008) {
                if frame == 8000 {
                    r.seek_cycle(1);
                    voices.retain(|(_, v)| v.hit.active_at(frame - v.hit.frame));
                    for (index, v) in &mut voices {
                        *v = Voice::new(v.hit, *index);
                        v.seek(frame - v.hit.frame);
                    }
                }
                while let Some(&hit) = r.hits.get(cursor).filter(|h| h.frame == frame) {
                    if voices.len() == POLYPHONY {
                        voices.remove(0);
                    }
                    voices.push((cursor, Voice::new(hit, cursor)));
                    cursor += 1;
                }
                let mut parts = [[0f32; 2]; 2];
                voices.retain_mut(|(_, v)| {
                    let Some([l, r]) = v.tick(frame, &[]) else {
                        return false;
                    };
                    parts[v.hit.lane][0] += l;
                    parts[v.hit.lane][1] += r;
                    true
                });
                let gain = 0.8 * (frame as f32 / 40.).min(1.);
                let mut master = [0f32; 2];
                for part in &mut parts {
                    for k in 0..2 {
                        part[k] *= gain;
                        master[k] += part[k];
                    }
                }
                assert_eq!(
                    r.render().map(f32::to_bits),
                    master.map(f32::to_bits),
                    "burst {count} at frame {frame}"
                );
                for (actual, expected) in r.parts.iter().zip(parts) {
                    assert_eq!(actual.map(f32::to_bits), expected.map(f32::to_bits));
                }
            }
        }
    }

    #[test]
    fn synth_and_reversed_clip_match_stereo_signal_chain() {
        let mut event = crate::compile(
            r#"track("A",s("saw").legato(1).pan(0.3).attack(0).hpf(80).lpf(2000).crush(9).distort(2));"#,
        ).unwrap().tracks.remove(0).events.remove(0);
        event.release = 0.002;
        event.speed = -0.5;
        let samples = [Sample {
            rate: 8000,
            frames: (0..32)
                .map(|i| [i as f32 / 32., (i as f32 * 0.4).sin()])
                .collect(),
        }];
        for clip in [false, true] {
            let h = Hit::new(&event, 0, 52, 0, 8000, clip.then_some((0, &samples[0])));
            let mut voice = Voice::new(h, 0);
            let mut low = [0.; 2];
            let mut high = [0.; 2];
            let mut phase = 0.;
            let end = if clip { 64 } else { 68 };
            for age in 0..end {
                let mut pair = if clip {
                    let i = 31 - age as usize / 2;
                    let a = samples[0].frames[i];
                    let b = samples[0].frames[i.saturating_sub(1)];
                    std::array::from_fn(|k| a[k] + (b[k] - a[k]) * (age % 2) as f32 * 0.5)
                } else {
                    let x = saw(phase, h.phase_step);
                    phase = (phase + h.phase_step).fract();
                    [x; 2]
                };
                for (k, x) in pair.iter_mut().enumerate() {
                    *x *= h.level(age);
                    high[k] += h.hp * (*x - high[k]);
                    *x -= high[k];
                    low[k] += h.lp * (*x - low[k]);
                    *x = (low[k] * h.levels).round() / h.levels;
                    *x = (*x * h.drive).tanh() * h.volume[k];
                }
                assert_eq!(
                    voice.tick(age, &samples).unwrap().map(f32::to_bits),
                    pair.map(f32::to_bits)
                );
            }
            assert_eq!(voice.tick(end, &samples), None);
        }
    }

    #[test]
    fn beat_automation_follows_seeks_loops_and_live_edits() {
        let score = Arc::new(
            crate::compile(r#"setcpm(60);length(3);track("A",note("a4").s("square").gain(0.2));"#)
                .unwrap(),
        );
        let render = |mix: &Mix| {
            Renderer::new(
                crate::samples::prepare(score.clone(), None, false).unwrap(),
                8000,
                mix,
                0.8,
            )
        };
        let mut mix = Mix::new();
        let f = mix.entry("A".into()).or_default();
        f.gain = 0.5;
        let mut dry = render(&mix);
        let f = mix.get_mut("A").unwrap();
        f.gain_curve = vec![
            Point {
                beat: 2,
                value: 0.5,
            },
            Point {
                beat: 6,
                value: 1.5,
            },
        ];
        f.pan_curve = vec![Point { beat: 2, value: 0. }, Point { beat: 6, value: 1. }];
        let mut wet = render(&mix);
        for frame in 0..16000 {
            let [l, r] = dry.render();
            let pan = ((frame as f32 - 4000.) / 8000.).clamp(0., 1.);
            let gain = 0.5 + pan;
            let got = wet.render();
            assert!((got[0] - l * gain * (2. * (1. - pan)).min(1.)).abs() < 1e-6);
            assert!((got[1] - r * gain * (2. * pan).min(1.)).abs() < 1e-6);
        }
        wet.seek_cycle(0);
        let energy = |renderer: &mut Renderer| {
            let mut total = [0.; 2];
            for _ in 0..256 {
                let [l, r] = renderer.render();
                total[0] += l.abs();
                total[1] += r.abs();
            }
            total
        };
        let [l, r] = energy(&mut wet);
        assert!(l > 0.1 && r == 0.);
        wet.set_loop(Some(2..3));
        for _ in 0..8000 {
            wet.render();
        }
        let [l, r] = energy(&mut wet);
        assert!(r > 0.1 && l == 0.);
        let f = mix.get_mut("A").unwrap();
        f.gain_curve.clear();
        f.pan_curve = vec![Point {
            beat: 13,
            value: 1.,
        }];
        wet.controls.update_automation(&mix, Some("A"));
        for _ in 0..40 {
            wet.render();
        }
        let [l, r] = energy(&mut wet);
        assert!(l > 0.1 && (l - r).abs() < 1e-5);
    }

    #[test]
    fn seeking_and_looping_reset_echoes_and_read_absolute_fx_points() {
        use effects::{
            Effect::Delay,
            Param::{DelayMix, Division},
        };
        let score = Arc::new(
            crate::compile(r#"setcpm(60);length(2);track("A",note("a4").gain(0.1));"#).unwrap(),
        );
        let mut mix = Mix::new();
        let fx = &mut mix.entry("A".into()).or_default().fx;
        fx.enabled.insert(Delay);
        fx.values.insert(Division, 3.);
        fx.curves.insert(
            DelayMix,
            vec![Point { beat: 0, value: 0. }, Point { beat: 4, value: 1. }],
        );
        let mut live = Renderer::new(
            crate::samples::prepare(score, None, false).unwrap(),
            8000,
            &mix,
            0.8,
        );
        let audible = |r: &mut Renderer| (0..1000).map(|_| r.render()[0].abs()).sum::<f32>() > 0.1;
        assert!(audible(&mut live));
        live.set_loop(Some(1..2));
        for _ in 0..2 {
            // Fully wet eighth-note delay at 240 BPM: one silent block, then echoes.
            assert!(!audible(&mut live));
            assert!(audible(&mut live));
            for _ in 2000..8000 {
                live.render();
            }
        }
        live.set_loop(None);
        live.seek_cycle(0);
        assert!(audible(&mut live));
    }

    #[test]
    fn live_rack_bypass_and_automation_do_not_restart_the_track() {
        use effects::{
            Effect::Compressor,
            Param::{Makeup, Ratio},
        };
        let score = Arc::new(
            crate::compile(r#"setcpm(60);length(2);track("A",note("c4").gain(0.1));"#).unwrap(),
        );
        let render = || {
            Renderer::new(
                crate::samples::prepare(score.clone(), None, false).unwrap(),
                8000,
                &Mix::new(),
                0.8,
            )
        };
        let mut dry = render();
        let mut wet = render();
        let compare = |dry: &mut Renderer, wet: &mut Renderer, factor: f32| {
            let mut energy = 0.;
            for frame in 0..512 {
                let sample = dry.render()[0];
                let got = wet.render()[0];
                if frame > 160 {
                    assert!((got - sample * factor).abs() < 1e-6);
                    energy += sample.abs();
                }
            }
            assert!(energy > 0.01);
        };
        compare(&mut dry, &mut wet, 1.);
        let mut mix = Mix::new();
        let fx = &mut mix.entry("A".into()).or_default().fx;
        fx.enabled.insert(Compressor);
        fx.values.insert(Ratio, 1.);
        fx.values.insert(Makeup, 6.);
        wet.controls.update_automation(&mix, Some("A"));
        compare(&mut dry, &mut wet, 10f32.powf(6. / 20.));
        mix.get_mut("A").unwrap().fx.curves.insert(
            Makeup,
            vec![Point {
                beat: 0,
                value: 12.,
            }],
        );
        wet.controls.update_automation(&mix, Some("A"));
        compare(&mut dry, &mut wet, 10f32.powf(12. / 20.));
        mix.get_mut("A").unwrap().fx.curves.clear();
        wet.controls.update_automation(&mix, Some("A"));
        compare(&mut dry, &mut wet, 10f32.powf(6. / 20.));
        mix.get_mut("A").unwrap().fx.enabled.clear();
        wet.controls.update_automation(&mix, Some("A"));
        compare(&mut dry, &mut wet, 1.);
    }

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

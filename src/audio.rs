use crate::{
    engine::{Controls, Mix, PreviewVoice, Renderer, Stereo},
    project::{Quantize, Scene},
};
use cpal::{
    FromSample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::{
    Arc, OnceLock,
    atomic::{AtomicBool, AtomicU64, Ordering::*},
};
mod recording;
pub use recording::RecordingState;
const CAPACITY: usize = 6;
struct Audition {
    number: u64,
    voice: Box<PreviewVoice>,
}
struct Revision {
    number: u64,
    renderer: Box<Renderer>,
}
#[derive(Default)]
struct Profile {
    calls: AtomicU64,
    total_ns: AtomicU64,
    max_ns: AtomicU64,
    over_budget: AtomicU64,
    xruns: AtomicU64,
}
impl Profile {
    fn block(&self, ns: u64, frames: usize, rate: u32) {
        self.calls.fetch_add(1, Relaxed);
        self.total_ns.fetch_add(ns, Relaxed);
        self.max_ns.fetch_max(ns, Relaxed);
        if ns > frames as u64 * 1_000_000_000 / u64::from(rate) {
            self.over_budget.fetch_add(1, Relaxed);
        }
    }
    fn report(&self, rate: u32) {
        let calls = self.calls.load(Relaxed);
        let total = self.total_ns.load(Relaxed);
        eprintln!(
            "Tidebox audio: rate={rate} calls={calls} total_ns={total} mean_ns={} max_ns={} over_budget={} xruns={}",
            total / calls.max(1),
            self.max_ns.load(Relaxed),
            self.over_budget.load(Relaxed),
            self.xruns.load(Relaxed)
        );
    }
}
// Low bit selects the audible bank. The callback commits an armed launch
// and acknowledges it in the same atomic operation, even across Apply.
const BANK: u64 = 1;
const NOW: u64 = 2;
const BEAT: u64 = 4;
const CYCLE: u64 = 6;

#[derive(Clone, Copy)]
pub struct SceneLaunch(usize);

impl SceneLaunch {
    pub fn stage(self, controls: &Controls, scene: &Scene, mix: &Mix, master: f32) {
        controls.publish_mix(mix, master, Some((scene, self.0)));
    }
}

#[derive(Default)]
struct Clock {
    profile: Profile,
    active: AtomicU64,
    settled: AtomicU64,
    wanted: AtomicU64,
    position: AtomicU64,
    lost: AtomicBool,
    stop: AtomicBool,
    // Zero means no seek; cycle numbers here are one-based.
    seek: AtomicU64,
    region: AtomicU64,
    scene: AtomicU64,
    preview: AtomicU64,
}
#[doc(hidden)]
pub struct Callback {
    rate: u32,
    profiling: bool,
    tap: recording::Tap,
    clock: Arc<Clock>,
    ready: Consumer<Revision>,
    retired: Producer<Revision>,
    previews: Consumer<Audition>,
    finished: Producer<Audition>,
    monitor: Option<Audition>,
    current: Option<Revision>,
    pending: Option<Revision>,
    tail: Option<Revision>,
    ordinal: u64,
    region: u64,
    fade: u32,
    left: u32,
}
fn unpack(region: u64) -> Option<std::ops::Range<usize>> {
    (region != 0).then_some((region >> 32) as usize..region as u32 as usize)
}
impl Callback {
    // Every submitted box has a reserved slot in the return ring. Nothing
    // owning score or sample storage is dropped on the real-time thread.
    fn retire(&mut self, r: Revision) {
        if let Err(e) = self.retired.push(r) {
            unreachable!("return slot accounting: {e}")
        }
    }
    fn begin(&mut self) {
        while let Ok(next) = self.previews.pop() {
            if let Some(old) = self.monitor.replace(next) {
                self.return_preview(old);
            }
        }
        if self
            .monitor
            .as_ref()
            .is_some_and(|p| p.number != self.clock.preview.load(Acquire))
        {
            let old = self.monitor.take().unwrap();
            self.return_preview(old);
        }
        if self.clock.stop.swap(false, AcqRel) {
            for r in [self.current.take(), self.tail.take(), self.pending.take()]
                .into_iter()
                .flatten()
            {
                self.clock.settled.fetch_max(r.number, AcqRel);
                self.retire(r)
            }
            self.ordinal = 0;
            self.clock.position.store(0, Relaxed);
            self.clock.active.store(0, Release)
        }
        let region = self.clock.region.load(Acquire);
        if self.region != region {
            self.region = region;
            if let Some(r) = &mut self.current {
                let old = r.renderer.position;
                r.renderer.set_loop(unpack(region));
                self.ordinal = r.renderer.cycle as u64;
                if old != r.renderer.position
                    && let Some(tail) = self.tail.take()
                {
                    self.retire(tail);
                }
            }
        }
        if let Some(cycle) = self.clock.seek.swap(0, AcqRel).checked_sub(1)
            && let Some(current) = &mut self.current
        {
            current.renderer.seek_cycle(cycle);
            self.ordinal = current.renderer.cycle as u64;
            if let Some(tail) = self.tail.take() {
                self.retire(tail);
            }
        }
        while let Ok(r) = self.ready.pop() {
            if let Some(old) = self.pending.replace(r) {
                self.clock.settled.fetch_max(old.number, AcqRel);
                self.retire(old)
            }
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|r| r.number != self.clock.wanted.load(Acquire))
        {
            let stale = self.pending.take().unwrap();
            self.clock.settled.fetch_max(stale.number, AcqRel);
            self.retire(stale)
        }
    }
    fn next(&mut self) -> Stereo {
        if self.pending.is_some() && self.current.as_ref().is_none_or(|r| r.renderer.boundary()) {
            let mut next = self.pending.take().unwrap();
            if next.number == self.clock.wanted.load(Acquire) {
                let number = next.number;
                next.renderer.set_loop(unpack(self.region));
                if let Some(old) = &self.current {
                    next.renderer.start_cycle(self.ordinal, Some(&old.renderer));
                }
                if self.current.is_none() || next.renderer.looping() {
                    self.ordinal = next.renderer.cycle as u64;
                }
                if let Some(tail) = self.tail.take() {
                    self.retire(tail);
                }
                self.tail = self.current.replace(next);
                self.left = self.fade;
                self.clock
                    .active
                    .store(self.current.as_ref().unwrap().number, Release);
                self.clock.settled.fetch_max(number, AcqRel);
            } else {
                self.clock.settled.fetch_max(next.number, AcqRel);
                self.retire(next)
            }
        }
        let Some(active) = &mut self.current else {
            return [0.; 2];
        };
        let state = self.clock.scene.load(Acquire);
        let mut bank = state & BANK;
        let due = match state & !BANK {
            NOW => true,
            BEAT => active.renderer.beat_boundary(),
            CYCLE => active.renderer.boundary(),
            _ => false,
        };
        if due
            && self
                .clock
                .scene
                .compare_exchange(state, bank ^ BANK, AcqRel, Acquire)
                .is_ok()
        {
            bank ^= BANK;
        }
        let mut pair = active.renderer.render_bank(bank as usize);
        if active.renderer.boundary() {
            self.ordinal = if active.renderer.looping() {
                active.renderer.cycle as u64
            } else {
                self.ordinal + 1
            };
        }
        if let Some(old) = &mut self.tail {
            let prev = old.renderer.render_bank(bank as usize);
            let blend = self.left as f32 / self.fade as f32;
            for i in 0..2 {
                pair[i] += (prev[i] - pair[i]) * blend
            }
            self.left -= 1;
            if self.left == 0 {
                let old = self.tail.take().unwrap();
                self.retire(old)
            }
        }
        pair
    }
    fn return_preview(&mut self, old: Audition) {
        self.finished
            .push(old)
            .unwrap_or_else(|_| unreachable!("preview return slot"));
    }
    fn monitor(&mut self, mut pair: Stereo) -> Stereo {
        if let Some(p) = &mut self.monitor {
            if let Some([l, r]) = p.voice.tick() {
                pair[0] += l;
                pair[1] += r;
            } else {
                let old = self.monitor.take().unwrap();
                let _ = self
                    .clock
                    .preview
                    .compare_exchange(old.number, 0, AcqRel, Acquire);
                self.return_preview(old);
            }
        }
        pair
    }
    #[doc(hidden)]
    pub fn fill<T: SizedSample + FromSample<f32>>(&mut self, buf: &mut [T], channels: usize) {
        let started = self.profiling.then(std::time::Instant::now);
        self.tap.begin();
        self.begin();
        for frame in buf.chunks_exact_mut(channels) {
            let pair = self.next();
            self.tap.frame(pair, self.current.is_some());
            let [l, r] = self.monitor(pair);
            let convert = |x: f32| T::from_sample(x.clamp(-1., 1.));
            if channels == 1 {
                frame[0] = convert((l + r) * 0.5)
            } else {
                frame[0] = convert(l);
                frame[1] = convert(r);
                frame[2..].fill(T::EQUILIBRIUM)
            }
        }
        self.tap.finish();
        self.clock.position.store(
            self.current.as_ref().map_or(0, |r| r.renderer.position),
            Release,
        );
        if let Some(started) = started {
            self.clock.profile.block(
                started.elapsed().as_nanos() as u64,
                buf.len() / channels,
                self.rate,
            );
        }
    }
}
pub struct Audio {
    profiling: bool,
    _stream: Option<cpal::Stream>,
    recorder: recording::Recorder,
    pub rate: u32,
    clock: Arc<Clock>,
    ready: Producer<Revision>,
    retired: Consumer<Revision>,
    outstanding: usize,
    latest: Option<Revision>,
    previews: Producer<Audition>,
    finished: Consumer<Audition>,
    preview_slots: usize,
    preview_id: u64,
    next_preview: Option<Audition>,
}
impl Audio {
    #[doc(hidden)]
    pub fn pair(rate: u32) -> (Self, Callback) {
        let (recorder, tap) = recording::pair(rate as usize * 2);
        let (tx, rx) = RingBuffer::new(CAPACITY);
        let (back, done) = RingBuffer::new(CAPACITY);
        let clock = Arc::<Clock>::default();
        let (previews, requests) = RingBuffer::new(CAPACITY);
        let (finished, returns) = RingBuffer::new(CAPACITY);
        (
            Self {
                _stream: None,
                profiling: false,
                recorder,
                rate,
                clock: clock.clone(),
                ready: tx,
                retired: done,
                outstanding: 0,
                latest: None,
                previews,
                finished: returns,
                preview_slots: 0,
                preview_id: 0,
                next_preview: None,
            },
            Callback {
                rate,
                profiling: false,
                tap,
                clock,
                ready: rx,
                retired: back,
                previews: requests,
                finished,
                monitor: None,
                current: None,
                pending: None,
                tail: None,
                ordinal: 0,
                region: 0,
                fade: (rate / 200).max(1),
                left: 0,
            },
        )
    }
    pub fn open() -> Result<Self, String> {
        let device = cpal::default_host()
            .default_output_device()
            .ok_or("No default output device")?;
        let supported = device.default_output_config().map_err(|e| e.to_string())?;
        let config = supported.config();
        let channels = config.channels as usize;
        let (mut audio, mut cb) = Self::pair(config.sample_rate);
        let clock = audio.clock.clone();
        static PROFILE: OnceLock<bool> = OnceLock::new();
        cb.profiling = *PROFILE.get_or_init(|| {
            std::env::var_os("TIDEBOX_PROFILE").as_deref() == Some(std::ffi::OsStr::new("1"))
        });
        let error = move |error: cpal::Error| {
            if error.kind() == cpal::ErrorKind::Xrun {
                clock.profile.xruns.fetch_add(1, Relaxed);
            } else {
                clock.lost.store(true, Release);
            }
        };
        macro_rules! build {
            ($ty:ty) => {
                device.build_output_stream(
                    config,
                    move |buf: &mut [$ty], _| cb.fill(buf, channels),
                    error,
                    None,
                )
            };
        }
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build!(f32),
            SampleFormat::F64 => build!(f64),
            SampleFormat::I16 => build!(i16),
            SampleFormat::I32 => build!(i32),
            SampleFormat::U16 => build!(u16),
            f => return Err(format!("Unsupported device format {f:?}")),
        }
        .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        audio._stream = Some(stream);
        audio.profiling = *PROFILE.get().unwrap();
        Ok(audio)
    }
    pub fn request(&mut self, number: u64) {
        if let Some(old) = self.latest.take() {
            self.clock.settled.fetch_max(old.number, AcqRel);
        }
        self.clock.wanted.store(number, Release);
    }
    pub fn submit(&mut self, number: u64, renderer: Box<Renderer>) {
        if number == self.clock.wanted.load(Acquire) {
            if let Some(old) = self.latest.replace(Revision { number, renderer })
                && old.number != number
            {
                self.clock.settled.fetch_max(old.number, AcqRel);
            }
            self.poll()
        } else {
            self.clock.settled.fetch_max(number, AcqRel);
        }
    }
    pub fn poll(&mut self) {
        while self.finished.pop().is_ok() {
            self.preview_slots -= 1;
        }
        if self.preview_slots < CAPACITY
            && let Some(p) = self.next_preview.take()
        {
            self.previews.push(p).unwrap_or_else(|_| unreachable!());
            self.preview_slots += 1;
        }
        while self.retired.pop().is_ok() {
            self.outstanding -= 1
        }
        if self.outstanding < CAPACITY
            && let Some(r) = self.latest.take()
        {
            self.ready.push(r).unwrap_or_else(|_| unreachable!());
            self.outstanding += 1
        }
    }
    /// Stage against every live/submitted score before arming the audio clock.
    /// Cancel or reconcile the prior request before reusing its bank.
    pub fn queue_scene<'a>(
        &self,
        when: Quantize,
        scene: &Scene,
        mix: &Mix,
        master: f32,
        controls: impl Iterator<Item = &'a Controls>,
    ) -> SceneLaunch {
        let bank = self.clock.scene.fetch_and(BANK, AcqRel) & BANK;
        let launch = SceneLaunch((bank ^ BANK) as usize);
        for control in controls {
            launch.stage(control, scene, mix, master);
        }
        let timing = match when {
            Quantize::Now => NOW,
            Quantize::Beat => BEAT,
            Quantize::Cycle => CYCLE,
        };
        self.clock.scene.store(bank | timing, Release);
        launch
    }

    pub fn scene_pending(&self) -> bool {
        self.clock.scene.load(Acquire) > BANK
    }

    /// False if the callback had already committed the switch.
    pub fn cancel_scene(&self) -> bool {
        self.clock.scene.fetch_and(BANK, AcqRel) > BANK
    }

    pub fn set_loop(&self, range: Option<std::ops::Range<usize>>) {
        let packed = range
            .filter(|r| !r.is_empty() && u32::try_from(r.end).is_ok())
            .map_or(0, |r| ((r.start as u64) << 32) | r.end as u64);
        self.clock.region.store(packed, Release);
    }
    pub fn seek(&self, cycle: usize) {
        self.clock.seek.store(cycle as u64 + 1, Release)
    }
    pub fn preview(&mut self, voice: Box<PreviewVoice>) {
        self.preview_id += 1;
        self.clock.preview.store(self.preview_id, Release);
        self.next_preview = Some(Audition {
            number: self.preview_id,
            voice,
        });
        self.poll();
    }
    pub fn stop_preview(&mut self) {
        self.clock.preview.store(0, Release);
        self.next_preview = None;
    }
    pub fn previewing(&self) -> bool {
        self.clock.preview.load(Acquire) != 0
    }
    pub fn stop(&mut self) {
        self.cancel_scene();
        self.end_recording();
        self.stop_preview();
        self.request(0);
        self.clock.seek.store(0, Release);
        self.clock.stop.store(true, Release)
    }
    pub fn xruns(&self) -> u64 {
        self.clock.profile.xruns.load(Relaxed)
    }
    pub fn lost(&self) -> bool {
        self.clock.lost.load(Acquire)
    }
    pub fn active(&self) -> u64 {
        self.clock.active.load(Acquire)
    }
    /// Highest revision the callback will never apply later (applied or rejected).
    pub fn settled(&self) -> u64 {
        self.clock.settled.load(Acquire)
    }
    pub fn position(&self) -> u64 {
        self.clock.position.load(Acquire)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{compile, engine::Mix, samples::prepare};
    fn make(cpm: i32) -> Box<Renderer> {
        let s = compile(&format!(r#"setcpm({cpm});track("A",note("a4*3").pan(0));"#)).unwrap();
        Box::new(Renderer::new(
            prepare(s.into(), None, false).unwrap(),
            48000,
            &Mix::new(),
            0.8,
        ))
    }
    #[test]
    fn callback_budget_counts_frames_not_samples() {
        let (audio, mut callback) = Audio::pair(48000);
        callback.fill(&mut [0f32; 96], 2);
        let p = &audio.clock.profile;
        assert_eq!(p.calls.load(Relaxed), 0);
        p.block(1_000_000, 48, 48000);
        p.block(1_000_001, 48, 48000);
        assert_eq!(p.over_budget.load(Relaxed), 1);
        assert_eq!(p.total_ns.load(Relaxed), 2_000_001);
        assert_eq!(p.max_ns.load(Relaxed), 1_000_001);
        callback.profiling = true;
        callback.fill(&mut [0f32; 96], 2);
        assert_eq!(p.calls.load(Relaxed), 3);
    }
    #[test]
    fn settled_tracks_applied_rejected_and_dropped_revisions() {
        let (mut a, mut cb) = Audio::pair(48000);
        a.request(1);
        a.submit(1, make(30));
        assert_eq!(a.settled(), 0);
        cb.fill(&mut [0f32; 2], 1);
        assert_eq!((a.active(), a.settled()), (1, 1));

        a.request(2);
        a.submit(2, make(60));
        a.request(3);
        cb.fill(&mut [0f32; 2], 1);
        assert_eq!((a.active(), a.settled()), (1, 2));

        let (mut a, mut cb) = Audio::pair(48000);
        for n in 1..=CAPACITY as u64 {
            a.request(n);
            a.submit(n, make(30));
        }
        a.request(7);
        a.submit(7, make(30));
        a.request(8);
        assert_eq!(a.settled(), 7);
        cb.fill(&mut [0f32; 2], 1);
        assert_eq!((a.active(), a.settled()), (0, 7));

        let (mut a, mut cb) = Audio::pair(48000);
        a.request(1);
        a.submit(1, make(30));
        cb.fill(&mut [0f32; 2], 1);
        a.request(2);
        a.submit(2, make(30));
        a.stop();
        cb.fill(&mut [0f32; 2], 1);
        assert_eq!((a.active(), a.settled()), (0, 2));
    }
    #[test]
    fn boundaries_and_late_results() {
        let (mut a, mut cb) = Audio::pair(48000);
        a.request(1);
        a.submit(1, make(30));
        let mut buf = vec![0f32; 95990];
        cb.fill(&mut buf, 1);
        assert_eq!(a.active(), 1);
        a.request(2);
        a.submit(2, make(60));
        cb.fill(&mut buf[..127], 1);
        assert_eq!(a.active(), 2);
        assert_eq!(a.position(), 48117);
        a.request(3);
        assert!(compile("broken!").is_err());
        cb.fill(&mut buf, 1);
        assert_eq!(a.active(), 2);
        a.stop();
        a.submit(3, make(30));
        cb.fill(&mut buf, 1);
        assert!(buf.iter().all(|v| *v == 0.));
        assert_eq!((a.position(), a.active()), (0, 0))
    }
    #[test]
    fn applying_does_not_retrigger_or_drop_held_voices() {
        let halo = include_str!("../examples/halo.rhai");
        let mut mix = Mix::new();
        mix.entry("Shore".into()).or_default().solo = true;
        let build = |src: &str| {
            let score = compile(src).unwrap();
            let prepared = prepare(score.into(), None, false).unwrap();
            Box::new(Renderer::new(prepared, 8000, &mix, 0.8))
        };
        let mut control = build(halo);
        let mut expected = vec![0.; 120_000];
        for pair in expected.chunks_exact_mut(2) {
            pair.copy_from_slice(&control.render());
        }
        assert!(expected[80_000..100_000].iter().any(|x| x.abs() > 0.01));
        for src in [halo.to_owned(), halo.replace("gain(0.10)", "gain(0.05)")] {
            let (mut a, mut cb) = Audio::pair(8000);
            a.request(1);
            a.submit(1, build(halo));
            let mut actual = vec![0f32; expected.len()];
            cb.fill(&mut actual[..40_000], 2);
            a.request(2);
            a.submit(2, build(&src));
            cb.fill(&mut actual[40_000..], 2);
            assert_eq!(a.active(), 2);
            assert!(actual.iter().zip(&expected).all(|(x, y)| x == y));
        }
    }
    #[test]
    fn seek_restores_held_notes_and_updates_the_next_apply() {
        let song = r#"length(32);track("Held",note("c3").slow(4).attack(1));"#;
        let build = || {
            let score = compile(song).unwrap();
            Box::new(Renderer::new(
                prepare(score.into(), None, false).unwrap(),
                8000,
                &Mix::new(),
                0.8,
            ))
        };
        let (mut a, mut cb) = Audio::pair(8000);
        let mut first = build();
        first.seek_cycle(24);
        a.request(1);
        a.submit(1, first);
        let mut buf = [0f32; 512];
        cb.fill(&mut buf, 1);
        assert_eq!(a.position(), 24 * 16000 + 512);
        a.seek(25);
        cb.fill(&mut buf, 1);
        assert_eq!(a.position(), 25 * 16000 + 512);
        assert!(buf[..64].iter().any(|x| x.abs() > 0.05));
        a.request(2);
        a.submit(2, build());
        let mut applied = vec![0f32; 16000];
        cb.fill(&mut applied, 1);
        assert_eq!((a.active(), a.position()), (2, 26 * 16000 + 512));
        assert!(applied[15900..].iter().any(|x| x.abs() > 0.05));
        a.seek(0);
        cb.fill(&mut buf, 1);
        assert_eq!(a.position(), 512);
    }
    #[test]
    fn scene_fx_fade_in_respect_automation_and_fade_back_out() {
        use crate::{
            effects::{Effect, Param},
            engine::Point,
        };
        let source = r#"setcpm(60);length(2);track("A",note("a4").s("square").gain(0.1));"#;
        let score = Arc::new(compile(source).unwrap());
        let mut mix = Mix::new();
        let f = mix.entry("A".into()).or_default();
        f.fx.curves
            .insert(Param::Makeup, vec![Point { beat: 0, value: 6. }]);
        let dry = Scene::capture("Dry".into(), &score.tracks, &mix);
        let mut wet = dry.clone();
        let fx = &mut wet.tracks.get_mut("A").unwrap().fx;
        fx.enabled.insert(Effect::Compressor);
        fx.values.insert(Param::Ratio, 1.);
        fx.values.insert(Param::Makeup, 12.);
        let render = || {
            Renderer::new(
                prepare(score.clone(), None, false).unwrap(),
                8000,
                &mix,
                0.8,
            )
        };
        let mut reference = render();
        let live = Box::new(render());
        let controls = live.controls.clone();
        let (mut audio, mut cb) = Audio::pair(8000);
        audio.request(1);
        audio.submit(1, live);
        for (scene, from, to) in [
            (&dry, 1., 1.),
            (&wet, 1., 10f32.powf(0.3)),
            (&dry, 10f32.powf(0.3), 1.),
        ] {
            audio.queue_scene(
                Quantize::Now,
                scene,
                &mix,
                0.8,
                std::iter::once(controls.as_ref()),
            );
            let mut buf = [0f32; 256];
            cb.fill(&mut buf, 2);
            for (i, sample) in buf.chunks_exact(2).enumerate() {
                let gain = from + (to - from) * ((i + 1) as f32 / 40.).min(1.);
                assert!((sample[0] - reference.render()[0] * gain).abs() < 1e-6);
            }
        }
    }

    #[test]
    fn scenes_switch_at_exact_boundaries_and_ramp_without_retriggering() {
        let source = r#"setcpm(34.25);length(3);track("A",note("a4").s("square").gain(0.1));"#;
        let score = Arc::new(compile(source).unwrap());
        let build = || {
            Box::new(Renderer::new(
                prepare(score.clone(), None, false).unwrap(),
                8000,
                &Mix::new(),
                0.8,
            ))
        };
        let mut mix = Mix::new();
        mix.entry("A".into()).or_default().mute = true;
        let scene = Scene::capture("Mute".into(), &score.tracks, &mix);
        for (when, boundary) in [
            (Quantize::Now, 127),
            (Quantize::Beat, 3504),
            (Quantize::Cycle, 14015),
        ] {
            let (mut a, mut cb) = Audio::pair(8000);
            let live = build();
            let controls = live.controls.clone();
            let mut dry = build();
            a.request(1);
            a.submit(1, live);
            let mut buf = vec![0f32; boundary + 128];
            cb.fill(&mut buf[..127], 1);
            a.queue_scene(
                when,
                &scene,
                &Mix::new(),
                0.8,
                std::iter::once(controls.as_ref()),
            );
            for chunk in buf[127..boundary].chunks_mut(113) {
                cb.fill(chunk, 1);
            }
            assert!(a.scene_pending());
            cb.fill(&mut buf[boundary..], 1);
            assert!(!a.scene_pending());
            assert_eq!(a.position(), buf.len() as u64);
            let mut transition = false;
            for (i, sample) in buf.iter().enumerate() {
                let pair = dry.render();
                let reference = (pair[0] + pair[1]) * 0.5;
                let gain = 1. - ((i + 1).saturating_sub(boundary) as f32 / 40.).min(1.);
                assert!(
                    (sample - reference * gain).abs() < 1e-6,
                    "{when:?} frame {i}"
                );
                transition |= gain > 0. && gain < 1. && sample.abs() > 1e-4;
            }
            assert!(transition);
        }
    }

    #[test]
    fn region_wrap_seek_and_apply() {
        let src = r#"setcpm(60);length(12);track("Held",note("c3").slow(3).gain(0.02));"#;
        let make = |src: &str| {
            Box::new(Renderer::new(
                prepare(compile(src).unwrap().into(), None, false).unwrap(),
                8000,
                &Mix::new(),
                0.8,
            ))
        };
        let (mut a, mut cb) = Audio::pair(8000);
        a.set_loop(Some(4..8));
        a.request(1);
        a.submit(1, make(src));
        let mut buf = vec![0f32; 32000];
        for chunk in buf[..31999].chunks_mut(113) {
            cb.fill(chunk, 1);
        }
        assert_eq!(a.position(), 63999);
        assert!(buf[..200].iter().any(|s| s.abs() > 0.0001));
        a.request(2);
        a.submit(2, make(src));
        cb.fill(&mut buf[..1], 1);
        assert_eq!((a.position(), a.active()), (32000, 1));
        cb.fill(&mut buf[..131], 1);
        assert_eq!((a.position(), a.active()), (32131, 2));
        a.seek(6);
        cb.fill(&mut buf[..1], 1);
        assert_eq!(a.position(), 48001);
        a.set_loop(Some(5..6));
        cb.fill(&mut buf[..8001], 1);
        assert_eq!(a.position(), 40001);
        a.set_loop(None);
        cb.fill(&mut buf[..24000], 1);
        assert_eq!(a.position(), 64001);
        a.set_loop(Some(4..8));
        a.request(3);
        a.submit(3, make(&src.replace("12", "2")));
        cb.fill(&mut buf[..23], 1);
        assert_eq!((a.active(), a.position()), (3, 23));
        assert!(!cb.current.as_ref().unwrap().renderer.looping());
        a.stop();
        cb.fill(&mut buf[..1], 1);
        a.request(4);
        a.submit(4, make(src));
        cb.fill(&mut buf[..1], 1);
        assert_eq!(a.position(), 32001);
    }
    #[test]
    fn loop_omits_outside_attacks() {
        let s=compile(r#"setcpm(60);length(3);track("A",arrange([1,note("a4").legato(0.1)],[1,silence()],[1,note("c4")]));"#).unwrap();
        let mut r = Renderer::new(
            prepare(s.into(), None, false).unwrap(),
            8000,
            &Mix::new(),
            0.8,
        );
        r.set_loop(Some(1..2));
        for _ in 0..17000 {
            assert_eq!(r.render(), [0.; 2]);
        }
        assert_eq!(r.position, 9000);
        r.set_loop(None);
        assert!((0..9000).any(|_| r.render() != [0.; 2]));
    }
    #[test]
    fn chunks() {
        let render = |n: usize| {
            let (mut a, mut cb) = Audio::pair(48000);
            a.request(1);
            a.submit(1, make(30));
            let mut buf = vec![0f32; 200000];
            for chunk in buf.chunks_mut(2 * n) {
                cb.fill(chunk, 2)
            }
            buf
        };
        let reference = render(1);
        assert_eq!(reference, render(127));
        assert_eq!(reference, render(512));
        assert!(reference.chunks_exact(2).all(|x| x[1] == 0.));
        let crossings = reference[..96000]
            .chunks_exact(2)
            .map(|x| x[0])
            .collect::<Vec<_>>()
            .windows(2)
            .filter(|x| x[0] <= 0. && x[1] > 0.)
            .count();
        assert!(crossings.abs_diff(440) <= 1, "{crossings}")
    }
    #[test]
    fn preview_ignores_transport_and_outlives_cycle() {
        use crate::samples::{Prepared, Sample};
        let score = Arc::new(compile(r#"length(1);track("Preview",s("bd:0"));"#).unwrap());
        let build = || {
            Box::new(
                PreviewVoice::new(
                    Prepared {
                        score: score.clone(),
                        samples: vec![Sample {
                            rate: 4000,
                            frames: vec![[0.2; 2]; 12000],
                        }],
                        ids: vec![vec![Some(0)]],
                    },
                    8000,
                    0.8,
                )
                .unwrap(),
            )
        };
        let (mut a, mut cb) = Audio::pair(8000);
        for _ in 0..10 {
            a.preview(build());
        }
        let mut buf = vec![0f32; 25000];
        cb.fill(&mut buf[..1], 1);
        a.poll();
        cb.fill(&mut buf, 1);
        assert!(buf[23000] > 0. && buf[24000..].iter().all(|x| *x == 0.));
        assert_eq!((a.position(), a.active(), a.previewing()), (0, 0, false));
        a.request(1);
        a.submit(1, make(30));
        a.preview(build());
        cb.fill(&mut buf[..400], 2);
        assert!(buf[399] > 0.);
        a.stop_preview();
        cb.fill(&mut buf[..400], 2);
        assert_eq!((a.position(), a.active(), buf[399]), (400, 1, 0.));
        a.preview(build());
        a.stop();
        cb.fill(&mut buf, 1);
        assert!(buf.iter().all(|v| *v == 0.));
    }
    #[test]
    fn voices() {
        for voice in [
            "sine", "triangle", "saw", "sawtooth", "supersaw", "square", "noise",
        ] {
            let score=compile(&format!(r#"track("A",s("{voice}").hpf(40).lpf(8000).crush(8).distort(2).pan(1));track("B",note("d4").pan(0));"#)).unwrap();
            let mut mix = Mix::new();
            mix.entry("A".into()).or_default().solo = true;
            let mut r = Renderer::new(
                prepare(score.into(), None, false).unwrap(),
                48000,
                &mix,
                0.8,
            );
            let mut energy = 0.;
            for _ in 0..4800 {
                let [l, right] = r.render();
                assert_eq!(l, 0.);
                energy += right.abs()
            }
            assert!(energy > 1. && energy.is_finite());
            mix.get_mut("A").unwrap().mute = true;
            r.controls.update(&mix, 0.8);
            for _ in 0..240 {
                r.render();
            }
            assert_eq!(r.render(), [0.; 2]);
        }
    }
}

use crate::engine::{Renderer, Stereo};
use cpal::{
    FromSample, SampleFormat, SizedSample,
    traits::{DeviceTrait, HostTrait, StreamTrait},
};
use rtrb::{Consumer, Producer, RingBuffer};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering::*},
};
const CAPACITY: usize = 6;
struct Revision {
    number: u64,
    renderer: Box<Renderer>,
}
#[derive(Default)]
struct Clock {
    active: AtomicU64,
    wanted: AtomicU64,
    position: AtomicU64,
    lost: AtomicBool,
    stop: AtomicBool,
}
struct Callback {
    clock: Arc<Clock>,
    ready: Consumer<Revision>,
    retired: Producer<Revision>,
    current: Option<Revision>,
    pending: Option<Revision>,
    tail: Option<Revision>,
    ordinal: u64,
    fade: u32,
    left: u32,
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
        if self.clock.stop.swap(false, AcqRel) {
            for r in [self.current.take(), self.tail.take(), self.pending.take()]
                .into_iter()
                .flatten()
            {
                self.retire(r)
            }
            self.ordinal = 0;
            self.clock.position.store(0, Relaxed);
            self.clock.active.store(0, Release)
        }
        while let Ok(r) = self.ready.pop() {
            if let Some(old) = self.pending.replace(r) {
                self.retire(old)
            }
        }
        if self
            .pending
            .as_ref()
            .is_some_and(|r| r.number != self.clock.wanted.load(Acquire))
        {
            let stale = self.pending.take().unwrap();
            self.retire(stale)
        }
    }
    fn next(&mut self) -> Stereo {
        if self.pending.is_some() && self.current.as_ref().is_none_or(|r| r.renderer.boundary()) {
            let mut next = self.pending.take().unwrap();
            if next.number == self.clock.wanted.load(Acquire) {
                next.renderer.seek_cycle(self.ordinal);
                self.tail = self.current.replace(next);
                self.left = self.fade;
                self.clock
                    .active
                    .store(self.current.as_ref().unwrap().number, Release)
            } else {
                self.retire(next)
            }
        }
        let Some(active) = &mut self.current else {
            return [0.; 2];
        };
        let mut pair = active.renderer.render();
        if active.renderer.boundary() {
            self.ordinal += 1
        }
        if let Some(old) = &mut self.tail {
            let prev = old.renderer.render();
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
    fn fill<T: SizedSample + FromSample<f32>>(&mut self, buf: &mut [T], channels: usize) {
        self.begin();
        for frame in buf.chunks_exact_mut(channels) {
            let [l, r] = self.next();
            let convert = |x: f32| T::from_sample(x.clamp(-1., 1.));
            if channels == 1 {
                frame[0] = convert((l + r) * 0.5)
            } else {
                frame[0] = convert(l);
                frame[1] = convert(r);
                frame[2..].fill(T::EQUILIBRIUM)
            }
        }
        self.clock.position.store(
            self.current.as_ref().map_or(0, |r| r.renderer.position),
            Release,
        )
    }
}
pub struct Audio {
    _stream: Option<cpal::Stream>,
    pub rate: u32,
    clock: Arc<Clock>,
    ready: Producer<Revision>,
    retired: Consumer<Revision>,
    outstanding: usize,
    latest: Option<Revision>,
}
impl Audio {
    fn pair(rate: u32) -> (Self, Callback) {
        let (tx, rx) = RingBuffer::new(CAPACITY);
        let (back, done) = RingBuffer::new(CAPACITY);
        let clock = Arc::<Clock>::default();
        (
            Self {
                _stream: None,
                rate,
                clock: clock.clone(),
                ready: tx,
                retired: done,
                outstanding: 0,
                latest: None,
            },
            Callback {
                clock,
                ready: rx,
                retired: back,
                current: None,
                pending: None,
                tail: None,
                ordinal: 0,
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
        let error = move |_| clock.lost.store(true, Release);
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
        Ok(audio)
    }
    pub fn request(&mut self, number: u64) {
        self.clock.wanted.store(number, Release);
        self.latest = None
    }
    pub fn submit(&mut self, number: u64, renderer: Box<Renderer>) {
        if number == self.clock.wanted.load(Acquire) {
            self.latest = Some(Revision { number, renderer });
            self.poll()
        }
    }
    pub fn poll(&mut self) {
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
    pub fn stop(&mut self) {
        self.request(0);
        self.clock.stop.store(true, Release)
    }
    pub fn lost(&self) -> bool {
        self.clock.lost.load(Acquire)
    }
    pub fn active(&self) -> u64 {
        self.clock.active.load(Acquire)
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

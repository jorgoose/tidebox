use super::*;
use hound::{SampleFormat, WavSpec, WavWriter};
use std::{
    fs::{self, File},
    io::BufWriter,
    path::PathBuf,
    sync::atomic::AtomicU8,
    thread::{self, JoinHandle},
    time::Duration,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecordingState {
    Idle,
    Armed,
    Recording(u64),
    Finishing,
}
const IDLE: u8 = 0;
const ARMED: u8 = 1;
const RECORDING: u8 = 2;
const END: u8 = 3;
const ACK: u8 = 4;
// WAVEFORMATEXTENSIBLE has a 68-byte header, including the eight RIFF bytes.
const MAX_FRAMES: u64 = (u32::MAX as u64 - 60) / 8;
type Outcome = Result<Option<PathBuf>, String>;
type Finished = (Consumer<Stereo>, Outcome);
#[derive(Default)]
struct Shared {
    state: AtomicU8,
    frames: AtomicU64,
    overflow: AtomicBool,
}
impl Shared {
    fn end(&self) {
        let _ = self.state.try_update(AcqRel, Acquire, |s| {
            matches!(s, ARMED | RECORDING).then_some(END)
        });
    }
}
pub(super) struct Recorder {
    shared: Arc<Shared>,
    idle: Option<Consumer<Stereo>>,
    writer: Option<JoinHandle<Finished>>,
}
pub(super) struct Tap {
    shared: Arc<Shared>,
    tx: Producer<Stereo>,
    block: u8,
    count: u64,
}
pub(super) fn pair(capacity: usize) -> (Recorder, Tap) {
    let (tx, rx) = RingBuffer::new(capacity);
    let shared = Arc::<Shared>::default();
    (
        Recorder {
            shared: shared.clone(),
            idle: Some(rx),
            writer: None,
        },
        Tap {
            shared,
            tx,
            block: IDLE,
            count: 0,
        },
    )
}
impl Tap {
    pub(super) fn begin(&mut self) {
        self.block = self.shared.state.load(Acquire);
        if self.block == END {
            // All pushes from the previous block happen before ACK.
            self.shared.state.store(ACK, Release);
            self.block = IDLE;
        }
        self.count = 0;
    }
    pub(super) fn frame(&mut self, pair: Stereo, active: bool) {
        if !active {
            return;
        }
        if self.block == ARMED {
            if self
                .shared
                .state
                .compare_exchange(ARMED, RECORDING, AcqRel, Acquire)
                .is_err()
            {
                self.block = IDLE;
                return;
            }
            self.block = RECORDING;
        }
        if self.block == RECORDING {
            if self.tx.push(pair).is_err() {
                self.shared.overflow.store(true, Release);
                self.shared.end();
                self.block = IDLE;
            } else {
                self.count += 1;
            }
        }
    }
    pub(super) fn finish(&self) {
        if self.count != 0 {
            self.shared.frames.fetch_add(self.count, Release);
        }
    }
}
fn drain(
    rx: &mut Consumer<Stereo>,
    shared: &Shared,
    limit: u64,
    mut write: impl FnMut(Stereo) -> Result<(), String>,
) -> (u64, Option<String>) {
    let mut written = 0;
    let mut error = None;
    loop {
        // Observe completion before checking the queue, not the other way round:
        // even the final partial block must be drained after producer shutdown.
        let done = shared.state.load(Acquire) == ACK || rx.is_abandoned();
        let batch = rx.slots();
        if batch == 0 {
            if done {
                break;
            }
            thread::park_timeout(Duration::from_millis(3));
            continue;
        }
        for _ in 0..batch {
            let pair = rx.pop().unwrap();
            if error.is_some() {
                continue;
            }
            let result = if written == limit {
                Err("WAV size limit reached".into())
            } else {
                write(pair)
            };
            if let Err(e) = result {
                error = Some(e);
                shared.end();
            } else {
                written += 1;
            }
        }
    }
    if shared.overflow.load(Acquire) && error.is_none() {
        error = Some("recording buffer overflow".into());
    }
    (written, error)
}
#[cfg(unix)]
fn remove_empty(path: &std::path::Path, file: &File) -> std::io::Result<()> {
    use std::os::unix::fs::MetadataExt;
    // Keep the descriptor alive through cleanup so its inode cannot be reused.
    let original = file.metadata()?;
    let current = fs::symlink_metadata(path)?;
    if !current.is_file() || (current.dev(), current.ino()) != (original.dev(), original.ino()) {
        return Err(std::io::Error::other("Take path replaced; left untouched"));
    }
    fs::remove_file(path)
}

fn write_take(
    path: PathBuf,
    rate: u32,
    limit: u64,
    rx: &mut Consumer<Stereo>,
    shared: &Shared,
    ready: std::sync::mpsc::Sender<()>,
) -> Outcome {
    let report = |e: std::io::Error| format!("{}: {e}", path.display());
    #[cfg(unix)]
    let file = File::create_new(&path).map_err(report)?;
    #[cfg(not(unix))]
    let temp = {
        if path.try_exists().map_err(report)? {
            return Err(format!("{} already exists", path.display()));
        }
        tempfile::NamedTempFile::new_in(path.parent().unwrap()).map_err(report)?
    };
    #[cfg(not(unix))]
    let file = temp.as_file();
    let spec = WavSpec {
        channels: 2,
        sample_rate: rate,
        bits_per_sample: 32,
        sample_format: SampleFormat::Float,
    };
    let mut writer = WavWriter::new(BufWriter::with_capacity(65536, &file), spec).map_err(|e| {
        #[cfg(unix)]
        let _ = remove_empty(&path, &file);
        format!("{}: {e}", path.display())
    })?;
    shared.state.store(ARMED, Release);
    let _ = ready.send(());
    let (frames, mut error) = drain(rx, shared, limit, |pair| {
        for v in pair {
            writer.write_sample(v).map_err(|e| e.to_string())?;
        }
        Ok(())
    });
    if let Err(e) = writer.finalize() {
        error = Some(e.to_string());
    }
    if frames == 0 {
        #[cfg(unix)]
        remove_empty(&path, &file).map_err(report)?;
    } else {
        #[cfg(not(unix))]
        temp.persist_noclobber(&path).map_err(|e| report(e.error))?;
    }
    if let Some(e) = error {
        return Err(format!(
            "Incomplete take: {} ({frames} frames): {e}",
            path.display()
        ));
    }
    Ok((frames != 0).then_some(path))
}
impl Recorder {
    fn start(&mut self, path: PathBuf, rate: u32, limit: u64) -> Result<(), String> {
        if self.writer.is_some() {
            return Err("Previous take still active".into());
        }
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("wav"))
        {
            return Err("Choose a new .wav file".into());
        }
        let (ready, started) = std::sync::mpsc::channel();
        let mut rx = self.idle.take().unwrap();
        let shared = self.shared.clone();
        shared.frames.store(0, Relaxed);
        shared.overflow.store(false, Relaxed);
        self.writer = Some(thread::spawn(move || {
            let result = write_take(path, rate, limit, &mut rx, &shared, ready);
            (rx, result)
        }));
        // Only report Armed after exclusive creation and the WAV header succeeded.
        started
            .recv()
            .map_err(|_| self.join().unwrap().unwrap_err())
    }
    fn join(&mut self) -> Option<Outcome> {
        let (rx, result) = self
            .writer
            .take()?
            .join()
            .expect("recording writer panicked");
        self.idle = Some(rx);
        self.shared.state.store(IDLE, Release);
        Some(result)
    }
}
impl Audio {
    pub fn start_recording(&mut self, path: PathBuf) -> Result<(), String> {
        self.recorder.start(path, self.rate, MAX_FRAMES)
    }
    pub fn end_recording(&mut self) {
        self.recorder.shared.end();
    }
    pub fn recording_state(&self) -> RecordingState {
        let shared = &self.recorder.shared;
        match shared.state.load(Acquire) {
            IDLE => RecordingState::Idle,
            ARMED => RecordingState::Armed,
            RECORDING => RecordingState::Recording(shared.frames.load(Acquire)),
            _ => RecordingState::Finishing,
        }
    }
    pub fn poll_recording(&mut self) -> Option<Outcome> {
        if !self.recorder.writer.as_ref()?.is_finished() {
            return None;
        }
        self.recorder.join()
    }
    /// Used when the device will no longer call back. Dropping the stream drops
    /// the producer, so the writer cannot wait forever for acknowledgement.
    pub fn shutdown(&mut self) -> Option<Outcome> {
        self.end_recording();
        drop(self._stream.take());
        self.recorder.join()
    }
}
impl Drop for Audio {
    fn drop(&mut self) {
        if self._stream.is_some() {
            let _ = self.shutdown();
        }
        if self.profiling {
            self.clock.profile.report(self.rate);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        compile,
        engine::Mix,
        samples::{Prepared, Sample, prepare},
    };
    fn submit(a: &mut Audio, n: u64) -> Arc<crate::engine::Controls> {
        let src = format!(
            r#"setcpm(60);length(3);track("A",note("a4 ~").gain(0.{}));track("B",note("c4 ~").pan(1));"#,
            n
        );
        let r = Box::new(Renderer::new(
            prepare(compile(&src).unwrap().into(), None, false).unwrap(),
            a.rate,
            &Mix::new(),
            0.8,
        ));
        let c = r.controls.clone();
        a.request(n);
        a.submit(n, r);
        c
    }
    fn frames(path: &std::path::Path) -> Vec<f32> {
        let mut reader = hound::WavReader::open(path).unwrap();
        let spec = reader.spec();
        assert_eq!(
            (
                spec.sample_rate,
                spec.channels,
                spec.bits_per_sample,
                spec.sample_format
            ),
            (8000, 2, 32, SampleFormat::Float)
        );
        reader.samples::<f32>().map(Result::unwrap).collect()
    }
    #[test]
    fn captures_performance_not_monitor() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("take.wav");
        let (mut a, mut cb) = Audio::pair(8000);
        let (mut reference, mut control) = Audio::pair(8000);
        a.start_recording(path.clone()).unwrap();
        let score = Arc::new(compile(r#"length(1);track("Preview",s("bd:0"));"#).unwrap());
        let p = Prepared {
            score,
            samples: vec![Sample {
                rate: 8000,
                frames: vec![[0.25; 2]; 24000],
            }],
            ids: vec![vec![Some(0)]],
        };
        a.preview(Box::new(PreviewVoice::new(p, 8000, 0.8).unwrap()));
        let mut out = [0f32; 258];
        cb.fill(&mut out, 2);
        assert!(out[200] > 0.);
        assert_eq!(a.recording_state(), RecordingState::Armed);
        let controls = [submit(&mut a, 1), submit(&mut reference, 1)];
        let mut expected = vec![];
        for i in 0..100 {
            if i == 3 {
                for audio in [&a, &reference] {
                    audio.set_loop(Some(1..2));
                }
            }
            if i == 5 || i == 10 {
                let mut mix = Mix::new();
                mix.entry("A".into()).or_default().mute = i == 5;
                mix.entry("B".into()).or_default().solo = i == 10;
                for c in &controls {
                    c.update(&mix, 0.5);
                }
            }
            if i == 11 {
                a.seek(1);
                reference.seek(1);
            }
            if i == 14 {
                submit(&mut a, 2);
                submit(&mut reference, 2);
            }
            if i == 85 {
                a.set_loop(None);
                reference.set_loop(None);
            }
            cb.fill(&mut out, 2);
            control.fill(&mut out, 2);
            expected.extend_from_slice(&out);
        }
        assert_eq!(a.recording_state(), RecordingState::Recording(12900));
        a.end_recording();
        assert_eq!(a.recording_state(), RecordingState::Finishing);
        assert!(a.start_recording(dir.path().join("other.wav")).is_err());
        cb.fill(&mut out, 2);
        assert_eq!(a.active(), 2);
        assert_eq!(a.recorder.join().unwrap().unwrap(), Some(path.clone()));
        assert_eq!(frames(&path), expected);
        let second = dir.path().join("second.wav");
        a.start_recording(second.clone()).unwrap();
        cb.fill(&mut out, 2);
        a.stop();
        cb.fill(&mut out, 2);
        a.recorder.join().unwrap().unwrap();
        assert_eq!(frames(&second).len(), 258);
        assert_eq!(a.active(), 0);
    }
    #[test]
    fn empty_existing_lost_and_size_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("take.wav");
        let (mut a, mut cb) = Audio::pair(8000);
        fs::write(&path, b"keep").unwrap();
        assert!(a.start_recording(path.clone()).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"keep");
        assert!(a.start_recording(dir.path().join("take.mp3")).is_err());
        let path = dir.path().join("new.wav");
        a.start_recording(path.clone()).unwrap();
        a.stop();
        let mut out = [0f32; 75];
        cb.fill(&mut out, 1);
        assert_eq!(a.recorder.join().unwrap().unwrap(), None);
        assert!(!path.exists());
        a.recorder.start(path.clone(), 8000, 13).unwrap();
        submit(&mut a, 1);
        cb.fill(&mut out, 1);
        a.end_recording();
        cb.fill(&mut out, 1);
        assert!(
            a.recorder
                .join()
                .unwrap()
                .unwrap_err()
                .contains("13 frames")
        );
        assert_eq!(frames(&path).len(), 26);
        let path = dir.path().join("lost.wav");
        a.start_recording(path.clone()).unwrap();
        cb.fill(&mut out, 1);
        drop(cb);
        assert_eq!(a.shutdown().unwrap().unwrap(), Some(path.clone()));
        assert_eq!(frames(&path).len(), 150);
    }
    #[cfg(unix)]
    #[test]
    fn disarming_leaves_replacement_alone() {
        for symlink in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("armed.wav");
            let original = dir.path().join("moved.wav");
            let (mut a, mut cb) = Audio::pair(8000);
            a.start_recording(path.clone()).unwrap();
            fs::rename(&path, &original).unwrap();
            if symlink {
                std::os::unix::fs::symlink(&original, &path).unwrap();
            } else {
                fs::write(&path, b"replacement").unwrap();
            }
            a.stop();
            cb.fill(&mut [0f32; 64], 2);
            assert!(a.recorder.join().unwrap().unwrap_err().contains("replaced"));
            if symlink {
                assert!(path.is_symlink());
            } else {
                assert_eq!(fs::read(path).unwrap(), b"replacement");
            }
        }
    }
    #[test]
    fn stalled_ring_and_failed_sink_keep_prefix() {
        for fail in [false, true] {
            let (mut recorder, mut tap) = pair(3);
            let shared = &recorder.shared;
            shared.state.store(ARMED, Release);
            tap.begin();
            for i in 0..8 {
                tap.frame([i as f32; 2], true);
            }
            tap.finish();
            tap.begin();
            let mut samples = vec![];
            let (n, e) = drain(recorder.idle.as_mut().unwrap(), shared, MAX_FRAMES, |s| {
                if fail && samples.len() == 1 {
                    return Err("disk full".into());
                }
                samples.push(s);
                Ok(())
            });
            if fail {
                assert_eq!((n, e.unwrap()), (1, "disk full".into()));
            } else {
                assert_eq!(n, 3);
                assert!(e.unwrap().contains("overflow"));
                assert_eq!(samples, [[0.; 2], [1.; 2], [2.; 2]]);
            }
        }
    }
}

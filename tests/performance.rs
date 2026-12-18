//! Opt in with `cargo test --locked --release --test performance -- --ignored --nocapture`.
use std::{
    fs,
    hint::black_box,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};
use tidebox::{
    Score,
    audio::{Audio, Callback},
    compile, effects,
    engine::{Mix, PreviewVoice, Renderer},
    export::Snapshot,
    samples,
};

const RATE: u32 = 48_000;
const PRISM: &str = include_str!("../examples/prism.rhai");
const DENSE: &str = r#"length(64);track("Dense",note("a4*128"));"#;
const STRETCH: &str = r#"length(512);track("Stretch",note("c4*512").slow(512));"#;
const KIT: &str = r#"length(16);track("Kit",s("kit:0 kit:1 kit:2 kit:3 kit:4 kit:5 kit:6 kit:7").speed(-1).lpf(900));"#;
const LEAD: &str = r#"length(2);track("Lead",note("[c3,e3,g3,b3]*8").s("saw").legato(4).hpf(80).lpf(2000).crush(9).distort(2).pan(0.3));"#;
const SYNTHS: &str = r#"setcpm(100);length(2);track("All",s("sine triangle saw square supersaw noise").hpf(80).lpf(2000).crush(9).distort(2).pan(0.3));"#;
const SONG: &str =
    r#"setcpm(100);length(2);track("A",note("c4*4"));track("B",s("noise*2").hpf(700));"#;

// Time only the operation, not construction of its inputs or destruction of its output.
fn elapsed<T>(f: impl FnOnce() -> T) -> Duration {
    let start = Instant::now();
    let _result = black_box(f());
    start.elapsed()
}
fn measure(name: &str, mut run: impl FnMut() -> Duration) {
    run();
    let mut count = 0;
    let mut batches = [0.; 5];
    for batch in &mut batches {
        let mut time = Duration::ZERO;
        let mut n = 0;
        while time < Duration::from_millis(5) {
            time += run();
            n += 1;
        }
        *batch = time.as_secs_f64() * 1e6 / n as f64;
        count += n;
    }
    batches.sort_by(f64::total_cmp);
    println!(
        "{name} us median={:.3} min={:.3} max={:.3} n={count} batches=5",
        batches[2], batches[0], batches[4]
    );
}

struct Fingerprint(u64);
impl Fingerprint {
    fn new() -> Self {
        Self(0xcbf29ce484222325)
    }
    fn bytes(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x100000001b3);
        }
    }
    fn audio(&mut self, samples: &[f32]) {
        for x in samples {
            self.bytes(&x.to_bits().to_le_bytes());
        }
    }
    fn report(self, case: &str, channel: &str) {
        println!("fingerprint {case}/{channel} {:016x}", self.0);
    }
}

fn score(source: &str) -> Arc<Score> {
    Arc::new(compile(source).unwrap())
}
fn renderer(score: &Arc<Score>, root: &Path, mix: &Mix) -> Renderer {
    Renderer::new(
        samples::prepare(score.clone(), Some(root), false).unwrap(),
        RATE,
        mix,
        0.8,
    )
}
fn playback(r: Renderer) -> (Audio, Callback) {
    let (mut audio, callback) = Audio::pair(RATE);
    audio.request(1);
    audio.submit(1, Box::new(r));
    (audio, callback)
}
fn fingerprints(name: &str, make: impl Fn() -> Renderer, frames: usize) {
    let mut r = make();
    let (_audio, mut callback) = playback(make());
    let mut master = Fingerprint::new();
    let mut lanes: Vec<_> = r.parts.iter().map(|_| Fingerprint::new()).collect();
    let mut device = Fingerprint::new();
    let mut buf = [0f32; 256];
    let frames = frames.min(r.frames() as usize);
    for _ in 0..frames {
        master.audio(&r.render());
        for (lane, part) in lanes.iter_mut().zip(&r.parts) {
            lane.audio(part);
        }
    }
    for block in (0..frames).step_by(128) {
        let len = 2 * (frames - block).min(128);
        callback.fill(&mut buf[..len], 2);
        device.audio(&buf[..len]);
    }
    master.report(name, "master");
    for (lane, track) in lanes.into_iter().zip(&r.controls.score.tracks) {
        lane.report(name, &track.name);
    }
    device.report(name, "callback");
}
fn steady(name: &str, make: impl Fn() -> Renderer) {
    let mut buf = [0f32; 256];
    let mut times = Vec::with_capacity(5 * 256);
    measure(&format!("{name}-256-blocks"), || {
        let (_audio, mut cb) = playback(make());
        cb.fill(&mut buf, 2);
        let mut total = Duration::ZERO;
        for _ in 0..256 {
            let t = elapsed(|| cb.fill(black_box(&mut buf), 2));
            times.push(t);
            total += t;
        }
        total
    });
    let times = &mut times[256..];
    times.sort_unstable();
    let us = |t: Duration| t.as_secs_f64() * 1e6;
    println!(
        "blocks {name} n={} us p50={:.3} p99={:.3} max={:.3} over_budget={}",
        times.len(),
        us(times[times.len() / 2]),
        us(times[times.len() * 99 / 100]),
        us(*times.last().unwrap()),
        times
            .iter()
            .filter(|t| t.as_secs_f64() > 128. / 48000.)
            .count()
    );
    fingerprints(name, make, 32768);
}
fn make_kit(root: &Path) {
    let kit = root.join("kit");
    fs::create_dir(&kit).unwrap();
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    for i in 0..8 {
        let mut w = hound::WavWriter::create(kit.join(format!("{i}.wav")), spec).unwrap();
        for frame in 0..12000 {
            let x = (frame % 16384) as i16 * if i % 2 == 0 { 1 } else { -1 };
            w.write_sample(x).unwrap();
            w.write_sample(-x).unwrap();
        }
        w.finalize().unwrap();
    }
}
fn export(name: &str, source: &str, mix: &Mix, start: usize, stems: bool) {
    let song = score(source);
    let temp = tempfile::tempdir().unwrap();
    let mut i = 0;
    measure(name, || {
        i += 1;
        let snap = Snapshot {
            score: song.clone(),
            root: None,
            mix: mix.clone(),
            master: 0.8,
            name: name.into(),
        };
        let dir = temp.path().join(i.to_string());
        elapsed(|| {
            snap.bounce_cycles_to(dir, start..song.cycles as usize, stems, |_| {})
                .unwrap()
        })
    });
    let mut paths: Vec<_> = fs::read_dir(temp.path().join(i.to_string()))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    paths.sort();
    for path in paths {
        let mut hash = Fingerprint::new();
        hash.bytes(&fs::read(&path).unwrap());
        hash.report(name, path.file_name().unwrap().to_str().unwrap());
    }
}

#[test]
#[ignore]
fn perf_pipeline() {
    let case = std::env::var("TIDEBOX_BENCH_CASE").unwrap_or_default();
    assert!(matches!(
        case.as_str(),
        "" | "control" | "burst" | "crop" | "voice" | "slow" | "samples"
    ));
    let run = |name| case.is_empty() || case == name;
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let dry = Mix::new();
    let rack = |name: &str| {
        let mut mix = Mix::new();
        mix.entry(name.into())
            .or_default()
            .fx
            .enabled
            .extend(effects::ORDER);
        mix
    };
    for (name, src, group) in [
        ("compile-prism", PRISM, "control"),
        ("compile-dense", DENSE, "control"),
        ("compile-stretch", STRETCH, "slow"),
    ] {
        if run(group) {
            let s = score(src);
            println!(
                "{name} events={} markers={:?}",
                s.tracks.iter().map(|t| t.events.len()).sum::<usize>(),
                s.tracks.iter().map(|t| &t.sections).collect::<Vec<_>>()
            );
            measure(name, || elapsed(|| compile(black_box(src)).unwrap()));
        }
    }
    if run("control") || run("samples") {
        make_kit(root);
        let kit = score(KIT);
        measure("catalog-kit", || {
            elapsed(|| samples::catalog(Some(root)).unwrap())
        });
        let prepare = || samples::prepare(kit.clone(), Some(root), false).unwrap();
        measure("prepare-kit", || elapsed(prepare));
        let repeated = score(r#"length(64);track("Repeated",s("kit:0*128"));"#);
        measure("prepare-8192-hits", || {
            elapsed(|| samples::prepare(repeated.clone(), Some(root), false).unwrap())
        });
        let mut hash = Fingerprint::new();
        for sample in prepare().samples {
            for frame in sample.frames {
                hash.audio(&frame);
            }
        }
        hash.report("kit", "decoded");
        // A two-second stereo take in Tidebox's own export format.
        let takes = root.join("takes");
        fs::create_dir(&takes).unwrap();
        let mut writer = hound::WavWriter::create(
            takes.join("mix.wav"),
            hound::WavSpec {
                channels: 2,
                sample_rate: RATE,
                bits_per_sample: 32,
                sample_format: hound::SampleFormat::Float,
            },
        )
        .unwrap();
        for i in 0..96000 {
            let x = (i % 4096) as f32 / 2048.;
            writer.write_sample(x).unwrap();
            writer.write_sample(-x).unwrap();
        }
        writer.finalize().unwrap();
        let take = score(r#"length(1);track("Mix",s("takes"));"#);
        let load_take = || samples::prepare(take.clone(), Some(root), false).unwrap();
        measure("prepare-take", || elapsed(load_take));
        let mut hash = Fingerprint::new();
        for frame in &load_take().samples[0].frames {
            hash.audio(frame);
        }
        hash.report("take", "decoded");
        if case == "samples" {
            return;
        }
        let dense = score(DENSE);
        measure("build-dense", || {
            let prepared = samples::prepare(dense.clone(), None, false).unwrap();
            elapsed(|| Renderer::new(prepared, RATE, &dry, 0.8))
        });
        let prism = score(PRISM);
        let fx = rack("Glass");
        steady("prism", || renderer(&prism, root, &dry));
        steady("prism-fx", || renderer(&prism, root, &fx));
        steady("kit", || renderer(&kit, root, &dry));
        let (mut audio, mut cb) = Audio::pair(RATE);
        audio.preview(Box::new(PreviewVoice::new(prepare(), RATE, 0.8).unwrap()));
        let mut buf = [0f32; 256];
        cb.fill(&mut buf, 2);
        let mut hash = Fingerprint::new();
        hash.audio(&buf);
        hash.report("kit", "preview");
        export("full", SONG, &dry, 0, false);
        export("stems", SONG, &dry, 0, true);
        export("stateful", SONG, &rack("A"), 1, false);
    }
    if run("voice") {
        let lead = score(LEAD);
        steady("lead", || renderer(&lead, root, &dry));
        fingerprints(
            "halo",
            || renderer(&score(include_str!("../examples/halo.rhai")), root, &dry),
            32768,
        );
        let make = || renderer(&score(SYNTHS), root, &dry);
        fingerprints("synths", make, 32768);
        let (mut audio, mut cb) = playback(make());
        let mut buf = [0f32; 256];
        let mut hash = Fingerprint::new();
        cb.fill(&mut buf, 2);
        hash.audio(&buf);
        audio.request(2);
        audio.submit(
            2,
            Box::new(renderer(
                &score(&SYNTHS.replace("pan(0.3)", "pan(0.7)")),
                root,
                &dry,
            )),
        );
        for _ in 1..29312 / 128 {
            cb.fill(&mut buf, 2);
            hash.audio(&buf);
        }
        assert_eq!(audio.active(), 2);
        hash.report("synths", "crossfade");
    }
    if run("burst") {
        let mut src = String::from(r#"setcpm(100);length(2);let p0=s("noise").legato(2);"#);
        for i in 1..=5 {
            src += &format!(
                "let p{i}=stack([{}]);",
                vec![format!("p{}", i - 1); 8].join(",")
            );
        }
        src += r#"track("Burst",p5);"#;
        let burst = score(&src);
        assert_eq!(burst.tracks[0].events.len(), 65536);
        measure("build-burst", || {
            let prepared = samples::prepare(burst.clone(), None, false).unwrap();
            elapsed(|| Renderer::new(prepared, RATE, &dry, 0.8))
        });
        let make = || renderer(&burst, root, &dry);
        let (audio, mut cb) = playback(make());
        let mut buf = [0f32; 256];
        cb.fill(&mut buf, 2);
        for (name, len) in [("burst-block", 256), ("onset-micro", 2)] {
            measure(name, || {
                audio.seek(0);
                elapsed(|| cb.fill(black_box(&mut buf[..len]), 2))
            });
        }
        fingerprints("burst", make, 128);
    }
    if run("crop") {
        let n = if case == "crop" { 16 } else { 256 };
        export(
            &format!("crop-{n}"),
            &format!(
                r#"setcpm(100);length({n});track("Tick",note("a4*4").legato(0.2).release(0));"#
            ),
            &dry,
            n - 1,
            false,
        );
    }
}

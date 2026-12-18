use std::{path::Path, sync::Arc};
use tidebox::{
    compile,
    engine::{Mix, Point, Renderer},
    export::Snapshot,
    pattern::Time,
    samples,
};
const SONG: &str = r#"setcpm(30);
let motif = note("<[c4 eb4 g4] [ab3 c4 f4]>").s("triangle");
track("Keys", arrange([2, motif], [2, motif.ply(2)]).gain("0.3 0.2"));
track("Bass", note("<c2 ab1>").s("sine").struct("x ~ x ~").gain(0.35));"#;
fn wav(dir: &Path, name: &str, frames: u64) -> Vec<f32> {
    let mut r = hound::WavReader::open(dir.join(name)).unwrap();
    assert_eq!(u64::from(r.duration()), frames);
    let s = r.spec();
    assert_eq!(
        (
            s.channels,
            s.sample_rate,
            s.bits_per_sample,
            s.sample_format
        ),
        (2, 48000, 32, hound::SampleFormat::Float)
    );
    r.samples::<f32>().collect::<Result<_, _>>().unwrap()
}
#[test]
fn numbered_takes_never_replace_an_existing_destination() {
    let tmp = tempfile::tempdir().unwrap();
    let score = Arc::new(compile(r#"length(1);track("Lead",note("c4"));"#).unwrap());
    let take = || Snapshot {
        score: score.clone(),
        mix: Mix::new(),
        master: 0.8,
        root: None,
        name: "My Take".into(),
    };
    let first = take().next_destination(tmp.path());
    assert_eq!(first, tmp.path().join("My_Take-render"));
    std::fs::create_dir(&first).unwrap();
    let second = take().next_destination(tmp.path());
    assert_eq!(second, tmp.path().join("My_Take-render-2"));
    std::fs::create_dir(&second).unwrap();
    std::fs::write(second.join("mix.wav"), b"original").unwrap();
    assert!(take().bounce_to(second.clone(), true, |_| {}).is_err());
    assert_eq!(std::fs::read(second.join("mix.wav")).unwrap(), b"original");
    let third = take().next_destination(tmp.path());
    let dir = take().bounce_to(third, true, |_| {}).unwrap();
    assert_eq!(dir, tmp.path().join("My_Take-render-3"));
    assert!(dir.join("01-Lead.wav").is_file());
}
#[test]
fn aligned_stems_without_device() {
    let tmp = tempfile::tempdir().unwrap();
    let score = Arc::new(compile(SONG).unwrap());
    let mut previous = vec![];
    for (name, mute, solo) in [
        ("Full", false, false),
        ("Again", false, false),
        ("Mute", true, false),
        ("Solo", false, true),
    ] {
        let mut mix = Mix::new();
        mix.entry("Keys".into()).or_default().mute = mute;
        mix.entry("Keys".into()).or_default().solo = solo;
        let snapshot = || Snapshot {
            score: score.clone(),
            mix: mix.clone(),
            master: 0.8,
            root: None,
            name: name.into(),
        };
        let mut progress = 0;
        let dir = snapshot()
            .bounce(tmp.path(), true, |p| progress = p)
            .unwrap();
        assert_eq!(progress, 100);
        let master = wav(&dir, "mix.wav", 384000);
        let a = wav(&dir, "01-Keys.wav", 384000);
        let b = wav(&dir, "02-Bass.wav", 384000);
        assert!(master.iter().any(|x| x.abs() > 0.01));
        assert_eq!(a.iter().all(|x| *x == 0.), mute);
        assert_eq!(b.iter().all(|x| *x == 0.), solo);
        let mut live = Renderer::new(
            samples::prepare(score.clone(), None, false).unwrap(),
            48000,
            &mix,
            0.8,
        );
        for ((m, a), b) in master.iter().zip(a).zip(b) {
            assert!((m - a - b).abs() < 1e-5)
        }
        for pair in master.chunks_exact(2) {
            assert_eq!(pair, live.render())
        }
        assert_eq!(live.position, 0);
        assert!(snapshot().bounce(tmp.path(), false, |_| {}).is_err());
        assert_eq!(wav(&dir, "mix.wav", 384000), master);
        if name == "Again" {
            assert_eq!(master, previous)
        }
        previous = master;
    }
}

fn take(score: &Arc<tidebox::Score>) -> Snapshot {
    Snapshot {
        score: score.clone(),
        mix: Mix::new(),
        master: 0.8,
        root: None,
        name: "Excerpt".into(),
    }
}

#[test]
fn selected_mix_and_stems_are_bit_exact_crops() {
    let tmp = tempfile::tempdir().unwrap();
    let score = Arc::new(
        compile(
            r#"setcpm(34.25); length(4);
            track("Held", note("c3").slow(4).s("supersaw").lpf(820).gain(0.1));
            track("Air", s("noise").slow(4).hpf(1200).gain(0.04));
            track("Hits", note("a4*3").release(0.2).gain(0.1));"#,
        )
        .unwrap(),
    );
    let frame = |i| score.frame(Time::from_integer(i), 48000);
    assert_eq!(frame(1)..frame(2), 84088..168175);
    let full = take(&score).bounce(tmp.path(), true, |_| {}).unwrap();
    for cycles in [1..2, 2..4, 0..1] {
        let start = frame(cycles.start as i64);
        let end = frame(cycles.end as i64);
        let stems = start != 0;
        let mut progress = vec![];
        let dir = take(&score)
            .bounce_cycles_to(
                tmp.path().join(format!("from-{start}")),
                cycles,
                stems,
                |p| progress.push(p),
            )
            .unwrap();
        assert!(progress.windows(2).all(|p| p[0] < p[1]));
        assert_eq!(progress.last(), Some(&100));
        if stems {
            assert!(progress.iter().any(|&p| u64::from(p) * end < start * 100));
        } else {
            assert_eq!(dir.read_dir().unwrap().count(), 1);
        }
        let files = ["mix.wav", "01-Held.wav", "02-Air.wav", "03-Hits.wav"];
        for &name in &files[..if stems { files.len() } else { 1 }] {
            let original = wav(&full, name, frame(4));
            let expected = &original[2 * start as usize..2 * end as usize];
            let actual = wav(&dir, name, end - start);
            if name == "01-Held.wav" {
                assert!(actual[..2].iter().any(|&x| x != 0.));
            }
            for (i, (&a, &b)) in actual.iter().zip(expected).enumerate() {
                assert_eq!(a.to_bits(), b.to_bits(), "{name} sample {i}");
            }
        }
    }
}

fn make_kit(root: &Path) {
    let kit = root.join("kit");
    std::fs::create_dir_all(&kit).unwrap();
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(kit.join("0.wav"), spec).unwrap();
    for i in 0..12000 {
        let x = (i % 16384) as i16;
        w.write_sample(x).unwrap();
        w.write_sample(-x).unwrap();
    }
    w.finalize().unwrap();
}

#[test]
fn late_dry_selections_match_full_mix_and_stems() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("samples");
    make_kit(&root);
    let fixtures: [(&str, &str, Option<std::path::PathBuf>, &[&str]); 4] = [
        (
            "silence",
            r#"setcpm(34.25);length(4);
            track("Attack", arrange([3, silence()], [1, note("c4").s("sine").gain(0.1)]));"#,
            None,
            &["mix.wav", "01-Attack.wav"],
        ),
        (
            "midcycle",
            r#"setcpm(34.25);length(4);
            track("Noise", s("noise*3").hpf(1200).release(0.2).gain(0.1));
            track("Saw", note("c3*3").s("supersaw").lpf(820).release(0.3).gain(0.1));"#,
            None,
            &["mix.wav", "01-Noise.wav", "02-Saw.wav"],
        ),
        (
            "kit",
            r#"setcpm(34.25);length(4);
            track("Kit", s("~ ~ ~ kit").speed(-0.1).gain(0.1));"#,
            Some(root),
            &["mix.wav", "01-Kit.wav"],
        ),
        (
            "saturated",
            r#"setcpm(34.25);length(4);
            let p = s("~ ~ ~ noise").legato(1.1).release(0).gain(0.01);
            let eight = stack([p,p,p,p,p,p,p,p]);
            let group = stack([eight,eight,eight,eight,eight,eight,eight,eight]);
            track("Hot", arrange([2, silence()], [1, stack([group,group])], [1, silence()]));
            track("Gap", arrange([2, silence()], [1, s("~ ~ ~ noise").legato(0.9995).release(0)], [1, silence()]));
            track("Next", arrange([3, silence()], [1, note("c4").s("saw").distort(4).gain(0.1)]));"#,
            None,
            &["mix.wav", "01-Hot.wav", "02-Gap.wav", "03-Next.wav"],
        ),
    ];
    for (case, source, root, names) in fixtures {
        let score = Arc::new(compile(source).unwrap());
        let snapshot = || {
            let mut s = take(&score);
            s.root = root.clone();
            s.name = case.into();
            s
        };
        let base = tmp.path().join(case);
        std::fs::create_dir(&base).unwrap();
        let full = snapshot().bounce(&base, true, |_| {}).unwrap();
        let frame = |i| score.frame(Time::from_integer(i), 48000);
        let (start, end) = (frame(3), frame(4));
        let mut heard = false;
        for (label, stems) in [("mix", false), ("stems", true)] {
            let mut progress = vec![];
            let dir = snapshot()
                .bounce_cycles_to(base.join(format!("crop-{label}")), 3..4, stems, |p| {
                    progress.push(p)
                })
                .unwrap();
            assert!(
                progress.windows(2).all(|p| p[0] < p[1]),
                "{case}/{label} progress {progress:?}"
            );
            assert_eq!(progress.last(), Some(&100), "{case}/{label}");
            let files = &names[..if stems { names.len() } else { 1 }];
            assert_eq!(dir.read_dir().unwrap().count(), files.len());
            for &file in files {
                let all = wav(&full, file, frame(4));
                let expected = &all[2 * start as usize..2 * end as usize];
                let actual = wav(&dir, file, end - start);
                assert_eq!(actual.len(), expected.len(), "{case}/{label} {file}");
                for (i, (&a, &b)) in actual.iter().zip(expected).enumerate() {
                    assert_eq!(a.to_bits(), b.to_bits(), "{case}/{label} {file} sample {i}");
                }
                if file == "mix.wav" && actual.iter().any(|&x| x != 0.) {
                    heard = true;
                }
            }
        }
        assert!(heard, "{case}: selected mix is silent");
    }
}

#[test]
fn automated_stems_follow_track_names_and_absolute_crop_time() {
    let tmp = tempfile::tempdir().unwrap();
    let score = Arc::new(
        compile(
            r#"setcpm(34.25);length(3);
        track("B",note("c4").gain(0.1));track("A",note("a3").gain(0.1));"#,
        )
        .unwrap(),
    );
    let snapshot = || {
        let mut s = take(&score);
        let a = s.mix.entry("A".into()).or_default();
        a.pan_curve = vec![Point { beat: 4, value: 0. }, Point { beat: 8, value: 1. }];
        a.gain_curve = vec![
            Point { beat: 4, value: 1. },
            Point { beat: 6, value: 0. },
            Point { beat: 8, value: 1. },
        ];
        s
    };
    let full = snapshot().bounce(tmp.path(), true, |_| {}).unwrap();
    let crop = snapshot()
        .bounce_cycles_to(tmp.path().join("crop"), 1..2, true, |_| {})
        .unwrap();
    let frame = |beat| score.frame(Time::new(beat, 4), 48000);
    let (start, end) = (frame(4), frame(8));
    let mut live = Renderer::new(
        samples::prepare(score.clone(), None, false).unwrap(),
        48000,
        &snapshot().mix,
        0.8,
    );
    let mix = wav(&full, "mix.wav", frame(12));
    for pair in mix.chunks_exact(2) {
        assert_eq!(pair, live.render());
    }
    for file in ["mix.wav", "01-B.wav", "02-A.wav"] {
        let all = wav(&full, file, frame(12));
        let selected = wav(&crop, file, end - start);
        assert_eq!(selected, all[2 * start as usize..2 * end as usize]);
        if file == "02-A.wav" {
            let mid = 2 * (frame(6) - start) as usize;
            assert_eq!(selected[mid..mid + 2], [0., 0.]);
            assert!(
                selected[..1000]
                    .chunks_exact(2)
                    .any(|s| s[0].abs() > 0.01 && s[1].abs() < 0.001)
            );
            assert!(
                selected[selected.len() - 1000..]
                    .chunks_exact(2)
                    .any(|s| s[1].abs() > 0.01 && s[0].abs() < 0.001)
            );
        }
    }
}

#[test]
fn rack_and_echo_history_match_live_mix_stems_and_selected_cycles() {
    use tidebox::effects::{ORDER, Param::*};
    let tmp = tempfile::tempdir().unwrap();
    let score = Arc::new(
        compile(
            r#"setcpm(60);length(2);
        track("A",note("<c4 ~>").gain(0.1));
        track("B",note("a2").gain(0.1));"#,
        )
        .unwrap(),
    );
    let snapshot = || {
        let mut s = take(&score);
        let rack = &mut s.mix.entry("A".into()).or_default().fx;
        rack.enabled.extend(ORDER);
        rack.values.extend([
            (Mid, 6.),
            (Division, 5.),
            (DelayMix, 0.75),
            (ReverbMix, 0.4),
        ]);
        rack.curves.insert(
            Feedback,
            vec![
                Point {
                    beat: 0,
                    value: 0.2,
                },
                Point {
                    beat: 4,
                    value: 0.8,
                },
            ],
        );
        s
    };
    let full = snapshot().bounce(tmp.path(), true, |_| {}).unwrap();
    let crop = snapshot()
        .bounce_cycles_to(tmp.path().join("crop"), 1..2, true, |_| {})
        .unwrap();
    let mut live = Renderer::new(
        samples::prepare(score.clone(), None, false).unwrap(),
        48000,
        &snapshot().mix,
        0.8,
    );
    let mix = wav(&full, "mix.wav", 96000);
    let lead = wav(&full, "01-A.wav", 96000);
    let bass = wav(&full, "02-B.wav", 96000);
    for frame in 0..96000 {
        let pair = 2 * frame..2 * frame + 2;
        assert_eq!(live.render(), mix[pair.clone()]);
        assert_eq!(live.parts[0], lead[pair.clone()]);
        assert_eq!(live.parts[1], bass[pair]);
    }
    assert!(lead[144000..].iter().any(|s| s.abs() > 0.001));
    for (name, all) in [("mix.wav", mix), ("01-A.wav", lead), ("02-B.wav", bass)] {
        assert_eq!(wav(&crop, name, 48000), all[96000..]);
    }
}

#[test]
fn invalid_ranges_and_conflicts_leave_destinations_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let score = Arc::new(compile(SONG).unwrap());
    let dir = tmp.path().join("out");
    for cycles in [
        1..1,
        std::ops::Range { start: 3, end: 1 },
        2..6,
        0..usize::MAX,
    ] {
        assert_eq!(
            take(&score)
                .bounce_cycles_to(dir.clone(), cycles, true, |_| {})
                .unwrap_err(),
            "Selected cycles are outside this draft"
        );
        assert!(!dir.exists());
    }
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("mix.wav"), b"sentinel").unwrap();
    assert!(
        take(&score)
            .bounce_cycles_to(dir.clone(), 1..2, true, |_| {})
            .is_err()
    );
    assert_eq!(std::fs::read(dir.join("mix.wav")).unwrap(), b"sentinel");
}

#[test]
fn wav_limit_applies_only_to_saved_frames() {
    let tmp = tempfile::tempdir().unwrap();
    let score = Arc::new(compile(r#"setcpm(5);length(1024);track("T",silence());"#).unwrap());
    let dir = tmp.path().join("out");
    assert_eq!(
        take(&score)
            .bounce_to(dir.clone(), false, |_| {})
            .unwrap_err(),
        "Export exceeds WAV's 4 GiB limit; select fewer cycles or increase tempo"
    );
    assert!(!dir.exists());
    let last = take(&score).cycle_frames(1023..1024).unwrap();
    assert_eq!(last.end - last.start, 576000);
    for cycles in [0..1, 1023..1024] {
        let destination = tmp.path().join(format!("cycle-{}", cycles.start));
        let dir = take(&score)
            .bounce_cycles_to(destination, cycles, false, |_| {})
            .unwrap();
        assert!(wav(&dir, "mix.wav", 576000).iter().all(|&x| x == 0.));
    }
}

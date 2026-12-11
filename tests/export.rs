use std::{path::Path, sync::Arc};
use tidebox::{
    compile,
    engine::{Mix, Renderer},
    export::Snapshot,
    samples,
};
const SONG: &str = r#"setcpm(30);
let motif = note("<[c4 eb4 g4] [ab3 c4 f4]>").s("triangle");
track("Keys", arrange([2, motif], [2, motif.ply(2)]).gain("0.3 0.2"));
track("Bass", note("<c2 ab1>").s("sine").struct("x ~ x ~").gain(0.35));"#;
fn wav(dir: &Path, name: &str) -> Vec<f32> {
    let mut r = hound::WavReader::open(dir.join(name)).unwrap();
    assert_eq!(r.duration(), 384000);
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
        let master = wav(&dir, "mix.wav");
        let a = wav(&dir, "01-Keys.wav");
        let b = wav(&dir, "02-Bass.wav");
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
        assert_eq!(wav(&dir, "mix.wav"), master);
        if name == "Again" {
            assert_eq!(master, previous)
        }
        previous = master;
    }
}

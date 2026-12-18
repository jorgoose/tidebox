use tidebox::{compile, pattern::Time};
fn lane(p: &str) -> tidebox::Track {
    compile(&format!(r#"length(1);track("T",{p});"#))
        .unwrap()
        .tracks
        .remove(0)
}
#[test]
fn timing() {
    let starts = |p| lane(p).events.iter().map(|e| e.start).collect::<Vec<_>>();
    let q = Time::new;
    assert_eq!(
        starts(r#"s("bd [hh hh] ~ [sn,cp]")"#),
        [q(0, 1), q(1, 4), q(3, 8), q(3, 4), q(3, 4)]
    );
    assert_eq!(starts(r#"s("a@3 b")"#)[1], q(3, 4));
    assert_eq!(starts(r#"s("x(3,8,1)")"#), [q(1, 8), q(4, 8), q(7, 8)]);
    assert_eq!(starts(r#"s("[a*2!2] b")"#)[3], q(3, 8));
    assert_eq!(
        starts(r#"note("c4").struct("x x ~ x").mask("1 0 1 1")"#),
        [q(0, 1), q(3, 4)]
    );
    assert_eq!(
        lane(r#"n("-1").scale("C3:minor")"#).events[0].pitch,
        Some(46.)
    );
    assert_eq!(starts(r#"s("a ~").rev().fast(2)"#), [q(1, 4), q(3, 4)]);
}
#[test]
fn sections() {
    let s=compile(r#"let a=note("<c4 db4>");let b=note("d4");let c=note("f4");track("T",arrange([8,a],[8,b],[16,c]));"#).unwrap();
    assert_eq!(s.cycles, 32);
    let tr = &s.tracks[0];
    assert_eq!(tr.sections, [0, 8, 16]);
    assert_eq!(
        [0, 1, 8, 16].map(|i| tr.events[i].pitch.unwrap()),
        [60., 61., 62., 65.]
    );
}
#[test]
fn transformed_arrangement_length() {
    let entry = r#"track("Entry",arrange([2,silence()],[2,note("c4*4")]).slow(2));"#;
    for prefix in ["", "length(8);"] {
        let score = compile(&format!("{prefix}{entry}")).unwrap();
        assert_eq!(score.cycles, 8);
        let track = &score.tracks[0];
        assert_eq!(track.sections, [0, 4]);
        assert_eq!(track.events[0].start, Time::from_integer(4));
        assert_eq!(track.events.last().unwrap().end, Time::from_integer(8));
    }
    let short = compile(&format!("length(4);{entry}")).unwrap();
    assert!(short.tracks[0].events.is_empty());
    let too_long = r#"track("T",arrange([512,silence()],[1,note("c4")]).slow(2));"#;
    let err = compile(too_long).unwrap_err();
    assert!(err.message.contains("1024") && err.span.is_none());
    assert_eq!(compile(&format!("length(2);{too_long}")).unwrap().cycles, 2);
    let fast = compile(r#"track("T",arrange([2,silence()],[1,note("c4")]).fast(2));"#).unwrap();
    assert_eq!(fast.cycles, 2);
    assert_eq!(fast.tracks[0].events[0].start, Time::from_integer(1));
}
#[test]
fn triplets() {
    let s = compile(r#"setcpm(34.25);length(600);track("T",note("a4*3"));"#).unwrap();
    for (i, e) in s.tracks[0].events.iter().enumerate() {
        assert_eq!(
            s.frame(e.start, 48000),
            (i as f64 * 3840000. / 137.).round() as u64
        )
    }
}
#[test]
fn errors() {
    for p in [
        r#"note("[c4")"#,
        r#"note("db9!")"#,
        r#"s("a*0")"#,
        r#"s("a??")"#,
        r#"s("a").fast(0)"#,
        r#"s("a*100001")"#,
        r#"s("a").gain(-1)"#,
        r#"note("c11")"#,
        r#"s("x").speed(0)"#,
    ] {
        assert!(compile(&format!(r#"track("T",{p});"#)).is_err(), "{p}")
    }
    for src in [
        "loop {}",
        r#"track("T",s("a"));track("T",silence());"#,
        &format!(r#"track("T",s("{}x{}"));"#, "[".repeat(66), "]".repeat(66)),
    ] {
        assert!(compile(src).is_err())
    }
    let msg = compile("\ntrack(\"T\",note(\"bad\"));").unwrap_err();
    assert!(
        msg.message.contains("offset") && msg.message.contains("line 2"),
        "{msg}"
    );
    assert_eq!(msg.span, Some(17..20));
}

#[test]
fn diagnostic_characters() {
    for (src, want) in [
        (
            "// λ\nsetcpm(30); track(\"Lé\",note(\"c4 d4 e?4 g4\"));",
            "e?4",
        ),
        ("if false { note(\"e?4\"); } note(\"e?4\");", "e?4"),
        ("track(\"L\",s(\"sine\").note(\"c4 e?4 g4\"));", "e?4"),
        ("let p=\"e?4\";note(p);", "note"),
        ("note(\"e\"+\"?4\");", "note"),
        ("note(\"c4\\te?4\");", "e?4"),
        ("note(\"c4 \\\"bad\\\" g4\");", "\\\"bad\\\""),
        ("note(\"c4 \\\\bad g4\");", "\\\\bad"),
        ("track(\"T\",", ""),
    ] {
        let err = compile(src).unwrap_err();
        let start = src[..src.rfind(want).unwrap()].chars().count();
        assert_eq!(
            err.span,
            Some(start..start + want.chars().count()),
            "{src}: {err}"
        );
    }
}

#[test]
fn compound_limits_and_slow_controls() {
    let deep = format!("[x{}]{}", "*1".repeat(34), "*1".repeat(34));
    assert!(compile(&format!(r#"track("T",s("{deep}"));"#)).is_err());
    assert!(compile(r#"track("T",n("2").s("sine"));"#).is_err());
    let score = compile(
        r#"length(3);track("T",note("<c4 d4>").slow(2).struct("x ~ x ~").gain("<0.2 0.4>"));"#,
    )
    .unwrap();
    let events = &score.tracks[0].events;
    assert_eq!(events.len(), 6);
    assert_eq!(events[2].start, Time::from_integer(1));
    assert_eq!(events[2].gain, 0.4);
    assert_eq!(events[4].pitch, Some(62.));
    assert_eq!(events[5].start, Time::new(5, 2));
}
fn track_of(src: &str) -> tidebox::Track {
    compile(src).unwrap().tracks.remove(0)
}
fn notes(src: &str) -> Vec<(Time, Time, Option<f32>)> {
    track_of(src)
        .events
        .into_iter()
        .map(|e| (e.start, e.end, e.pitch))
        .collect()
}
fn shape(score: &tidebox::Score) -> Vec<(Time, Time, Option<f32>, f32)> {
    score.tracks[0]
        .events
        .iter()
        .map(|e| (e.start, e.end, e.pitch, e.gain))
        .collect()
}
#[test]
fn slow_memo_preserves_layers_and_reversal() {
    let q = Time::new;
    let i = Time::from_integer;
    assert_eq!(
        notes(r#"length(4);track("T",stack([note("c4"),note("e4")]).slow(2));"#),
        [
            (i(0), i(2), Some(60_f32)),
            (i(0), i(2), Some(64_f32)),
            (i(2), i(4), Some(60_f32)),
            (i(2), i(4), Some(64_f32)),
        ]
    );
    assert_eq!(
        notes(r#"length(4);track("T",stack([note("c4").slow(2),note("e4").slow(3)]));"#),
        [
            (i(0), i(2), Some(60_f32)),
            (i(0), i(3), Some(64_f32)),
            (i(2), i(4), Some(60_f32)),
            (i(3), i(4), Some(64_f32)),
        ]
    );
    assert_eq!(
        notes(r#"length(4);track("T",note("c4 d4 e4 f4").rev().slow(2));"#),
        [
            (i(0), q(1, 2), Some(65_f32)),
            (q(1, 2), i(1), Some(64_f32)),
            (i(1), q(3, 2), Some(62_f32)),
            (q(3, 2), i(2), Some(60_f32)),
            (i(2), q(5, 2), Some(65_f32)),
            (q(5, 2), i(3), Some(64_f32)),
            (i(3), q(7, 2), Some(62_f32)),
            (q(7, 2), i(4), Some(60_f32)),
        ]
    );
}
#[test]
fn slow_memo_preserves_nested_arranged_and_section_controls() {
    let i = Time::from_integer;
    let nested = compile(r#"length(4);track("T",note("c4 d4").slow(2).slow(2));"#).unwrap();
    let explicit = compile(r#"length(4);track("T",note("c4 d4").slow(4));"#).unwrap();
    assert_eq!(nested.cycles, explicit.cycles);
    assert_eq!(nested.tracks[0].sections, explicit.tracks[0].sections);
    assert_eq!(shape(&nested), shape(&explicit));
    assert_eq!(
        shape(&nested),
        [
            (i(0), i(2), Some(60_f32), 0.25_f32),
            (i(2), i(4), Some(62_f32), 0.25_f32),
        ]
    );
    let arranged =
        compile(r#"length(4);track("T",arrange([1,note("c4")],[1,note("d4")]).slow(2));"#).unwrap();
    assert_eq!(arranged.tracks[0].sections, [0, 2]);
    assert_eq!(
        shape(&arranged),
        [
            (i(0), i(2), Some(60_f32), 0.25_f32),
            (i(2), i(4), Some(62_f32), 0.25_f32),
        ]
    );
    let gains = compile(
        r#"length(8);track("T",arrange([2,note("c4").gain("<0.2 0.4 0.6>")],[2,note("d4").gain("<0.2 0.4 0.6>")]).slow(2));"#,
    )
    .unwrap();
    assert_eq!(gains.tracks[0].sections, [0, 4]);
    assert_eq!(
        shape(&gains),
        [
            (i(0), i(2), Some(60_f32), 0.2_f32),
            (i(2), i(4), Some(60_f32), 0.4_f32),
            (i(4), i(6), Some(62_f32), 0.2_f32),
            (i(6), i(8), Some(62_f32), 0.4_f32),
        ]
    );
    let truncated =
        compile(r#"length(3);track("T",arrange([1,note("c4")],[1,note("d4")]).slow(2));"#).unwrap();
    assert_eq!(truncated.cycles, 3);
    assert_eq!(truncated.tracks[0].sections, [0, 2]);
    assert_eq!(
        shape(&truncated),
        [
            (i(0), i(2), Some(60_f32), 0.25_f32),
            (i(2), i(3), Some(62_f32), 0.25_f32),
        ]
    );
    let quiet =
        compile(r#"length(1);track("T",note("~@1 c4@999999").slow(500000).slow(5000));"#).unwrap();
    assert!(quiet.tracks[0].events.is_empty());
}
#[test]
fn slow_one_filters_struct_events_by_output_cycle() {
    let i = Time::from_integer;
    let q = Time::new;
    let track = track_of(r#"length(2);track("T",note("c4").slow(4).struct("x x").slow(1));"#);
    assert_eq!(track.sections, [0]);
    assert_eq!(
        track
            .events
            .iter()
            .map(|e| (e.start, e.end, e.pitch))
            .collect::<Vec<_>>(),
        [(i(0), q(1, 2), Some(60_f32)), (q(1, 2), i(1), Some(60_f32)),]
    );
}
#[test]
fn slow_memo_keeps_shared_budget_limits() {
    let err = compile(r#"length(1024);track("T",note("c4*512").slow(1024));"#).unwrap_err();
    assert!(
        err.message.contains("pattern exceeds one million visits"),
        "{err}"
    );
    assert!(err.span.is_none());
}

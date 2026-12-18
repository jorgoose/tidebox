use crate::pattern::*;
use rhai::{Array, Dynamic, Engine, EvalAltResult};
use std::ops::Range;
use std::{cell::RefCell, rc::Rc};

#[derive(Debug)]
pub struct Diagnostic {
    pub message: String,
    /// Half-open character offsets into the exact submitted source.
    pub span: Option<Range<usize>>,
}
impl std::fmt::Display for Diagnostic {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
impl From<String> for Diagnostic {
    fn from(message: String) -> Self {
        Self {
            message,
            span: None,
        }
    }
}
impl From<&str> for Diagnostic {
    fn from(message: &str) -> Self {
        message.to_owned().into()
    }
}

struct MiniError {
    key: &'static str,
    input: String,
    offset: usize,
}
impl MiniError {
    fn literal(&self, call: &str) -> Option<Range<usize>> {
        let quoted = call
            .strip_prefix(self.key)?
            .trim_start()
            .strip_prefix('(')?
            .trim_start()
            .strip_prefix('"')?;
        let prefix = call[..call.len() - quoted.len()].chars().count();
        let mut raw = quoted.chars();
        let mut pos = prefix;
        let mut start = None;
        let mut end = None;
        for (byte, decoded) in self.input.char_indices() {
            if byte == self.offset {
                start = Some(pos);
            }
            if start.is_some()
                && end.is_none()
                && pos > start?
                && (decoded.is_whitespace() || "[]<>,!*@()".contains(decoded))
            {
                end = Some(pos);
            }
            let ch = match raw.next()? {
                '"' => return None,
                '\\' => {
                    pos += 1;
                    match raw.next()? {
                        c @ ('"' | '\\') => c,
                        'n' => '\n',
                        'r' => '\r',
                        't' => '\t',
                        _ => return None,
                    }
                }
                c => c,
            };
            if ch != decoded {
                return None;
            }
            pos += 1;
        }
        if raw.next()? != '"' || !raw.as_str().trim_start().starts_with(')') {
            return None;
        }
        if self.offset == self.input.len() {
            return Some(pos..pos);
        }
        Some(start?..end.unwrap_or(pos))
    }
}
fn locate(source: &str, pos: rhai::Position, mini: Option<&MiniError>) -> Option<Range<usize>> {
    let line = pos.line()?.checked_sub(1)?;
    let col = pos.position()?.checked_sub(1)?;
    let mut lines = source.split('\n');
    let mut start = 0;
    for _ in 0..line {
        start += lines.next()?.len() + 1;
    }
    let row = lines.next()?;
    let byte = start
        + row
            .char_indices()
            .map(|(i, _)| i)
            .chain(std::iter::once(row.len()))
            .nth(col)?;
    let offset = source[..byte].chars().count();
    let tail = &source[byte..];
    if let Some(span) = mini.and_then(|m| m.literal(tail)) {
        return Some(offset + span.start..offset + span.end);
    }
    let n = tail
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .count();
    Some(offset..offset + n.max(usize::from(!tail.is_empty())))
}
#[derive(Debug)]
pub struct Score {
    pub bpm: f64,
    pub cycles: i64,
    pub tracks: Vec<Track>,
}
#[derive(Debug)]
pub struct Track {
    pub name: String,
    pub events: Vec<Event>,
    pub sections: Vec<i64>,
}
impl Score {
    pub fn frame(&self, time: Time, rate: u32) -> u64 {
        (*time.numer() as f64 * 240. * rate as f64 / (*time.denom() as f64 * self.bpm)).round()
            as u64
    }
    pub fn frames(&self, rate: u32) -> u64 {
        self.frame(t(self.cycles), rate)
    }
}
#[derive(Clone)]
struct Pattern {
    node: Rc<Op>,
    depth: usize,
    length: i64,
}
enum Op {
    Base(Mini),
    Stack(Vec<Pattern>),
    Arrange(Vec<(i64, Pattern)>),
    Set(Pattern, Mini),
    Scale(Pattern, Scale),
    Struct(Pattern, Mini),
    Transform(Pattern, &'static str, i64),
}
struct SlowCycle {
    node: Rc<Op>,
    inner: i64,
    visits: usize,
    marker: bool,
    events: Vec<Event>,
}
type Script<T> = Result<T, Box<EvalAltResult>>;
impl Pattern {
    fn base(m: Mini) -> Self {
        Self {
            node: Rc::new(Op::Base(m)),
            depth: 1,
            length: 0,
        }
    }
    fn wrap(&self, op: Op) -> Script<Self> {
        if self.depth >= 64 {
            return Err("pattern depth exceeds 64".into());
        }
        // Zero denotes an unbounded pattern, not a one-cycle arrangement.
        // Check the final inferred length only after any explicit override.
        let length = match &op {
            Op::Transform(_, "slow", n) => self.length.saturating_mul(*n),
            Op::Transform(_, "fast", n) => self.length / n + i64::from(self.length % n != 0),
            _ => self.length,
        };
        Ok(Self {
            node: Rc::new(op),
            depth: self.depth + 1,
            length,
        })
    }
    fn cycle(
        &self,
        c: i64,
        b: &mut Budget,
        sections: &mut Vec<i64>,
        slow: &mut Option<SlowCycle>,
    ) -> Result<Vec<Event>> {
        b.spend(1)?;
        match &*self.node {
            Op::Base(m) => m.events(c, b),
            Op::Stack(ps) => {
                let mut out = vec![];
                for p in ps {
                    for e in p.cycle(c, b, sections, slow)? {
                        push(&mut out, e)?
                    }
                }
                Ok(out)
            }
            Op::Arrange(parts) => {
                let mut offset = c % self.length;
                for (n, p) in parts {
                    if offset < *n {
                        let start = c - offset;
                        if offset == 0 {
                            sections.push(start)
                        }
                        let mut nested = vec![];
                        let mut ev = p.cycle(offset, b, &mut nested, slow)?;
                        ev.retain(|e| e.start < t(*n));
                        sections.extend(nested.into_iter().map(|i| i + start));
                        for e in &mut ev {
                            e.start = bound(e.start + t(start))?;
                            e.end = bound(e.end.min(t(*n)) + t(start))?;
                            e.origin += start
                        }
                        return Ok(ev);
                    }
                    offset -= n
                }
                unreachable!()
            }
            Op::Scale(p, s) => {
                let mut ev = p.cycle(c, b, sections, slow)?;
                for e in &mut ev {
                    e.scale = Some(*s)
                }
                Ok(ev)
            }
            Op::Set(p, m) => {
                let mut ev = p.cycle(c, b, sections, slow)?;
                let mut phase = None;
                let mut controls = vec![];
                let mut out = 0;
                for i in 0..ev.len() {
                    let e = &mut ev[i];
                    let local = e.start.to_integer() - e.origin;
                    if phase != Some(local) {
                        controls = m.controls(local, b)?;
                        phase = Some(local)
                    }
                    let at = bound(e.start - t(e.origin))?;
                    let j = controls.partition_point(|v| v.0 <= at);
                    if j > 0 && at < controls[j - 1].1 && controls[j - 1].2.apply(e) {
                        ev.swap(i, out);
                        out += 1
                    }
                }
                ev.truncate(out);
                Ok(ev)
            }
            Op::Struct(p, m) => {
                let mut out = vec![];
                let values = p.cycle(c, b, sections, slow)?;
                let mut rhythm = vec![];
                let mut phase = None;
                for e in values {
                    let from = bound(e.start - t(e.origin))?;
                    let to = bound(e.end - t(e.origin))?;
                    // A slowed value can still be sounding in later cycles.
                    for local in from.to_integer()..to.ceil().to_integer() {
                        if phase != Some(local) {
                            rhythm = m.controls(local, b)?;
                            phase = Some(local)
                        }
                        for (start, end, _) in &rhythm[rhythm.partition_point(|v| v.0 < from)..] {
                            if *start >= to {
                                break;
                            }
                            b.spend(1)?;
                            let mut hit = e.clone();
                            hit.start = bound(*start + t(e.origin))?;
                            hit.end = bound(*end + t(e.origin))?;
                            push(&mut out, hit)?
                        }
                    }
                }
                Ok(out)
            }
            Op::Transform(p, name, n) => {
                let mut out = vec![];
                match *name {
                    "fast" => {
                        let first = c
                            .checked_mul(*n)
                            .filter(|x| *x <= 1_000_000)
                            .ok_or("fast overflow")?;
                        for i in first..first + n {
                            let mut markers = vec![];
                            for mut e in p.cycle(i, b, &mut markers, slow)? {
                                e.start = bound(e.start / t(*n))?;
                                e.end = bound(e.end / t(*n))?;
                                e.origin /= n;
                                push(&mut out, e)?
                            }
                            if !markers.is_empty() {
                                sections.push(c)
                            }
                        }
                    }
                    "slow" => {
                        let inner = c / n;
                        let hit = slow.as_ref().is_some_and(|memo| {
                            Rc::ptr_eq(&memo.node, &self.node) && memo.inner == inner
                        });
                        if hit {
                            let memo = slow.as_ref().unwrap();
                            b.spend(memo.visits)?;
                            let lo = memo.events.partition_point(|e| e.start.to_integer() < c);
                            let hi = memo.events.partition_point(|e| e.start.to_integer() <= c);
                            for e in &memo.events[lo..hi] {
                                let mut e = e.clone();
                                e.end = bound(e.end * t(*n))?;
                                e.origin *= n;
                                push(&mut out, e)?
                            }
                            if c % n == 0 && memo.marker {
                                sections.push(c)
                            }
                        } else {
                            let before = b.0;
                            let mut markers = vec![];
                            let mut events = p.cycle(inner, b, &mut markers, slow)?;
                            let visits = before - b.0;
                            for e in &mut events {
                                e.start = bound(e.start * t(*n))?;
                            }
                            events.sort_by_key(|e| e.start.to_integer());
                            let marker = !markers.is_empty();
                            *slow = Some(SlowCycle {
                                node: self.node.clone(),
                                inner,
                                visits,
                                marker,
                                events,
                            });
                            let memo = slow.as_ref().unwrap();
                            let lo = memo.events.partition_point(|e| e.start.to_integer() < c);
                            let hi = memo.events.partition_point(|e| e.start.to_integer() <= c);
                            for e in &memo.events[lo..hi] {
                                let mut e = e.clone();
                                e.end = bound(e.end * t(*n))?;
                                e.origin *= n;
                                push(&mut out, e)?
                            }
                            if c % n == 0 && marker {
                                sections.push(c)
                            }
                        }
                    }
                    "rev" => {
                        out = p.cycle(c, b, sections, slow)?;
                        for e in &mut out {
                            let c = e.start.to_integer();
                            let mirror = bound(t(2 * c + 1))?;
                            (e.start, e.end) = (
                                bound(mirror - e.end.min(t(c + 1)))?,
                                bound(mirror - e.start)?,
                            )
                        }
                    }
                    "ply" => {
                        for e in p.cycle(c, b, sections, slow)? {
                            b.spend(*n as usize)?;
                            let d = bound(bound(e.end - e.start)? / t(*n))?;
                            let mut at = e.start;
                            for _ in 0..*n {
                                let mut hit = e.clone();
                                hit.start = at;
                                at = bound(at + d)?;
                                hit.end = at;
                                push(&mut out, hit)?
                            }
                        }
                    }
                    _ => unreachable!(),
                }
                Ok(out)
            }
        }
    }
}
fn pat(d: Dynamic) -> Script<Pattern> {
    d.try_cast().ok_or_else(|| "expected Pattern".into())
}
fn group(arr: Array, arrange: bool) -> Script<Pattern> {
    if arr.is_empty() {
        return Err("empty group".into());
    }
    let mut depth = 1;
    let mut length = 0;
    let mut parts = vec![];
    let mut layers = vec![];
    for item in arr {
        let (n, p) = if arrange {
            let mut pair = item
                .try_cast::<Array>()
                .filter(|a| a.len() == 2)
                .ok_or("expected [cycles, pattern]")?;
            let p = pat(pair.pop().unwrap())?;
            let n = pair[0].as_int().map_err(|_| "expected integer length")?;
            if !(1..=1024).contains(&n) {
                return Err("section length outside 1..1024".into());
            }
            (n, p)
        } else {
            (0, pat(item)?)
        };
        depth = depth.max(p.depth + 1);
        if depth > 64 {
            return Err("pattern depth exceeds 64".into());
        }
        if arrange {
            length += n;
            if length > 1024 {
                return Err("arrangement exceeds 1024 cycles".into());
            }
            parts.push((n, p))
        } else {
            length = length.max(p.length);
            layers.push(p)
        }
    }
    Ok(Pattern {
        depth,
        length,
        node: Rc::new(if arrange {
            Op::Arrange(parts)
        } else {
            Op::Stack(layers)
        }),
    })
}
#[derive(Default)]
struct Song {
    bpm: Option<f64>,
    length: Option<i64>,
    tracks: Vec<(String, Pattern)>,
}
fn text(d: Dynamic) -> Script<String> {
    if d.is_string() || d.is_int() || d.is_float() {
        Ok(d.to_string())
    } else {
        Err("expected string or number".into())
    }
}
pub fn compile(source: &str) -> Result<Score, Diagnostic> {
    if source.len() > 256 * 1024 {
        return Err("source exceeds 256 KiB".into());
    }
    let song = Rc::new(RefCell::new(Song::default()));
    let mut engine = Engine::new();
    engine
        .set_max_operations(100_000)
        .set_max_call_levels(32)
        .set_max_expr_depths(64, 32)
        .set_max_string_size(65536)
        .set_max_array_size(4096)
        .set_max_map_size(1024)
        .on_print(|_| {})
        .on_debug(|_, _, _| {})
        .register_type_with_name::<Pattern>("Pattern");
    // Rhai counts function calls, not the size of strings passed to Rust.
    let input_budget = Rc::new(RefCell::new(Budget(1_000_000)));
    let failure = Rc::new(RefCell::new(None));
    let failed = failure.clone();
    let parse = move |key, d: Dynamic| -> Script<Mini> {
        let input = text(d)?;
        input_budget.borrow_mut().spend(input.len())?;
        Mini::parse(key, &input).map_err(|err| {
            *failed.borrow_mut() = err
                .strip_prefix("mini offset ")
                .and_then(|s| s.split([' ', ':']).next()?.parse().ok())
                .map(|offset| MiniError { key, input, offset });
            err.into()
        })
    };
    for key in ["s", "n", "note"] {
        let parse = parse.clone();
        engine.register_fn(key, move |d: Dynamic| -> Script<Pattern> {
            Ok(Pattern::base(parse(key, d)?))
        });
    }
    engine.register_fn("silence", || Pattern::base(Mini::parse("s", "~").unwrap()));
    for key in [
        "s", "n", "note", "gain", "pan", "attack", "decay", "sustain", "release", "legato", "hpf",
        "lpf", "distort", "crush", "begin", "end", "speed", "mask", "struct",
    ] {
        let parse = parse.clone();
        engine.register_fn(key, move |p: &mut Pattern, d: Dynamic| -> Script<Pattern> {
            let m = parse(key, d)?;
            p.wrap(if key == "struct" {
                Op::Struct(p.clone(), m)
            } else {
                Op::Set(p.clone(), m)
            })
        });
    }
    engine.register_fn("scale", |p: &mut Pattern, s: &str| -> Script<Pattern> {
        p.wrap(Op::Scale(p.clone(), scale(s)?))
    });
    for name in ["fast", "slow", "ply"] {
        engine.register_fn(name, move |p: &mut Pattern, n: i64| -> Script<Pattern> {
            if !(1..=1_000_000).contains(&n) {
                return Err(format!("{name} expects a positive factor up to 1000000").into());
            }
            p.wrap(Op::Transform(p.clone(), name, n))
        });
    }
    engine.register_fn("rev", |p: &mut Pattern| {
        p.wrap(Op::Transform(p.clone(), "rev", 1))
    });
    for (name, arr) in [("stack", false), ("arrange", true)] {
        engine
            .register_fn(name, move |a: Array| group(a, arr))
            .register_fn(name, move |a: Dynamic, b: Dynamic| group(vec![a, b], arr))
            .register_fn(name, move |a: Dynamic, b: Dynamic, c: Dynamic| {
                group(vec![a, b, c], arr)
            });
    }
    let state = song.clone();
    engine.register_fn("setcpm", move |d: Dynamic| -> Script<()> {
        let bpm = d
            .as_float()
            .or_else(|_| d.as_int().map(|n| n as f64))
            .map_err(|_| "expected numeric CPM")?
            * 4.;
        if !(20.0..=400.).contains(&bpm) {
            return Err("BPM outside 20..400".into());
        }
        state.borrow_mut().bpm = Some(bpm);
        Ok(())
    });
    let state = song.clone();
    engine.register_fn("length", move |n: i64| -> Script<()> {
        if !(1..=1024).contains(&n) {
            return Err("length outside 1..1024".into());
        }
        state.borrow_mut().length = Some(n);
        Ok(())
    });
    let state = song.clone();
    engine.register_fn("track", move |name: &str, p: Pattern| -> Script<()> {
        let mut s = state.borrow_mut();
        if s.tracks.len() >= 32
            || name.trim().is_empty()
            || name.len() > 128
            || s.tracks.iter().any(|(n, _)| n == name)
        {
            return Err("expected unique nonblank name (128 bytes), at most 32 tracks".into());
        }
        s.tracks.push((name.into(), p));
        Ok(())
    });
    engine.run(source).map_err(|e| {
        let pos = e.position();
        let message = e.to_string();
        let failed = failure.borrow();
        let mini = failed.as_ref().filter(|_| message.contains("mini offset "));
        Diagnostic {
            message,
            span: locate(source, pos, mini),
        }
    })?;
    let mut s = song.borrow_mut();
    if s.tracks.is_empty() {
        return Err("declare at least one track".into());
    }
    let cycles = s.length.unwrap_or_else(|| {
        s.tracks
            .iter()
            .map(|(_, p)| p.length)
            .max()
            .filter(|n| *n > 0)
            .unwrap_or(4)
    });
    if cycles > 1024 {
        return Err("Inferred arrangement exceeds 1024 cycles; set length explicitly".into());
    }
    let mut tracks = vec![];
    let mut budget = Budget(1_000_000);
    let mut remaining = 100_000;
    for (name, p) in s.tracks.drain(..) {
        let mut events = vec![];
        let mut sections = vec![0];
        let mut slow = None;
        for c in 0..cycles {
            for mut e in p
                .cycle(c, &mut budget, &mut sections, &mut slow)
                .map_err(|err| format!("{name}: {err}"))?
            {
                if e.start >= t(cycles) {
                    continue;
                }
                if remaining == 0 {
                    return Err("score exceeds 100000 events".into());
                }
                remaining -= 1;
                e.end = e.end.min(t(cycles));
                e.finish().map_err(|err| format!("{name}: {err}"))?;
                events.push(e)
            }
        }
        events.sort_by_key(|e| e.start);
        sections.sort_unstable();
        sections.dedup();
        tracks.push(Track {
            name,
            events,
            sections,
        })
    }
    Ok(Score {
        cycles,
        bpm: s.bpm.unwrap_or(120.),
        tracks,
    })
}

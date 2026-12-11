use num_rational::Ratio;
use std::sync::Arc;

pub type Time = Ratio<i64>;
pub(crate) type Result<T, E = String> = std::result::Result<T, E>;
pub(crate) fn t(n: i64) -> Time {
    Time::from_integer(n)
}
// Two reduced operands with components <= 2e9 can be multiplied, added or
// compared in i64 without overflowing even before reduction.
pub(crate) fn bound(x: Time) -> Result<Time> {
    if x.numer().unsigned_abs() > 2_000_000_000 || *x.denom() > 2_000_000_000 {
        Err("timing precision overflow".into())
    } else {
        Ok(x)
    }
}
#[derive(Clone, Debug)]
pub struct Event {
    pub start: Time,
    pub end: Time,
    pub sound: Arc<str>,
    pub pitch: Option<f32>,
    pub index: i64,
    pub gain: f32,
    pub pan: f32,
    pub attack: f32,
    pub decay: f32,
    pub sustain: f32,
    pub release: f32,
    pub legato: Option<f32>,
    pub hpf: f32,
    pub lpf: f32,
    pub crush: u8,
    pub distort: f32,
    pub speed: f32,
    pub begin: f32,
    pub finish: f32,
    pub(crate) origin: i64,
    pub(crate) degree: Option<i64>,
    pub(crate) scale: Option<Scale>,
}
impl Event {
    fn new(start: Time, end: Time) -> Self {
        Self {
            start,
            end,
            sound: Arc::from(""),
            pitch: None,
            index: 0,
            gain: 0.25,
            pan: 0.5,
            attack: 0.005,
            decay: 0.08,
            sustain: 0.7,
            release: 0.06,
            legato: None,
            hpf: 0.,
            lpf: 0.,
            crush: 0,
            distort: 0.,
            speed: 1.,
            begin: 0.,
            finish: 1.,
            origin: 0,
            degree: None,
            scale: None,
        }
    }
    pub(crate) fn finish(&mut self) -> Result<()> {
        if let Some(d) = self.degree {
            if let Some(Scale(root, steps)) = self.scale {
                let n = steps.len() as i64;
                self.pitch = Some(midi(
                    root + (12 * d.div_euclid(n) + steps[d.rem_euclid(n) as usize]) as f32,
                )?);
            } else if !self.sound.is_empty() && !crate::samples::synth(&self.sound) && d >= 0 {
                self.index = d;
            } else {
                return Err("n needs a nonnegative sample index and sound, or a scale".into());
            }
        }
        if self.sound.is_empty() {
            self.sound = Arc::from("sine")
        }
        if self.begin >= self.finish {
            return Err("expected begin < end".into());
        }
        Ok(())
    }
}
#[derive(Clone, Copy, Debug)]
pub(crate) struct Scale(f32, &'static [i64]);
pub(crate) fn scale(s: &str) -> Result<Scale> {
    let (root, mode) = s.split_once(':').ok_or("expected root:mode")?;
    Ok(Scale(
        pitch(root)?,
        match mode {
            "major" => &[0, 2, 4, 5, 7, 9, 11],
            "minor" => &[0, 2, 3, 5, 7, 8, 10],
            "dorian" => &[0, 2, 3, 5, 7, 9, 10],
            "phrygian" => &[0, 1, 3, 5, 7, 8, 10],
            "mixolydian" => &[0, 2, 4, 5, 7, 9, 10],
            "pentatonic" => &[0, 2, 4, 7, 9],
            "chromatic" => &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
            _ => return Err(format!("unknown scale {mode}")),
        },
    ))
}
fn midi(x: f32) -> Result<f32> {
    if (0.0..=127.).contains(&x) {
        Ok(x)
    } else {
        Err(format!("pitch {x} outside MIDI range"))
    }
}
fn pitch(s: &str) -> Result<f32> {
    if let Ok(x) = s.parse() {
        return midi(x);
    }
    let mut chars = s.chars();
    let base = match chars.next().map(|c| c.to_ascii_lowercase()) {
        Some('c') => 0,
        Some('d') => 2,
        Some('e') => 4,
        Some('f') => 5,
        Some('g') => 7,
        Some('a') => 9,
        Some('b') => 11,
        _ => return Err(format!("invalid pitch {s}")),
    };
    let adj = match chars.clone().next() {
        Some('#') => {
            chars.next();
            1
        }
        Some('b' | 'B') => {
            chars.next();
            -1
        }
        _ => 0,
    };
    let octave = chars
        .as_str()
        .parse::<i16>()
        .map_err(|_| format!("invalid pitch {s}"))?;
    midi((octave as f32 + 1.) * 12. + (base + adj) as f32)
}

#[derive(Clone, Debug)]
pub(crate) enum Value {
    Sound(Arc<str>, Option<i64>),
    Pitch(f32),
    Degree(i64),
    Number(&'static str, f32),
    Pulse,
}
impl Value {
    pub fn parse(key: &'static str, s: &str) -> Result<Self> {
        match key {
            "s" if s
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)) =>
            {
                return Ok(Self::Sound(s.into(), None));
            }
            "s" => return Err("invalid bank or instrument name".into()),
            "note" => return Ok(Self::Pitch(pitch(s)?)),
            "n" => {
                return s
                    .parse::<i32>()
                    .map(|n| Self::Degree(n.into()))
                    .map_err(|_| "expected integer index or degree".into());
            }
            "struct" if s == "x" || s == "1" => return Ok(Self::Pulse),
            _ => (),
        }
        let x = s
            .parse::<f32>()
            .map_err(|_| format!("invalid {key} number"))?;
        let valid = match key {
            "mask" => x == 0. || x == 1.,
            "pan" | "sustain" | "begin" | "end" => (0.0..=1.).contains(&x),
            "crush" => (1.0..=16.).contains(&x) && x.fract() == 0.,
            "speed" => x != 0. && x.abs() <= 128.,
            "legato" => x > 0. && x <= 128.,
            "hpf" | "lpf" => x > 0. && x <= 1e6,
            "gain" | "distort" | "attack" | "decay" | "release" => (0.0..=128.).contains(&x),
            _ => false,
        };
        if !valid {
            return Err(format!("invalid {key} value {s}"));
        }
        Ok(Self::Number(key, x))
    }
    pub(crate) fn apply(&self, e: &mut Event) -> bool {
        match self {
            Self::Sound(name, index) => {
                e.sound = name.clone();
                if let Some(i) = index {
                    e.index = *i;
                    e.degree = None
                }
            }
            Self::Pitch(p) => {
                e.pitch = Some(*p);
                e.scale = None
            }
            Self::Degree(d) => e.degree = Some(*d),
            Self::Pulse => (),
            Self::Number(k, x) => match *k {
                "gain" => e.gain = *x,
                "pan" => e.pan = *x,
                "attack" => e.attack = *x,
                "decay" => e.decay = *x,
                "sustain" => e.sustain = *x,
                "release" => e.release = *x,
                "legato" => e.legato = Some(*x),
                "hpf" => e.hpf = *x,
                "lpf" => e.lpf = *x,
                "crush" => e.crush = *x as u8,
                "distort" => e.distort = *x,
                "speed" => e.speed = *x,
                "begin" => e.begin = *x,
                "end" => e.finish = *x,
                "mask" => return *x != 0.,
                _ => unreachable!(),
            },
        }
        true
    }
}
#[derive(Clone)]
pub(crate) struct Mini(Arc<Node>);
enum Node {
    Rest,
    Atom(Value),
    Seq(Vec<Slot>, i64),
    Alt(Vec<Slot>, i64),
    Layers(Vec<Mini>),
    Repeat(Mini, i64),
    Euclid(Mini, i64, i64, i64),
}
struct Slot {
    node: Mini,
    count: i64,
    weight: i64,
}
struct Parser<'a> {
    src: &'a str,
    pos: usize,
    key: &'static str,
}
impl Parser<'_> {
    fn peek(&self) -> u8 {
        self.src.as_bytes().get(self.pos).copied().unwrap_or(0)
    }
    fn take(&mut self, b: u8) -> bool {
        if self.peek() == b {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn space(&mut self) {
        while self.peek().is_ascii_whitespace() {
            self.pos += 1
        }
    }
    fn error(&self, msg: &str) -> String {
        format!(
            "mini offset {} near {:?}: {msg}",
            self.pos,
            self.src[self.pos..].chars().take(16).collect::<String>()
        )
    }
    fn integer(&mut self, min: i64) -> Result<i64> {
        let start = self.pos;
        if min < 0 {
            self.take(b'-');
        }
        while self.peek().is_ascii_digit() {
            self.pos += 1
        }
        self.src[start..self.pos]
            .parse()
            .ok()
            .filter(|n| (min..=1_000_000).contains(n))
            .ok_or_else(|| {
                format!(
                    "mini offset {start}: invalid count {:?}",
                    &self.src[start..self.pos]
                )
            })
    }
    // Return the deepest descendant so postfixes on a group count against
    // the same depth limit as postfixes inside it.
    fn group(&mut self, close: u8, depth: usize) -> Result<(Mini, usize)> {
        if depth > 64 {
            return Err(self.error("group depth exceeds 64"));
        }
        let mut layers = Vec::new();
        let mut deepest = depth;
        loop {
            let mut slots = vec![];
            let mut total = 0;
            self.space();
            while !matches!(self.peek(), 0 | b']' | b'>' | b',') {
                let start = self.pos;
                let mut d = depth;
                let mut node = if matches!(self.peek(), b'[' | b'<') {
                    let close = if self.take(b'[') {
                        b']'
                    } else {
                        self.pos += 1;
                        b'>'
                    };
                    let (node, inner) = self.group(close, depth + 1)?;
                    d = inner;
                    node
                } else if self.take(b'~') {
                    Mini(Arc::new(Node::Rest))
                } else {
                    while self.peek().is_ascii_alphanumeric() || b"+-._#".contains(&self.peek()) {
                        self.pos += 1
                    }
                    if start == self.pos {
                        return Err(self.error("expected token"));
                    }
                    let text = &self.src[start..self.pos];
                    let mut v = Value::parse(self.key, text)
                        .map_err(|e| format!("mini offset {start} at {text:?}: {e}"))?;
                    if self.take(b':') {
                        if let Value::Sound(_, ref mut index) = v {
                            *index = Some(self.integer(0)?)
                        } else {
                            return Err(self.error("index requires sound"));
                        }
                    }
                    Mini(Arc::new(Node::Atom(v)))
                };
                let (mut count, mut weight) = (1i64, 1i64);
                while matches!(self.peek(), b'*' | b'!' | b'@' | b'(') {
                    d += 1;
                    if d > 64 {
                        return Err(self.error("postfix depth exceeds 64"));
                    }
                    if self.take(b'*') {
                        node = Mini(Arc::new(Node::Repeat(node, self.integer(1)?)))
                    } else if self.take(b'!') {
                        count = count
                            .checked_mul(self.integer(1)?)
                            .filter(|&n| n <= 1_000_000)
                            .ok_or_else(|| self.error("repeat overflow"))?
                    } else if self.take(b'@') {
                        weight = self.integer(1)?
                    } else {
                        self.pos += 1;
                        let k = self.integer(0)?;
                        if !self.take(b',') {
                            return Err(self.error("expected comma"));
                        }
                        let n = self.integer(1)?;
                        let r = if self.take(b',') {
                            self.integer(-1_000_000)?
                        } else {
                            0
                        };
                        if k > n || !self.take(b')') {
                            return Err(self.error("bad Euclidean rhythm"));
                        }
                        node = Mini(Arc::new(Node::Euclid(node, k, n, r)))
                    }
                }
                deepest = deepest.max(d);
                total += count * weight;
                if total > 1_000_000 {
                    return Err(self.error("too many subdivisions"));
                }
                slots.push(Slot {
                    node,
                    count,
                    weight,
                });
                if !self.peek().is_ascii_whitespace()
                    && !matches!(self.peek(), 0 | b']' | b'>' | b',')
                {
                    return Err(self.error("unexpected suffix"));
                }
                self.space();
            }
            if slots.is_empty() {
                return Err(self.error("empty pattern"));
            }
            layers.push(Mini(Arc::new(if close == b'>' {
                Node::Alt(slots, total)
            } else {
                Node::Seq(slots, total)
            })));
            if close == b']' && self.take(b',') {
                continue;
            }
            if close == 0 && self.pos == self.src.len() || close != 0 && self.take(close) {
                break;
            }
            return Err(self.error("unmatched group"));
        }
        let node = if layers.len() == 1 {
            layers.pop().unwrap()
        } else {
            Mini(Arc::new(Node::Layers(layers)))
        };
        Ok((node, deepest))
    }
}
pub(crate) struct Budget(pub usize);
impl Budget {
    pub fn spend(&mut self, n: usize) -> Result<()> {
        self.0 = self
            .0
            .checked_sub(n)
            .ok_or("pattern exceeds one million visits")?;
        Ok(())
    }
}
pub(crate) fn push<T>(v: &mut Vec<T>, x: T) -> Result<()> {
    if v.len() >= 100_000 {
        return Err("event limit 100000 exceeded".into());
    }
    v.push(x);
    Ok(())
}
impl Mini {
    pub fn parse(key: &'static str, s: &str) -> Result<Self> {
        Parser {
            src: s,
            pos: 0,
            key,
        }
        .group(0, 0)
        .map(|(node, _)| node)
    }
    pub fn events(&self, cycle: i64, b: &mut Budget) -> Result<Vec<Event>> {
        let mut out = vec![];
        self.visit(cycle, t(cycle), t(1), b, &mut |start, end, v| {
            let mut e = Event::new(start, end);
            v.apply(&mut e);
            push(&mut out, e)
        })?;
        Ok(out)
    }
    pub fn controls(&self, cycle: i64, b: &mut Budget) -> Result<Vec<(Time, Time, Value)>> {
        let mut out = vec![];
        self.visit(cycle, t(cycle), t(1), b, &mut |a, z, v| {
            push(&mut out, (a, z, v.clone()))
        })?;
        out.sort_by_key(|x| x.0);
        Ok(out)
    }
    fn visit(
        &self,
        c: i64,
        a: Time,
        len: Time,
        b: &mut Budget,
        f: &mut dyn FnMut(Time, Time, &Value) -> Result<()>,
    ) -> Result<()> {
        b.spend(1)?;
        match &*self.0 {
            Node::Rest => (),
            Node::Atom(v) => f(a, bound(a + len)?, v)?,
            Node::Layers(ls) => {
                for l in ls {
                    l.visit(c, a, len, b, f)?
                }
            }
            Node::Alt(slots, total) => {
                let mut i = c % total;
                for s in slots {
                    b.spend(1)?;
                    if i < s.count * s.weight {
                        s.node.visit(c / total, a, len, b, f)?;
                        break;
                    }
                    i -= s.count * s.weight
                }
            }
            Node::Seq(slots, total) => {
                let unit = bound(len / t(*total))?;
                let mut at = a;
                for s in slots {
                    let w = bound(unit * t(s.weight))?;
                    for _ in 0..s.count {
                        s.node.visit(c, at, w, b, f)?;
                        at = bound(at + w)?
                    }
                }
            }
            Node::Repeat(p, n) | Node::Euclid(p, _, n, _) => {
                b.spend(*n as usize)?;
                let w = bound(len / t(*n))?;
                for i in 0..*n {
                    if let Node::Euclid(_, k, _, r) = &*self.0
                        && (i - r).rem_euclid(*n) * k % n >= *k
                    {
                        continue;
                    }
                    p.visit(c, bound(a + bound(w * t(i))?)?, w, b, f)?
                }
            }
        }
        Ok(())
    }
}

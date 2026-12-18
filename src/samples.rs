use crate::Score;
use hound::{SampleFormat, WavReader};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap, hash_map::Entry as MapEntry},
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
pub const REV: &str = "c74fc80f8db8038f6a33648ffef5ac00a07ad402";
pub const ORIGIN: &str = "https://raw.githubusercontent.com/tidalcycles/Dirt-Samples/";
const LIMIT: u64 = 32 * 1024 * 1024;
type Banks = BTreeMap<String, Vec<String>>;
type Load<T, E = Box<dyn std::error::Error>> = Result<T, E>;
pub struct Sample {
    pub rate: u32,
    pub frames: Vec<[f32; 2]>,
}
pub struct Prepared {
    pub score: Arc<Score>,
    pub samples: Vec<Sample>,
    pub ids: Vec<Vec<Option<usize>>>,
}
pub fn required(score: &Score) -> BTreeSet<&str> {
    score
        .tracks
        .iter()
        .flat_map(|t| t.events.iter().map(|e| e.sound.as_ref()))
        .filter(|s| !synth(s))
        .collect()
}
pub(crate) fn synth(s: &str) -> bool {
    matches!(
        s,
        "sine" | "triangle" | "saw" | "sawtooth" | "supersaw" | "square" | "noise"
    )
}
fn validate<R: std::io::Read>(r: &WavReader<R>) -> Load<()> {
    let spec = r.spec();
    if !matches!(spec.channels, 1 | 2)
        || spec.sample_rate == 0
        || r.duration() == 0
        || r.duration() > 8_000_000
    {
        return Err("expected nonempty mono/stereo WAV up to 8M frames".into());
    }
    Ok(())
}
fn decode(bytes: &[u8]) -> Load<Sample> {
    if bytes.len() as u64 > LIMIT {
        return Err("WAV too large".into());
    }
    let reader = WavReader::new(bytes)?;
    validate(&reader)?;
    let spec = reader.spec();
    let frames = match (spec.sample_format, spec.bits_per_sample) {
        (SampleFormat::Int, 16) => {
            packed_frames::<i16, 2>(bytes, reader, |v| f32::from(i16::from_le_bytes(v)) / 32768.)?
        }
        (SampleFormat::Float, _) => {
            let frames = packed_frames::<f32, 4>(bytes, reader, f32::from_le_bytes)?;
            if frames
                .iter()
                .flatten()
                .any(|x| !x.is_finite() || x.abs() > 1e20)
            {
                return Err("invalid sample level".into());
            }
            frames
        }
        (SampleFormat::Int, bits) => {
            // Let Hound handle the other PCM layouts, including 24-in-32.
            let scale = 2f32.powi(1 - i32::from(bits));
            let duration = reader.duration() as usize;
            let mut values = reader.into_samples::<i32>();
            let mut next =
                || -> Load<f32> { Ok(values.next().ok_or("truncated WAV")?? as f32 * scale) };
            let mut frames = Vec::with_capacity(duration);
            for _ in 0..duration {
                let left = next()?;
                frames.push([left, if spec.channels == 1 { left } else { next()? }]);
            }
            frames
        }
    };
    Ok(Sample {
        rate: spec.sample_rate,
        frames,
    })
}

// Hound validates the container width (not just the bit depth) on the first
// read. Include that value again, stopping before any trailing RIFF chunks.
fn packed_frames<T: hound::Sample, const N: usize>(
    bytes: &[u8],
    mut reader: WavReader<&[u8]>,
    convert: impl Fn([u8; N]) -> f32,
) -> Load<Vec<[f32; 2]>> {
    let mono = reader.spec().channels == 1;
    let len = reader.len() as usize * N;
    reader.samples::<T>().next().ok_or("truncated WAV")??;
    let start = bytes.len() - reader.into_inner().len() - N;
    let data = bytes.get(start..start + len).ok_or("truncated WAV")?;
    let samples = data.as_chunks::<N>().0;
    Ok(if mono {
        samples.iter().map(|&v| [convert(v); 2]).collect()
    } else {
        samples
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&[l, r]| [convert(l), convert(r)])
            .collect()
    })
}
fn checked(root: &Path, rel: &str) -> Load<PathBuf> {
    if root.is_symlink() {
        return Err("sample root links are not allowed".into());
    }
    let mut path = root.to_owned();
    for part in rel.split('/') {
        if matches!(part, "" | "." | "..") || part.contains(['\\', ':', '\0']) {
            return Err("unsafe sample path".into());
        }
        path.push(part);
        if path.is_symlink() {
            return Err("sample links are not allowed".into());
        }
    }
    Ok(path)
}
fn wav(rel: &str) -> bool {
    rel.as_bytes()
        .last_chunk::<4>()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(b".wav"))
}
fn bytes(path: &Path, max: u64) -> Load<Vec<u8>> {
    let meta = path.metadata()?;
    if !meta.is_file() || meta.len() > max {
        return Err("not a regular file or too large".into());
    }
    Ok(fs::read(path)?)
}
fn manifest(data: &[u8]) -> Load<Banks> {
    let mut obj: serde_json::Value = serde_json::from_slice(data)?;
    obj.as_object_mut()
        .ok_or("expected bank map")?
        .remove("_base");
    Ok(serde_json::from_value(obj)?)
}
fn fetch(rel: &str, max: u64) -> Load<Vec<u8>> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(25)))
        .max_redirects(0)
        .build()
        .into();
    let mut url = format!("{ORIGIN}{REV}/");
    for b in rel.bytes() {
        if b.is_ascii_alphanumeric() || b"/-_.".contains(&b) {
            url.push(b as char)
        } else {
            url.push_str(&format!("%{b:02X}"))
        }
    }
    let mut res = agent.get(&url).call()?;
    if res.status() != 200 {
        return Err(format!("HTTP {}", res.status()).into());
    }
    Ok(res.body_mut().with_config().limit(max).read_to_vec()?)
}
fn cache(path: &Path, data: &[u8]) -> Load<()> {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(data)?;
    file.persist_noclobber(path)?;
    Ok(())
}
fn local_bank(root: &Path, banks: &mut Banks, name: &str) -> Load<Option<Vec<String>>> {
    if let Some(list) = banks.remove(name) {
        return Ok(Some(list));
    }
    let dir = checked(root, name)?;
    if !dir.exists() {
        return Ok(None);
    }
    let mut files = vec![];
    for entry in dir.read_dir()? {
        let file = entry?
            .file_name()
            .into_string()
            .map_err(|_| "non UTF-8 path")?;
        if wav(&file) {
            files.push(format!("{name}/{file}"))
        }
    }
    files.sort();
    Ok(Some(files))
}
fn cache_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|d| d.cache_dir().join("tidebox").join(REV))
}
pub fn prepare(score: Arc<Score>, root: Option<&Path>, download: bool) -> Result<Prepared, String> {
    load(score, root, cache_dir().as_deref(), download)
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Local,
    Cache,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Bank {
    pub name: String,
    pub origin: Origin,
    pub entries: Vec<Entry>,
    pub problem: Option<String>,
}
#[derive(Debug, PartialEq, Eq)]
pub struct Entry {
    pub index: usize,
    pub filename: String,
    pub unavailable: Option<String>,
}
impl Bank {
    pub fn expression(&self, index: usize) -> Option<String> {
        let entry = self.entries.get(index)?;
        (self.problem.is_none() && entry.unavailable.is_none() && valid_name(&self.name))
            .then(|| format!("s(\"{}:{}\")", self.name, entry.index))
    }
}
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !synth(name)
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
fn read_manifest(dir: &Path) -> Load<Banks> {
    let path = checked(dir, "strudel.json")?;
    if path.try_exists()? {
        manifest(&bytes(&path, 2_000_000)?)
    } else {
        Ok(Banks::new())
    }
}
fn inspect(dir: &Path, rel: &str, origin: Origin) -> Load<()> {
    if !wav(rel) {
        return Err("Not WAV".into());
    }
    let path = checked(dir, rel)?;
    if !path.try_exists()? && origin == Origin::Cache {
        return Err("Not downloaded".into());
    }
    let meta = path.metadata()?;
    if !meta.is_file() || meta.len() > LIMIT {
        return Err("Not a regular file or too large".into());
    }
    validate(&WavReader::open(path)?)
}
pub fn catalog(root: Option<&Path>) -> Result<Vec<Bank>, String> {
    catalog_in(root, cache_dir().as_deref())
}
fn catalog_in(root: Option<&Path>, cache_dir: Option<&Path>) -> Result<Vec<Bank>, String> {
    let mut banks = BTreeMap::new();
    for (origin, dir) in [(Origin::Local, root), (Origin::Cache, cache_dir)] {
        let Some(dir) = dir else { continue };
        let scan = || -> Load<(Banks, BTreeSet<String>)> {
            if origin == Origin::Cache && dir.parent().is_some_and(Path::is_symlink) {
                return Err("Unsafe cache directory".into());
            }
            let map = read_manifest(dir)?;
            let mut names = map.keys().cloned().collect::<BTreeSet<_>>();
            if origin == Origin::Local {
                for entry in dir.read_dir()? {
                    let entry = entry?;
                    let ty = entry.file_type()?;
                    if ty.is_dir() || ty.is_symlink() {
                        names.insert(
                            entry
                                .file_name()
                                .into_string()
                                .map_err(|_| "non UTF-8 bank name")?,
                        );
                    }
                }
            }
            Ok((map, names))
        };
        let (mut map, names) = match scan() {
            Ok(result) => result,
            Err(e) => {
                let problem = format!("{origin:?} {}: {e}", dir.display());
                if origin == Origin::Local || banks.is_empty() {
                    return Err(problem);
                }
                banks.insert(
                    String::new(),
                    Bank {
                        name: "Cache".into(),
                        origin,
                        entries: vec![],
                        problem: Some(problem),
                    },
                );
                continue;
            }
        };
        for name in names {
            if banks.contains_key(&name) {
                continue;
            }
            let mut bank = Bank {
                name: name.clone(),
                origin,
                entries: vec![],
                problem: None,
            };
            let list = if origin == Origin::Local {
                local_bank(dir, &mut map, &name)
            } else {
                Ok(map.remove(&name))
            };
            match list {
                Err(e) => bank.problem = Some(e.to_string()),
                Ok(Some(files)) if !files.is_empty() => {
                    if !valid_name(&name) {
                        bank.problem = Some(
                            if synth(&name) {
                                "Reserved synth name"
                            } else {
                                "Invalid bank name"
                            }
                            .into(),
                        );
                    }
                    bank.entries = files
                        .into_iter()
                        .enumerate()
                        .map(|(index, filename)| {
                            let unavailable =
                                inspect(dir, &filename, origin).err().map(|e| e.to_string());
                            Entry {
                                index,
                                filename,
                                unavailable,
                            }
                        })
                        .collect();
                }
                _ => bank.problem = Some("Empty bank".into()),
            }
            banks.insert(name, bank);
        }
    }
    Ok(banks.into_values().collect())
}
/// Re-resolve the original index without wrapping if the list changed while displayed.
pub fn resolve_entry(
    root: Option<&Path>,
    name: &str,
    origin: Origin,
    index: usize,
    filename: &str,
) -> Result<Option<String>, String> {
    let resolve = || -> Load<Option<String>> {
        if !valid_name(name) {
            return Ok(None);
        }
        let local = if let Some(dir) = root {
            local_bank(dir, &mut read_manifest(dir)?, name)?
        } else {
            None
        };
        let cache = cache_dir();
        let (dir, actual, files) = if let Some(files) = local {
            (root.unwrap(), Origin::Local, files)
        } else {
            let dir = cache.as_deref().ok_or("No sample cache")?;
            if dir.parent().is_some_and(Path::is_symlink) {
                return Err("Unsafe cache directory".into());
            }
            let Some(files) = read_manifest(dir)?.remove(name) else {
                return Ok(None);
            };
            (dir, Origin::Cache, files)
        };
        if actual != origin || files.get(index).map(String::as_str) != Some(filename) {
            return Ok(None);
        }
        inspect(dir, filename, origin)?;
        Ok(Some(format!("s(\"{name}:{index}\")")))
    };
    resolve().map_err(|e| e.to_string())
}
fn load(
    score: Arc<Score>,
    root: Option<&Path>,
    cache_dir: Option<&Path>,
    download: bool,
) -> Result<Prepared, String> {
    let mut samples = vec![];
    let mut ids = Vec::with_capacity(score.tracks.len());
    let mut local_ids = HashMap::new();
    let mut cached_ids = HashMap::new();
    let mut banks = HashMap::new();
    let mut total = 0;
    let mut local = None;
    let mut remote = None;
    let mut resolve_bank = |name: &str| -> Load<_> {
        if let Some(dir) = root {
            if local.is_none() {
                local = Some(read_manifest(dir)?);
            }
            if let Some(list) = local_bank(dir, local.as_mut().unwrap(), name)? {
                return Ok((dir, list, Origin::Local));
            }
        }
        let dir = cache_dir.ok_or("no sample cache directory")?;
        if dir.is_symlink() || dir.parent().is_some_and(Path::is_symlink) {
            return Err("unsafe cache directory".into());
        }
        if remote.is_none() {
            let path = checked(dir, "strudel.json")?;
            remote = Some(if path.exists() {
                manifest(&bytes(&path, 2_000_000)?)?
            } else if download {
                let data = fetch("strudel.json", 2_000_000)?;
                let map = manifest(&data)?;
                cache(&path, &data)?;
                map
            } else {
                return Err("select a sample root or fetch used Dirt samples".into());
            });
        }
        let list = remote
            .as_mut()
            .unwrap()
            .remove(name)
            .ok_or("bank not found")?;
        Ok((dir, list, Origin::Cache))
    };
    for tr in &score.tracks {
        let mut row = Vec::with_capacity(tr.events.len());
        for e in &tr.events {
            let name = e.sound.as_ref();
            if synth(name) {
                row.push(None);
                continue;
            }
            let id = (|| -> Load<usize> {
                let (dir, list, origin) = match banks.entry(name) {
                    MapEntry::Occupied(entry) => entry.into_mut(),
                    MapEntry::Vacant(entry) => entry.insert(resolve_bank(name)?),
                };
                if list.is_empty() {
                    return Err("empty bank".into());
                }
                let rel = &list[e.index as usize % list.len()];
                let loaded = match origin {
                    Origin::Local => &mut local_ids,
                    Origin::Cache => &mut cached_ids,
                };
                if let Some(&id) = loaded.get(rel) {
                    return Ok(id);
                }
                if !wav(rel) {
                    return Err("not WAV".into());
                }
                let path = checked(dir, rel)?;
                let sample =
                    if *origin == Origin::Cache && download && !path.exists() {
                        let data = fetch(rel, LIMIT)?;
                        let sample = decode(&data)?;
                        cache(&path, &data)?;
                        sample
                    } else {
                        decode(&bytes(&path, LIMIT).map_err(|e| {
                            format!("{rel}: {e}; choose a root or fetch used samples")
                        })?)?
                    };
                total += sample.frames.len();
                if total > 32_000_000 {
                    return Err("sample set exceeds 32M frames".into());
                }
                let id = samples.len();
                samples.push(sample);
                loaded.insert(rel.clone(), id);
                Ok(id)
            })()
            .map_err(|err| format!("{} / {name}: {err}", tr.name))?;
            row.push(Some(id))
        }
        ids.push(row)
    }
    Ok(Prepared {
        score,
        samples,
        ids,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn wav_bytes<T: hound::Sample>(
        channels: u16,
        bits: u16,
        format: SampleFormat,
        values: impl IntoIterator<Item = T>,
    ) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        let spec = hound::WavSpec {
            channels,
            sample_rate: 48000,
            bits_per_sample: bits,
            sample_format: format,
        };
        let mut writer = hound::WavWriter::new(&mut bytes, spec).unwrap();
        for value in values {
            writer.write_sample(value).unwrap();
        }
        writer.finalize().unwrap();
        bytes.into_inner()
    }

    #[test]
    fn sample_formats_preserve_levels_and_stop_at_the_data_boundary() {
        for channels in [1, 2] {
            for bits in [8, 16, 24, 32] {
                let min = -(1i64 << (bits - 1));
                let values = [min as i32, -1, 0, (-min - 1) as i32];
                let mut data = wav_bytes(channels, bits, SampleFormat::Int, values);
                assert!(decode(&data[..data.len() - 1]).is_err());
                data.extend_from_slice(b"JUNK\x04\0\0\0more");
                let actual = decode(&data).unwrap();
                let [a, b, c, d] = values.map(|v| v as f32 / -min as f32);
                let expected = if channels == 1 {
                    vec![[a; 2], [b; 2], [c; 2], [d; 2]]
                } else {
                    vec![[a, b], [c, d]]
                };
                assert_eq!(actual.frames, expected);
            }
            let data = wav_bytes(channels, 32, SampleFormat::Float, [-0f32, -1.75, 2., 1e20]);
            assert!(decode(&data[..data.len() - 1]).is_err());
            let frames = decode(&data).unwrap().frames;
            assert_eq!(frames[0][0].to_bits(), (-0f32).to_bits());
            assert_eq!(frames.last().unwrap()[1], 1e20);
            assert_eq!(frames[1][0], if channels == 1 { -1.75 } else { 2. });
            for bad in [f32::NAN, f32::INFINITY, -f32::INFINITY, -1e21] {
                let data = wav_bytes(channels, 32, SampleFormat::Float, [0., 0., 0., bad]);
                assert_eq!(
                    decode(&data).err().unwrap().to_string(),
                    "invalid sample level"
                );
            }
        }
    }

    #[test]
    fn bank_aliases_share_audio_only_within_the_same_root_and_preparation() {
        let local = tempfile::tempdir().unwrap();
        let cache = tempfile::tempdir().unwrap();
        fs::write(
            local.path().join("strudel.json"),
            r#"{"one":["a.WAV"],"two":["a.WAV"]}"#,
        )
        .unwrap();
        fs::write(cache.path().join("strudel.json"), r#"{"other":["a.WAV"]}"#).unwrap();
        let file = |v: i16| wav_bytes(1, 16, SampleFormat::Int, [v]);
        let path = local.path().join("a.WAV");
        fs::write(&path, file(16384)).unwrap();
        fs::write(cache.path().join("a.WAV"), file(-16384)).unwrap();
        let score =
            Arc::new(crate::compile(r#"length(1);track("A",s("one two other one:7"));"#).unwrap());
        let prepare =
            || load(score.clone(), Some(local.path()), Some(cache.path()), false).unwrap();
        let p = prepare();
        assert_eq!(p.ids[0], [Some(0), Some(0), Some(1), Some(0)]);
        assert_eq!(p.samples[0].frames, [[0.5; 2]]);
        assert_eq!(p.samples[1].frames, [[-0.5; 2]]);
        fs::write(path, file(8192)).unwrap();
        assert_eq!(prepare().samples[0].frames, [[0.25; 2]]);
    }

    #[test]
    fn banks_and_validation() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let dir = root.join("bd");
        fs::create_dir(&dir).unwrap();
        for (name, channels, sample_rate) in [("a.WAV", 1, 44101), ("b.wav", 2, 44100)] {
            let mut w = hound::WavWriter::create(
                dir.join(name),
                hound::WavSpec {
                    channels,
                    sample_rate,
                    bits_per_sample: 16,
                    sample_format: SampleFormat::Int,
                },
            )
            .unwrap();
            w.write_sample(8192i16).unwrap();
            if channels == 2 {
                w.write_sample(-8192i16).unwrap()
            }
            w.finalize().unwrap()
        }
        let score = Arc::new(crate::compile(r#"length(1);track("kit",s("bd bd:3"));"#).unwrap());
        let resolve = || load(score.clone(), Some(root), None, false);
        let p = resolve().unwrap();
        assert_eq!(p.samples[0].rate, 44101);
        assert_eq!(p.samples[0].frames[0], [0.25; 2]);
        assert_eq!(p.samples[1].frames[0], [0.25, -0.25]);
        let json = root.join("strudel.json");
        fs::write(&json, r#"{"_base":"ignored","bd":["bd/b.wav","bd/a.WAV"]}"#).unwrap();
        assert_eq!(resolve().unwrap().samples[0].rate, 44100);
        let other = tempfile::tempdir().unwrap();
        fs::create_dir(root.join("empty")).unwrap();
        fs::create_dir(root.join("hh")).unwrap();
        fs::copy(dir.join("a.WAV"), root.join("hh/h.wav")).unwrap();
        fs::write(
            other.path().join("strudel.json"),
            r#"{"empty":["e.wav"],"missing":["m.wav"],"bd":["missing.wav"]}"#,
        )
        .unwrap();
        let scan = || catalog_in(Some(root), Some(other.path())).unwrap();
        let banks = scan();
        assert_eq!(
            banks.iter().map(|b| b.name.as_str()).collect::<Vec<_>>(),
            ["bd", "empty", "hh", "missing"]
        );
        assert_eq!(banks[0].entries[0].filename, "bd/b.wav");
        assert_eq!(banks[0].expression(1).unwrap(), "s(\"bd:1\")");
        assert_eq!(banks[1].origin, Origin::Local);
        assert!(banks[1].problem.is_some());
        assert_eq!(banks[3].origin, Origin::Cache);
        assert_eq!(
            banks[3].entries[0].unavailable.as_deref(),
            Some("Not downloaded")
        );
        fs::write(
            &json,
            r#"{"bd":["../a.wav","bad.mp3","bd/a.WAV"],"sine":["bd/b.wav"],"bad!":["bd/b.wav"]}"#,
        )
        .unwrap();
        let banks = scan();
        let bd = banks.iter().find(|b| b.name == "bd").unwrap();
        assert!(bd.expression(0).is_none() && bd.expression(1).is_none());
        assert_eq!(bd.expression(2).unwrap(), "s(\"bd:2\")");
        assert!(
            banks
                .iter()
                .filter(|b| matches!(b.name.as_str(), "bad!" | "sine"))
                .all(|b| b.expression(0).is_none())
        );
        fs::write(&json, "invalid").unwrap();
        assert!(catalog_in(Some(root), None).is_err());
        fs::write(&json, r#"{"bd":["bd/b.wav","bd/a.WAV"]}"#).unwrap();
        fs::write(
            other.path().join("strudel.json"),
            r#"{"bd":["missing.wav"]}"#,
        )
        .unwrap();
        assert_eq!(
            load(score.clone(), Some(root), Some(other.path()), false)
                .unwrap()
                .samples[0]
                .rate,
            44100
        );
        fs::write(dir.join("bad.wav"), b"invalid").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(other.path(), root.join("link")).unwrap();
        for path in [
            "../a.wav",
            "/a.wav",
            "link/a.wav",
            "bd/bad.wav",
            "bd/missing.wav",
            "f.mp3",
        ] {
            fs::write(&json, serde_json::json!({"bd":[path]}).to_string()).unwrap();
            assert!(resolve().err().unwrap().contains("kit / bd"));
            assert!(
                scan()
                    .iter()
                    .find(|b| b.name == "bd")
                    .unwrap()
                    .expression(0)
                    .is_none()
            );
        }
    }
}

use crate::Score;
use hound::{SampleFormat, WavReader};
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    io::{Cursor, Write},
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
    let mut r = WavReader::new(Cursor::new(bytes))?;
    validate(&r)?;
    let spec = r.spec();
    let duration = r.duration() as usize;
    let mut frames = Vec::with_capacity(duration);
    let scale = 2f32.powi(1 - spec.bits_per_sample as i32);
    let mut read = || -> Load<f32> {
        let v = match spec.sample_format {
            SampleFormat::Float => r.samples::<f32>().next().ok_or("truncated WAV")??,
            SampleFormat::Int => r.samples::<i32>().next().ok_or("truncated WAV")?? as f32 * scale,
        };
        if !v.is_finite() || v.abs() > 1e20 {
            return Err("invalid sample level".into());
        }
        Ok(v)
    };
    let count = bytes.len();
    if count as u64 > LIMIT {
        return Err("WAV too large".into());
    }
    for _ in 0..duration {
        let l = read()?;
        let right = if spec.channels == 1 { l } else { read()? };
        frames.push([l, right])
    }
    Ok(Sample {
        rate: spec.sample_rate,
        frames,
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
    rel.to_ascii_lowercase().ends_with(".wav")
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
fn local_bank(root: &Path, banks: &Banks, name: &str) -> Load<Option<Vec<String>>> {
    if let Some(list) = banks.get(name) {
        return Ok(Some(list.clone()));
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
        let (map, names) = match scan() {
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
                local_bank(dir, &map, &name)
            } else {
                Ok(map.get(&name).cloned())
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
            local_bank(dir, &read_manifest(dir)?, name)?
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
    let mut ids = vec![];
    let mut seen = HashMap::new();
    let mut banks = HashMap::new();
    let mut total = 0;
    let mut local = None;
    let mut remote = None;
    for tr in &score.tracks {
        let mut row = Vec::with_capacity(tr.events.len());
        for e in &tr.events {
            let name = e.sound.as_ref();
            if synth(name) {
                row.push(None);
                continue;
            }
            let id = (|| -> Load<usize> {
                if !banks.contains_key(name) {
                    let mut files = None;
                    if let Some(dir) = root {
                        if local.is_none() {
                            local = Some(read_manifest(dir)?);
                        }
                        if let Some(list) = local_bank(dir, local.as_ref().unwrap(), name)? {
                            files = Some((dir, list, false))
                        }
                    }
                    if files.is_none() {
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
                                return Err(
                                    "select a sample root or fetch used Dirt samples".into()
                                );
                            })
                        }
                        let list = remote.as_ref().unwrap().get(name).ok_or("bank not found")?;
                        files = Some((dir, list.clone(), download))
                    }
                    banks.insert(name, files.unwrap());
                }
                let (dir, list, allow) = &banks[name];
                if list.is_empty() {
                    return Err("empty bank".into());
                }
                let rel = &list[e.index as usize % list.len()];
                if !wav(rel) {
                    return Err("not WAV".into());
                }
                let key = (*dir, rel.clone());
                if let Some(&id) = seen.get(&key) {
                    return Ok(id);
                }
                let path = checked(dir, rel)?;
                let sample =
                    if !path.exists() && *allow {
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
                seen.insert(key, id);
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

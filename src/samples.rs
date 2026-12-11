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
fn decode(bytes: &[u8]) -> Load<Sample> {
    let mut r = WavReader::new(Cursor::new(bytes))?;
    let spec = r.spec();
    if !matches!(spec.channels, 1 | 2)
        || spec.sample_rate == 0
        || r.duration() == 0
        || r.duration() > 8_000_000
    {
        return Err("expected nonempty mono/stereo WAV up to 8M frames".into());
    }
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
pub fn prepare(score: Arc<Score>, root: Option<&Path>, download: bool) -> Result<Prepared, String> {
    let cache_dir = directories::BaseDirs::new().map(|d| d.cache_dir().join("tidebox").join(REV));
    load(score, root, cache_dir.as_deref(), download)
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
                            let path = checked(dir, "strudel.json")?;
                            local = Some(if path.exists() {
                                manifest(&bytes(&path, 2_000_000)?)?
                            } else {
                                Banks::new()
                            })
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
            assert!(resolve().err().unwrap().contains("kit / bd"))
        }
    }
}

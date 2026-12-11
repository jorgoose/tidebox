use crate::engine::Mix;
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub version: u32,
    pub source: String,
    pub mix: Mix,
    pub master: f32,
}
impl Project {
    pub fn new(source: &str) -> Self {
        Self {
            version: 1,
            source: source.into(),
            mix: Mix::new(),
            master: 0.8,
        }
    }
    fn validate(&self) -> Result<(), String> {
        if self.version != 1 {
            return Err(format!("Unsupported project version {}", self.version));
        }
        if !(0.0..=2.).contains(&self.master)
            || self
                .mix
                .iter()
                .any(|(name, f)| name.trim().is_empty() || !(0.0..=2.).contains(&f.gain))
        {
            return Err("Invalid name or fader outside 0..2".into());
        }
        Ok(())
    }
    pub fn open(path: &Path) -> Result<Self, String> {
        let doc: Self = serde_json::from_slice(&fs::read(path).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        doc.validate()?;
        Ok(doc)
    }
    pub fn save(&self, path: &Path) -> Result<(), String> {
        self.validate()?;
        let tmp = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))
            .map_err(|e| e.to_string())?;
        serde_json::to_writer_pretty(tmp.as_file(), self).map_err(|e| e.to_string())?;
        tmp.as_file().sync_all().map_err(|e| e.to_string())?;
        tmp.persist(path).map_err(|e| e.to_string())?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn draft() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("draft.tide");
        let mut doc = Project::new("track(\"bad");
        doc.mix.entry("A".into()).or_default().solo = true;
        doc.save(&path).unwrap();
        assert_eq!(Project::open(&path).unwrap(), doc);
        let mut bad = doc.clone();
        bad.version = 5;
        assert!(bad.save(&path).is_err());
        assert_eq!(Project::open(&path).unwrap(), doc);
        fs::write(&path, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert!(Project::open(&path).is_err());
    }
}

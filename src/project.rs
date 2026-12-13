use crate::engine::Mix;
use serde::{Deserialize, Serialize};
use std::{collections::HashSet, fs, ops::Range, path::Path};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Region {
    pub name: String,
    /// Zero-based, half-open ruler coordinates, independent of the current draft.
    pub cycles: Range<usize>,
}

impl Region {
    pub fn valid_name(name: &str) -> bool {
        !name.is_empty() && name.trim() == name && !name.contains(char::is_control)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub version: u32,
    pub source: String,
    pub mix: Mix,
    pub master: f32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub regions: Vec<Region>,
}
impl Project {
    pub fn new(source: &str) -> Self {
        Self {
            version: 1,
            source: source.into(),
            mix: Mix::new(),
            master: 0.8,
            regions: Vec::new(),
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
        for fader in self.mix.values() {
            if !fader.fx.valid() {
                return Err("Invalid effect setting or automation curve".into());
            }
            for (points, max) in [(&fader.gain_curve, 2.), (&fader.pan_curve, 1.)] {
                if points
                    .iter()
                    .any(|p| p.beat > 4096 || !(0.0..=max).contains(&p.value))
                    || points.windows(2).any(|p| p[0].beat >= p[1].beat)
                {
                    return Err("Invalid automation value or beat order".into());
                }
            }
        }
        // A draft can be unfinished or shorter than its saved regions.
        let mut names = HashSet::new();
        for region in &self.regions {
            if !Region::valid_name(&region.name) || !names.insert(&region.name) {
                return Err("Region names must be nonempty, single-line and unique".into());
            }
            if region.cycles.is_empty() || region.cycles.end > 1024 {
                return Err("Region outside cycles 1–1024".into());
            }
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
    fn regions_round_trip_in_legacy_and_unfinished_projects() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("project.tide");
        fs::write(&path, r#"{"version":1,"source":"","mix":{},"master":0.8}"#).unwrap();
        let mut doc = Project::open(&path).unwrap();
        assert!(doc.regions.is_empty());
        doc.regions.push(Region {
            name: "Outro".into(),
            cycles: 1023..1024,
        });
        doc.save(&path).unwrap();
        assert_eq!(Project::open(&path).unwrap(), doc);
        for (name, cycles) in [(" ", 0..1), ("Outro", 1..2), ("A", 3..3), ("B", 4..1025)] {
            doc.regions.push(Region {
                name: name.into(),
                cycles,
            });
            assert!(doc.save(&path).is_err());
            doc.regions.pop();
        }
        assert_eq!(Project::open(&path).unwrap(), doc);
    }
    #[test]
    fn old_faders_are_neutral_and_invalid_curves_cannot_overwrite_a_project() {
        use crate::engine::Point;
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("mix.tide");
        fs::write(&path, r#"{"version":1,"source":"","master":1,"mix":{"A":{"gain":0.5,"solo":false,"mute":false}}}"#).unwrap();
        let mut doc = Project::open(&path).unwrap();
        let f = doc.mix.get_mut("A").unwrap();
        assert!(f.gain_curve.is_empty() && f.pan_curve.is_empty());
        assert!(f.fx.is_empty());
        f.gain_curve.push(Point {
            beat: 4096,
            value: 2.,
        });
        f.pan_curve.push(Point {
            beat: 4,
            value: 0.5,
        });
        doc.save(&path).unwrap();
        for (beat, value) in [(0, 0.), (4, 1.), (4097, 1.), (5, 1.01), (5, -0.1)] {
            let mut bad = doc.clone();
            bad.mix
                .get_mut("A")
                .unwrap()
                .pan_curve
                .push(Point { beat, value });
            assert!(bad.save(&path).is_err());
        }
        assert_eq!(Project::open(&path).unwrap(), doc);
    }

    #[test]
    fn rack_round_trip_and_invalid_settings() {
        use crate::{
            effects::{Effect, Param},
            engine::Point,
        };
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("fx.tide");
        let mut doc = Project::new("");
        let fx = &mut doc.mix.entry("Lead".into()).or_default().fx;
        fx.enabled.insert(Effect::Delay);
        fx.values.insert(Param::Division, 2.);
        fx.values.insert(Param::Low, -3.);
        fx.curves.insert(
            Param::DelayMix,
            vec![
                Point {
                    beat: 0,
                    value: 0.1,
                },
                Point {
                    beat: 16,
                    value: 0.8,
                },
            ],
        );
        doc.save(&path).unwrap();
        for (p, value) in [
            (Param::Feedback, 1.),
            (Param::Division, 1.5),
            (Param::Ratio, 0.),
        ] {
            let mut bad = doc.clone();
            bad.mix.get_mut("Lead").unwrap().fx.values.insert(p, value);
            assert!(bad.save(&path).is_err());
        }
        let mut bad = doc.clone();
        bad.mix
            .get_mut("Lead")
            .unwrap()
            .fx
            .curves
            .get_mut(&Param::DelayMix)
            .unwrap()
            .reverse();
        assert!(bad.save(&path).is_err());
        assert_eq!(Project::open(&path).unwrap(), doc);
    }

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

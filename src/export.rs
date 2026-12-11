use crate::{
    Score,
    engine::{Mix, Renderer},
    samples,
};
use hound::{SampleFormat, WavSpec, WavWriter};
use std::{
    fs::{self, File},
    io::BufWriter,
    path::{Path, PathBuf},
    sync::Arc,
};
const RATE: u32 = 48000;
pub struct Snapshot {
    pub score: Arc<Score>,
    pub root: Option<PathBuf>,
    pub mix: Mix,
    pub master: f32,
    pub name: String,
}
fn slug(name: &str) -> String {
    name.chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect()
}
impl Snapshot {
    fn folder_name(&self) -> String {
        format!("{}-render", slug(&self.name))
    }

    pub fn next_destination(&self, parent: &Path) -> PathBuf {
        let base = self.folder_name();
        let mut dir = parent.join(&base);
        let mut take = 2;
        while dir.symlink_metadata().is_ok() {
            dir = parent.join(format!("{base}-{take}"));
            take += 1;
        }
        dir
    }

    pub fn bounce(
        self,
        parent: &Path,
        stems: bool,
        progress: impl FnMut(u32),
    ) -> Result<PathBuf, String> {
        let dir = parent.join(self.folder_name());
        self.bounce_to(dir, stems, progress)
    }

    /// Render to the exact directory confirmed by the musician. A concurrent
    /// export claiming the same name must fail rather than redirect or overwrite.
    pub fn bounce_to(
        self,
        dir: PathBuf,
        stems: bool,
        mut progress: impl FnMut(u32),
    ) -> Result<PathBuf, String> {
        let total = self.score.frames(RATE);
        if total > (u32::MAX as u64 - 128) / 8 {
            return Err(
                "Arrangement exceeds WAV's 4 GiB limit; shorten it or increase tempo".into(),
            );
        }
        let mut names = vec!["mix.wav".to_owned()];
        if stems {
            for (i, tr) in self.score.tracks.iter().enumerate() {
                names.push(format!("{:02}-{}.wav", i + 1, slug(&tr.name)))
            }
        }
        let mut renderer = Renderer::new(
            samples::prepare(self.score, self.root.as_deref(), false)?,
            RATE,
            &self.mix,
            self.master,
        );
        fs::create_dir(&dir).map_err(|e| {
            format!(
                "{}: {e}; choose an unused render destination",
                dir.display()
            )
        })?;
        let spec = WavSpec {
            channels: 2,
            sample_rate: RATE,
            bits_per_sample: 32,
            sample_format: SampleFormat::Float,
        };
        let mut created = vec![];
        let write = (|| -> Result<(), hound::Error> {
            let mut writers = vec![];
            for name in names {
                let path = dir.join(name);
                let f = File::create_new(&path)?;
                created.push(path);
                writers.push(WavWriter::new(BufWriter::with_capacity(65536, f), spec)?)
            }
            let mut done = 0;
            let mut percent = 0;
            while done < total {
                let block = (total - done).min(1024);
                for _ in 0..block {
                    let master = renderer.render();
                    for (w, pair) in writers
                        .iter_mut()
                        .zip(std::iter::once(&master).chain(&renderer.parts))
                    {
                        w.write_sample(pair[0])?;
                        w.write_sample(pair[1])?
                    }
                }
                done += block;
                let next = (done * 100 / total) as u32;
                if next != percent {
                    percent = next;
                    progress(percent)
                }
            }
            let mut result = Ok(());
            for writer in writers {
                if let Err(e) = writer.finalize() {
                    result = Err(e)
                }
            }
            result
        })();
        if let Err(e) = write {
            for path in created {
                let _ = fs::remove_file(path);
            }
            let _ = fs::remove_dir(&dir);
            return Err(format!("Failed to write {}: {e}", dir.display()));
        }
        Ok(dir)
    }
}

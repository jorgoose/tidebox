use super::*;
use std::{
    fs::{self, File, TryLockError},
    io,
    path::Path,
    thread::JoinHandle,
    time::{Instant, SystemTime},
};

struct Session {
    dir: PathBuf,
    _lock: File,
}
impl Session {
    fn lock(dir: PathBuf, create: bool) -> io::Result<Option<Self>> {
        let path = dir.join("session.lock");
        if !create && !regular(&path) {
            return Ok(None);
        }
        let lock = File::options()
            .read(true)
            .write(true)
            .create_new(create)
            .open(path)?;
        match lock.try_lock() {
            Ok(()) => Ok(Some(Self { dir, _lock: lock })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }
    fn clear(&self) -> io::Result<()> {
        for name in ["draft.tide", "origin.txt"] {
            if let Err(e) = fs::remove_file(self.dir.join(name))
                && e.kind() != io::ErrorKind::NotFound
            {
                return Err(e);
            }
        }
        Ok(())
    }
    fn remove_empty(self) {
        if self.dir.join("draft.tide").symlink_metadata().is_ok() {
            return;
        }
        let _ = fs::remove_file(self.dir.join("session.lock"));
        let _ = fs::remove_dir(self.dir);
    }
    fn save(&self, doc: &Project, origin: Option<PathBuf>) -> Result<(), String> {
        doc.save(&self.dir.join("draft.tide"))?;
        let path = self.dir.join("origin.txt");
        if let Some(origin) = origin {
            use std::io::Write;
            let mut tmp = tempfile::NamedTempFile::new_in(&self.dir).map_err(|e| e.to_string())?;
            write!(tmp, "{}", origin.display()).map_err(|e| e.to_string())?;
            tmp.persist(path).map_err(|e| e.to_string())?;
        } else if regular(&path) {
            fs::remove_file(path).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}
fn regular(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file())
}
struct Candidate {
    session: Session,
    modified: SystemTime,
    origin: String,
    doc: Result<Project, String>,
}
enum Command {
    Write(Project, Option<PathBuf>),
    Clear,
}
struct Writer {
    tx: Sender<(Command, egui::Context)>,
    result: Receiver<Result<(), String>>,
    thread: Option<JoinHandle<()>>,
    outstanding: usize,
}
impl Writer {
    fn start(session: Session) -> Self {
        let (tx, rx) = mpsc::channel::<(Command, egui::Context)>();
        let (done, result) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            for (cmd, ctx) in rx {
                let res = match cmd {
                    Command::Write(doc, origin) => session.save(&doc, origin),
                    Command::Clear => session.clear().map_err(|e| e.to_string()),
                };
                let _ = done.send(res);
                ctx.request_repaint();
            }
            session.remove_empty();
        });
        Self {
            tx,
            result,
            thread: Some(thread),
            outstanding: 0,
        }
    }
    fn send(&mut self, cmd: Command, ctx: &egui::Context) {
        if self.tx.send((cmd, ctx.clone())).is_ok() {
            self.outstanding += 1;
        }
    }
}
impl Drop for Writer {
    fn drop(&mut self) {
        let (dummy, _) = mpsc::channel();
        drop(std::mem::replace(&mut self.tx, dummy));
        let _ = self.thread.take().unwrap().join();
    }
}
pub(super) struct Recovery {
    writer: Writer,
    candidates: Vec<Candidate>,
    due: Option<(Instant, Instant)>,
}
impl Recovery {
    pub(super) fn open(base: &Path) -> Result<Self, String> {
        Self::scan(base).map_err(|e| format!("{}: {e}", base.display()))
    }
    fn scan(base: &Path) -> io::Result<Self> {
        fs::create_dir_all(base)?;
        let mut candidates = Vec::new();
        for item in fs::read_dir(base)? {
            let item = item?;
            if !item.file_name().to_string_lossy().starts_with("session-")
                || !item.file_type()?.is_dir()
            {
                continue;
            }
            let path = item.path().join("draft.tide");
            if !regular(&path) {
                continue;
            }
            let Some(session) = Session::lock(item.path(), false).or_else(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    Ok(None)
                } else {
                    Err(e)
                }
            })?
            else {
                continue;
            };
            if !regular(&path) {
                continue;
            }
            let modified = path.metadata()?.modified()?;
            let label = session.dir.join("origin.txt");
            let origin = regular(&label)
                .then(|| fs::read_to_string(label).ok())
                .flatten()
                .unwrap_or_else(|| "Untitled".into());
            candidates.push(Candidate {
                session,
                modified,
                origin,
                doc: Project::open(&path),
            });
        }
        candidates.sort_by_key(|c| c.modified);
        let dir = tempfile::Builder::new()
            .prefix("session-")
            .tempdir_in(base)?
            .keep();
        let session =
            Session::lock(dir, true)?.ok_or_else(|| io::Error::other("Session already locked"))?;
        Ok(Self {
            writer: Writer::start(session),
            candidates,
            due: None,
        })
    }
    pub(super) fn later(&mut self) {
        self.candidates.pop();
    }
    pub(super) fn offering(&self) -> bool {
        !self.candidates.is_empty()
    }
    pub(super) fn changed(&mut self, now: Instant) {
        let limit = self
            .due
            .map_or(now + Duration::from_secs(5), |(_, limit)| limit);
        self.due = Some(((now + Duration::from_secs(1)).min(limit), limit));
    }
    pub(super) fn clear(&mut self, ctx: &egui::Context) {
        self.due = None;
        self.writer.send(Command::Clear, ctx);
    }
    pub(super) fn tick(
        &mut self,
        ctx: &egui::Context,
        doc: &Project,
        path: &Option<PathBuf>,
        now: Instant,
        error: &mut Option<String>,
    ) {
        while let Ok(result) = self.writer.result.try_recv() {
            self.writer.outstanding -= 1;
            *error = result.err();
        }
        if let Some((due, _)) = self.due
            && self.writer.outstanding == 0
        {
            if now >= due {
                self.writer
                    .send(Command::Write(doc.clone(), path.clone()), ctx);
                self.due = None;
            } else {
                ctx.request_repaint_after(due - now);
            }
        }
    }
}
impl Studio {
    pub fn with_recovery(ctx: &egui::Context) -> Self {
        let mut app = Self::new(ctx);
        match directories::BaseDirs::new()
            .ok_or_else(|| "No local data folder".to_string())
            .and_then(|d| Recovery::open(&d.data_local_dir().join("tidebox/recovery")))
        {
            Ok(r) => app.recovery = Some(r),
            Err(e) => app.recovery_error = Some(e),
        }
        app
    }
    pub(super) fn recovery_dialog(&mut self, ctx: &egui::Context) {
        let Some(r) = &mut self.recovery else { return };
        let Some(c) = r.candidates.last() else { return };
        let mut recover = false;
        let mut discard = false;
        let mut later = false;
        modal(ctx, "recover", |ui| {
            let p = palette(ui.visuals().dark_mode);
            ui.set_width(470.);
            ui.heading("Recover unsaved work?");
            ui.add(egui::Label::new(&c.origin).truncate())
                .on_hover_text(&c.origin);
            let age = c.modified.elapsed().unwrap_or_default().as_secs();
            ui.weak(format!(
                "Last snapshot: {} h {} min {} s ago",
                age / 3600,
                age / 60 % 60,
                age % 60
            ));
            if let Err(e) = &c.doc {
                egui::ScrollArea::vertical()
                    .max_height(140.)
                    .show(ui, |ui| {
                        ui.colored_label(
                            p.danger,
                            format!("{}: {e}", c.session.dir.join("draft.tide").display()),
                        );
                    });
            } else {
                ui.label("Recover opens a stopped, untitled copy. Discard deletes only this backup. Later keeps it for the next launch.");
            }
            footer(ui, |ui| {
                if c.doc.is_ok() {
                    recover = ui.add(primary(p, "Recover")).clicked();
                    discard = ui
                        .button(egui::RichText::new("Discard").color(p.danger))
                        .clicked();
                }
                later = ui.button("Later").clicked();
            });
        });
        if recover || discard || later {
            let c = r.candidates.pop().unwrap();
            if recover {
                r.writer = Writer::start(c.session);
                r.candidates.clear();
                self.load_document(c.doc.unwrap(), None);
                self.dirty = true;
                self.message = "Recovered unsaved copy".into();
            } else if discard {
                if let Err(e) = c.session.clear() {
                    self.recovery_error = Some(e.to_string());
                }
                c.session.remove_empty();
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interrupted_and_serialized_clear() {
        let base = tempfile::tempdir().unwrap();
        let ctx = egui::Context::default();
        let mut doc = Project::new("track(\"unfinished");
        doc.master = 0.31;
        doc.regions.push(tidebox::project::Region {
            name: "Break".into(),
            cycles: 4..8,
        });
        let lead = doc.mix.entry("Lead".into()).or_default();
        lead.solo = true;
        lead.fx.enabled.insert(tidebox::effects::Effect::Reverb);
        lead.fx.values.insert(tidebox::effects::Param::Decay, 3.);
        lead.gain_curve.push(tidebox::engine::Point {
            beat: 5,
            value: 0.25,
        });
        let score = tidebox::compile(r#"track("Lead", note("c4"));"#).unwrap();
        doc.scenes.slots[2] = Some(tidebox::project::Scene::capture(
            "Room".into(),
            &score.tracks,
            &doc.mix,
        ));
        let origin = Some(base.path().join("original.tide"));
        for path in [origin.clone(), None] {
            let mut r = Recovery::open(base.path()).unwrap();
            let now = Instant::now();
            for i in 0..10 {
                r.changed(now + Duration::from_millis(i * 500));
            }
            assert_eq!(r.due.unwrap().0, now + Duration::from_secs(5));
            r.tick(&ctx, &doc, &path, now + Duration::from_secs(5), &mut None);
            assert!(!Recovery::open(base.path()).unwrap().offering());
            drop(r);
            let later = Recovery::open(base.path()).unwrap();
            assert_eq!(later.candidates[0].doc.as_ref().unwrap(), &doc);
            assert!(!Recovery::open(base.path()).unwrap().offering());
            drop(later);
            let mut r = Recovery::open(base.path()).unwrap();
            let c = r.candidates.pop().unwrap();
            assert_eq!(
                c.origin,
                path.as_ref()
                    .map_or("Untitled".to_string(), |p| p.display().to_string())
            );
            r.writer = Writer::start(c.session);
            r.changed(now);
            r.tick(&ctx, &doc, &None, now + Duration::from_secs(2), &mut None);
            r.clear(&ctx);
            drop(r);
            assert!(!Recovery::open(base.path()).unwrap().offering());
        }
        assert!(!origin.unwrap().exists());
    }
    #[test]
    fn corrupt_is_not_destroyed() {
        let base = tempfile::tempdir().unwrap();
        let dir = base.path().join("session-test");
        fs::create_dir(&dir).unwrap();
        File::create(dir.join("session.lock")).unwrap();
        fs::write(dir.join("draft.tide"), "bad").unwrap();
        for _ in 0..2 {
            let r = Recovery::open(base.path()).unwrap();
            assert!(r.candidates[0].doc.is_err());
        }
    }
}

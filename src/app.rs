mod view;
use eframe::egui::{self, Color32, Key, KeyboardShortcut, Modifiers, Panel, Ui, ViewportCommand};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
    time::Duration,
};
use tidebox::export::Snapshot;
use tidebox::{
    Score,
    audio::Audio,
    compile,
    engine::{Controls, Renderer},
    project::Project,
    samples,
};
const fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}
const BG: Color32 = rgb(23, 27, 34);
const TEAL: Color32 = rgb(86, 217, 193);
const GOLD: Color32 = rgb(245, 188, 99);
const RED: Color32 = rgb(255, 128, 126);
const EXAMPLES: [(&str, &str); 4] = [
    ("Prism", include_str!("../examples/prism.rhai")),
    ("Halo", include_str!("../examples/halo.rhai")),
    ("Interlock", include_str!("../examples/interlock.rhai")),
    (
        "Footprints · samples",
        include_str!("../examples/samples.rhai"),
    ),
];
#[derive(Clone, Copy)]
enum Replace {
    New,
    Example(usize),
    Open,
    Close,
}
enum Job {
    Play(u32, usize),
    Inspect,
    Fetch,
    Preview,
}
enum Reply {
    Ready(u64, u64, Result<Box<Renderer>, String>),
    Banks(u64, Result<Vec<String>, String>),
    Fetched(u64, Result<(), String>),
    Preview(u64, Result<Snapshot, String>),
    Progress(u32),
    Exported(Result<PathBuf, String>),
}
type Playing = (u64, Arc<Controls>);
pub struct Studio {
    doc: Project,
    path: Option<PathBuf>,
    dirty: bool,
    confirm: Option<Replace>,
    closing: bool,
    root: Option<PathBuf>,
    score: Arc<Score>,
    draft: u64,
    live_draft: Option<u64>,
    generation: u64,
    requested: Option<u64>,
    running: bool,
    preparing: bool,
    live: Option<Playing>,
    queued: Option<Playing>,
    audio: Option<Audio>,
    retry: bool,
    tx: Sender<Reply>,
    rx: Receiver<Reply>,
    error: Option<String>,
    message: String,
    help: bool,
    banks: Option<Vec<String>>,
    preview: Option<Snapshot>,
    destination: Option<PathBuf>,
    progress: Option<u32>,
    stems: bool,
    export_status: Option<Result<PathBuf, String>>,
    zoom: f32,
}
impl Studio {
    pub fn new(ctx: &egui::Context) -> Self {
        let mut visuals = egui::Visuals::dark();
        visuals.panel_fill = BG;
        visuals.extreme_bg_color = rgb(16, 20, 26);
        visuals.selection.bg_fill = rgb(36, 107, 104);
        visuals.override_text_color = Some(rgb(211, 221, 230));
        ctx.set_visuals(visuals);
        ctx.style_mut_of(ctx.theme(), |s| {
            s.text_styles
                .insert(egui::TextStyle::Monospace, egui::FontId::monospace(15.));
            s.spacing.item_spacing = egui::vec2(8., 6.);
            s.spacing.slider_width = 110.;
        });
        let (tx, rx) = mpsc::channel();
        let doc = Project::new(EXAMPLES[0].1);
        let score = Arc::new(compile(&doc.source).expect("bundled Prism"));
        Self {
            doc,
            score,
            path: None,
            dirty: false,
            confirm: None,
            closing: false,
            root: None,
            draft: 1,
            live_draft: None,
            generation: 0,
            requested: None,
            running: false,
            preparing: false,
            live: None,
            queued: None,
            audio: None,
            retry: false,
            tx,
            rx,
            error: None,
            message: "Ready  /  Prism".into(),
            help: false,
            banks: None,
            preview: None,
            destination: None,
            progress: None,
            stems: true,
            export_status: None,
            zoom: 1.,
        }
    }
    fn name(&self) -> &str {
        self.path
            .as_ref()
            .and_then(|p| p.file_stem()?.to_str())
            .unwrap_or("Untitled")
    }
    fn playhead(&self) -> f32 {
        if !self.running {
            return 0.;
        }
        self.audio.as_ref().map_or(0., |a| {
            (a.position() as f64 * self.score.bpm / (240. * a.rate as f64)) as f32
        })
    }
    fn stop(&mut self) {
        self.generation += 1;
        self.requested = None;
        self.preparing = false;
        self.running = false;
        self.live = None;
        self.queued = None;
        self.live_draft = None;
        if let Some(a) = &mut self.audio {
            a.stop()
        }
        self.message = "Stopped".into()
    }
    fn device_error(&mut self, e: String) {
        self.stop();
        self.audio = None;
        self.retry = true;
        self.error = Some(format!("Audio: {e}. Retry or export offline."))
    }
    fn play(&mut self, ctx: &egui::Context) {
        if self.live_draft == Some(self.draft) || self.requested == Some(self.draft) {
            return;
        }
        self.play_from(ctx, 0)
    }
    fn audition(&mut self, ctx: &egui::Context, cycle: usize) {
        if self.running {
            if let Some(audio) = &self.audio {
                audio.seek(cycle)
            }
        } else {
            self.play_from(ctx, cycle)
        }
    }
    fn play_from(&mut self, ctx: &egui::Context, cycle: usize) {
        if self.audio.is_none() {
            match Audio::open() {
                Ok(a) => self.audio = Some(a),
                Err(e) => {
                    self.device_error(e);
                    return;
                }
            }
        }
        self.retry = false;
        self.generation += 1;
        self.queued = None;
        self.requested = Some(self.draft);
        self.preparing = true;
        let audio = self.audio.as_mut().unwrap();
        audio.request(self.generation);
        let rate = audio.rate;
        self.job(ctx, Job::Play(rate, cycle))
    }
    fn job(&mut self, ctx: &egui::Context, job: Job) {
        self.error = None;
        let ctx = ctx.clone();
        let tx = self.tx.clone();
        let doc = self.doc.clone();
        let root = self.root.clone();
        let g = self.generation;
        let rev = self.draft;
        let name = self.name().to_owned();
        self.message = match job {
            Job::Play(..) => "Preparing audio",
            Job::Inspect => "Reading sample names",
            Job::Fetch => "Fetching referenced WAVs",
            Job::Preview => "Reading arrangement",
        }
        .into();
        std::thread::spawn(move || {
            let score = compile(&doc.source).map(Arc::new);
            let reply = match job {
                Job::Play(rate, cycle) => Reply::Ready(
                    g,
                    rev,
                    score
                        .and_then(|s| samples::prepare(s, root.as_deref(), false))
                        .map(|p| {
                            let start = cycle.min(p.score.cycles as usize - 1);
                            let mut renderer =
                                Box::new(Renderer::new(p, rate, &doc.mix, doc.master));
                            if start != 0 {
                                renderer.seek_cycle(start as u64);
                            }
                            renderer
                        }),
                ),
                Job::Inspect => Reply::Banks(
                    rev,
                    score.map(|s| {
                        samples::required(&s)
                            .into_iter()
                            .map(str::to_owned)
                            .collect()
                    }),
                ),
                Job::Fetch => Reply::Fetched(
                    rev,
                    score
                        .and_then(|s| samples::prepare(s, root.as_deref(), true))
                        .map(|_| ()),
                ),
                Job::Preview => Reply::Preview(
                    rev,
                    score.map(|score| Snapshot {
                        score,
                        root,
                        mix: doc.mix,
                        master: doc.master,
                        name,
                    }),
                ),
            };
            let _ = tx.send(reply);
            ctx.request_repaint();
        });
    }
    fn poll(&mut self) {
        if self.audio.as_ref().is_some_and(Audio::lost) {
            self.device_error("Output device lost".into())
        }
        while let Ok(reply) = self.rx.try_recv() {
            match reply {
                Reply::Ready(g, rev, res) if g == self.generation => {
                    self.preparing = false;
                    if rev != self.draft {
                        self.requested = None;
                        continue;
                    }
                    match res {
                        Ok(r) => {
                            r.controls.update(&self.doc.mix, self.doc.master);
                            self.queued = Some((g, r.controls.clone()));
                            self.audio.as_mut().unwrap().submit(g, r);
                            self.message = "Queued for the next cycle".into()
                        }
                        Err(e) => {
                            self.error = Some(e);
                            self.requested = None
                        }
                    }
                }
                Reply::Banks(rev, res) if rev == self.draft => match res {
                    Ok(names) => {
                        self.banks = Some(names);
                        self.message.clear()
                    }
                    Err(e) => self.error = Some(e),
                },
                Reply::Fetched(rev, res) if rev == self.draft => match res {
                    Ok(()) => self.message = "Samples ready  /  Ctrl+Enter to play".into(),
                    Err(e) => self.error = Some(e),
                },
                Reply::Progress(p) => self.progress = Some(p),
                Reply::Exported(result) => {
                    self.progress = None;
                    self.export_status = Some(result);
                }
                Reply::Preview(rev, res) if rev == self.draft => match res {
                    Ok(score) => {
                        self.destination = self
                            .destination
                            .as_deref()
                            .and_then(|dir| dir.parent())
                            .map(|parent| score.next_destination(parent));
                        self.export_status = None;
                        self.preview = Some(score);
                        self.message.clear()
                    }
                    Err(e) => self.error = Some(e),
                },
                _ => (),
            }
        }
        if let Some(a) = &mut self.audio {
            a.poll();
            if let Some((g, c)) = &self.queued
                && *g == a.active()
            {
                self.score = c.score.clone();
                self.live = self.queued.take();
                self.live_draft = self.requested.take();
                self.running = true;
                self.message = "Playing  /  edits land on the next cycle".into()
            }
        }
    }
    fn save(&mut self, as_new: bool) -> bool {
        let path = if as_new || self.path.is_none() {
            rfd::FileDialog::new()
                .add_filter("Tidebox", &["tide"])
                .set_file_name(format!("{}.tide", self.name()))
                .save_file()
        } else {
            self.path.clone()
        };
        let Some(path) = path else { return false };
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("tide"))
        {
            self.error = Some("Choose a filename ending in .tide".into());
            return false;
        }
        match self.doc.save(&path) {
            Ok(()) => {
                self.path = Some(path);
                self.dirty = false;
                self.message = "Saved".into();
                true
            }
            Err(e) => {
                self.error = Some(format!("Save failed: {e}"));
                false
            }
        }
    }
    fn replace(&mut self, action: Replace, ctx: &egui::Context) {
        if self.dirty {
            self.confirm = Some(action)
        } else {
            self.proceed(action, ctx)
        }
    }
    fn proceed(&mut self, action: Replace, ctx: &egui::Context) {
        let (doc, path) = match action {
            Replace::New => (Project::new(""), None),
            Replace::Example(i) => (Project::new(EXAMPLES[i].1), None),
            Replace::Open => {
                let Some(p) = rfd::FileDialog::new()
                    .add_filter("Tidebox", &["tide"])
                    .pick_file()
                else {
                    return;
                };
                match Project::open(&p) {
                    Ok(doc) => (doc, Some(p)),
                    Err(e) => {
                        self.error = Some(format!("Open failed: {e}"));
                        return;
                    }
                }
            }
            Replace::Close => {
                self.closing = true;
                ctx.send_viewport_cmd(ViewportCommand::Close);
                return;
            }
        };
        self.stop();
        self.doc = doc;
        self.path = path;
        self.dirty = false;
        self.draft += 1;
        self.error = None;
        self.banks = None;
        self.preview = None;
        self.zoom = 1.;
        self.score = Arc::new(compile(&self.doc.source).unwrap_or_else(|e| {
            if !self.doc.source.is_empty() {
                self.error = Some(e)
            }
            Score {
                cycles: 4,
                bpm: 120.,
                tracks: vec![],
            }
        }));
    }
    fn top(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal_centered(|ui| {
            ui.colored_label(TEAL, egui::RichText::new("TIDEBOX").strong().size(16.));
            ui.menu_button("File", |ui| {
                for (label, action) in [("New", Replace::New), ("Open…", Replace::Open)] {
                    if ui.button(label).clicked() {
                        ui.close();
                        self.replace(action, &ctx)
                    }
                }
                for (label, as_new) in [("Save", false), ("Save As…", true)] {
                    if ui.button(label).clicked() {
                        ui.close();
                        self.save(as_new);
                    }
                }
            });
            ui.menu_button("Examples", |ui| {
                for (i, (name, _)) in EXAMPLES.iter().enumerate() {
                    if ui.button(*name).clicked() {
                        ui.close();
                        self.replace(Replace::Example(i), &ctx)
                    }
                }
            });
            ui.add_sized(
                [105., 22.],
                egui::Label::new(format!(
                    "{}{}",
                    if self.dirty { "* " } else { "" },
                    self.name()
                ))
                .truncate(),
            );
            ui.separator();
            let label = if self.retry {
                "Retry"
            } else if self.running {
                "Apply"
            } else {
                "Play"
            };
            if ui
                .add(egui::Button::new(egui::RichText::new(label).strong().color(BG)).fill(TEAL))
                .clicked()
            {
                self.play(&ctx)
            }
            if ui.button("Stop").clicked() {
                self.stop()
            }
            let (state, tint) = if self.queued.is_some() {
                ("Queued", GOLD)
            } else if self.preparing {
                ("Loading", GOLD)
            } else if self.running {
                ("Playing", TEAL)
            } else {
                ("Stopped", Color32::GRAY)
            };
            ui.colored_label(tint, state);
            ui.separator();
            let p = self.playhead();
            ui.monospace(format!(
                "{:.1} BPM   {:02}.{}",
                self.score.bpm,
                1 + p as usize,
                1 + (p.fract() * 4.) as usize
            ));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if let Some(p) = self.progress {
                    ui.colored_label(GOLD, format!("Export {p}%"));
                } else if ui.button("Export").clicked() {
                    self.job(&ctx, Job::Preview)
                }
                if ui.button("Samples").clicked() {
                    self.job(&ctx, Job::Inspect)
                }
            });
        });
    }
    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(snapshot) = &self.preview {
            let mut render = false;
            let mut cancel = false;
            egui::Modal::new(egui::Id::unique("export")).show(ctx, |ui| {
                ui.set_width(420.);
                ui.heading("Export current draft");
                if self.running && self.live_draft != Some(self.draft) {
                    ui.colored_label(GOLD, "Draft differs from playback");
                }
                ui.label(format!(
                    "{} cycles  /  {:.2} s  /  48 kHz stereo float",
                    snapshot.score.cycles,
                    snapshot.score.frames(48000) as f64 / 48000.
                ));
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(140.)
                    .show(ui, |ui| {
                        for track in &snapshot.score.tracks {
                            ui.label(&track.name);
                        }
                    });
                ui.checkbox(&mut self.stems, "Include stems");
                ui.separator();
                if ui.button("Choose parent folder…").clicked()
                    && let Some(parent) = rfd::FileDialog::new().pick_folder()
                {
                    self.destination = Some(snapshot.next_destination(&parent));
                }
                if let Some(dir) = &self.destination {
                    ui.label(format!("New folder: {}", dir.display()));
                }
                ui.horizontal(|ui| {
                    render = ui
                        .add_enabled(self.destination.is_some(), egui::Button::new("Render"))
                        .clicked();
                    cancel = ui.button("Cancel").clicked();
                });
            });
            if render {
                let snapshot = self.preview.take().unwrap();
                let dir = self.destination.clone().unwrap();
                let stems = self.stems;
                self.progress = Some(0);
                let tx = self.tx.clone();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let result = snapshot.bounce_to(dir, stems, |p| {
                        let _ = tx.send(Reply::Progress(p));
                        ctx.request_repaint();
                    });
                    let _ = tx.send(Reply::Exported(result));
                    ctx.request_repaint();
                });
            } else if cancel {
                self.preview = None;
            }
        }
        if let Some(status) = &self.export_status {
            let mut open = true;
            egui::Window::new("Export result")
                .open(&mut open)
                .show(ctx, |ui| {
                    match status {
                        Ok(path) => {
                            ui.colored_label(TEAL, format!("Written to {}", path.display()))
                        }
                        Err(e) => ui.colored_label(RED, e),
                    };
                });
            if !open {
                self.export_status = None
            }
        }
        if let Some(action) = self.confirm {
            egui::Modal::new(egui::Id::unique("save?")).show(ctx, |ui| {
                ui.heading("Save changes?");
                ui.label(self.name());
                ui.horizontal(|ui| {
                    if ui.button("Save").clicked() {
                        self.confirm = None;
                        if self.save(false) {
                            self.proceed(action, ctx)
                        }
                    }
                    if ui.button("Discard").clicked() {
                        self.confirm = None;
                        self.proceed(action, ctx)
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm = None
                    }
                });
            });
        }
        if let Some(names) = &self.banks {
            let summary = names.join(", ");
            egui::Modal::new(egui::Id::unique("samples")).show(ctx, |ui| {
                ui.set_max_width(480.);
                ui.heading("Sample banks");
                ui.label(format!(
                    "Needed: {}",
                    if summary.is_empty() {
                        "synths only"
                    } else {
                        &summary
                    }
                ));
                ui.label(
                    self.root
                        .as_ref()
                        .map_or("No local root".into(), |p| p.display().to_string()),
                );
                if ui.button("Choose local root…").clicked()
                    && let Some(p) = rfd::FileDialog::new().pick_folder()
                {
                    self.root = Some(p);
                    self.draft += 1;
                    self.banks = None
                }
                ui.separator();
                ui.label(format!("{}{}", samples::ORIGIN, samples::REV));
                ui.hyperlink_to(
                    "Dirt-Samples · check rights before using",
                    format!(
                        "https://github.com/tidalcycles/Dirt-Samples/tree/{}",
                        samples::REV
                    ),
                );
                if ui
                    .add_enabled(
                        !summary.is_empty(),
                        egui::Button::new("Fetch used Dirt samples"),
                    )
                    .clicked()
                {
                    self.banks = None;
                    self.job(ctx, Job::Fetch)
                }
                if ui.button("Close").clicked() {
                    self.banks = None
                }
            });
        }
        egui::Window::new("Pattern reference")
            .open(&mut self.help)
            .show(ctx, |ui| {
                ui.label("Four beats per cycle · 20–400 BPM · 1–1024 cycles");
                ui.monospace(
                    r#"setcpm(30); length(4);
let p = n("0 2 -1").scale("C3:minor");
track("Part", arrange([2,p], [2,p.rev()]));
stack([p,q])   silence()   note("c4 db4 67")
s("sine triangle saw square supersaw noise")
s("bd:1 hh")   .s("arpy")   .n(2)   .note("a3")
~ rest    [a b] divide    [a,b] layer    <a b> alternate
*3 subdivide    !2 repeat    @3 weight    x(3,8,1) Euclid
.fast(2) .slow(2) .ply(3) .mask("1 0") .struct("x ~ x")
.gain("0.2 0.4") .pan(0.5) .legato(1) .speed(-1)
.attack(0.01) .decay(0.1) .sustain(0.6) .release(0.3)
.begin(0) .end(1) .hpf(50) .lpf(6000) .crush(8) .distort(2)
major minor dorian phrygian mixolydian pentatonic chromatic"#,
                );
            });
    }
    fn draw(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.poll();
        if ctx.input(|i| i.viewport().close_requested()) && self.progress.is_some() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.message = "Wait for export to finish before closing".into();
        } else if ctx.input(|i| i.viewport().close_requested()) && !self.closing && self.dirty {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.confirm = Some(Replace::Close)
        }
        let shortcut = |key| {
            ctx.input_mut(|i| i.consume_shortcut(&KeyboardShortcut::new(Modifiers::CTRL, key)))
        };
        if shortcut(Key::Period) {
            self.stop()
        } else if self.confirm.is_none() && self.banks.is_none() && self.preview.is_none() {
            if shortcut(Key::Enter) {
                self.play(&ctx)
            }
            if shortcut(Key::S) {
                self.save(false);
            }
        }
        Panel::top("top")
            .resizable(false)
            .exact_size(42.)
            .show(ui, |ui| self.top(ui));
        Panel::bottom("bottom")
            .resizable(true)
            .default_size(220.)
            .size_range(100. ..=ui.available_height() * 0.65)
            .show(ui, |ui| self.timeline(ui));
        Panel::right("right")
            .resizable(true)
            .default_size(245.)
            .size_range(220. ..=400.)
            .show(ui, |ui| self.mixer(ui));
        egui::CentralPanel::default().show(ui, |ui| self.editor(ui));
        self.dialogs(&ctx);
        if self.running || self.queued.is_some() || self.preparing {
            ctx.request_repaint_after(Duration::from_millis(33))
        }
    }
}
impl eframe::App for Studio {
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.draw(ui)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    #[test]
    fn examples() {
        for (name, s) in EXAMPLES {
            let score = compile(s).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert!(score.tracks.iter().all(|t| !t.events.is_empty()))
        }
    }
    #[test]
    fn stop_keeps_dialogs_and_unsaved_changes() {
        for modal in ["Save changes?", "Sample banks", "Export current draft"] {
            let mut app = Studio::new(&egui::Context::default());
            app.running = true;
            app.dirty = true;
            app.requested = Some(app.draft);
            match modal {
                "Save changes?" => app.confirm = Some(Replace::New),
                "Sample banks" => app.banks = Some(vec![]),
                _ => {
                    app.doc.source.push_str("\ntrack(\"Bass\",note(\"c2\"));");
                    app.preview = Some(Snapshot {
                        score: Arc::new(compile(&app.doc.source).unwrap()),
                        root: None,
                        mix: app.doc.mix.clone(),
                        master: app.doc.master,
                        name: app.name().into(),
                    });
                }
            }
            let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
            h.run();
            if modal == "Export current draft" {
                h.get_by_label("Bass");
                assert!(!h.state().score.tracks.iter().any(|t| t.name == "Bass"));
            }
            h.key_press_modifiers(Modifiers::CTRL, Key::Period);
            h.run();
            h.get_by_label(modal);
            assert!(!h.state().running);
            assert!(h.state().requested.is_none());
            assert!(h.state().dirty && h.state().doc.source.contains("Prism"));
        }
    }
    #[test]
    fn mixer_and_guard() {
        let app = Studio::new(&egui::Context::default());
        let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        h.get_all_by_label("M").next().unwrap().click();
        h.run();
        assert!(h.state().doc.mix["Glass"].mute);
        h.get_all_by_label("S").next().unwrap().click();
        h.run();
        assert!(h.state().doc.mix["Glass"].solo);
        h.get_by_label("File").click();
        h.run();
        h.get_by_label("New").click();
        h.run();
        h.get_by_label("Cancel").click();
        h.run();
        assert!(h.state().dirty);
        assert!(h.state().doc.source.contains("Prism"));
        h.key_press_modifiers(Modifiers::CTRL, Key::Period);
        h.run();
        assert!(!h.state().running);
    }
}

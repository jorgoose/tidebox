mod browser;
use browser::{BrowserJobs, SampleBrowser};
mod editing;
use editing::{EditorState, take_key};
mod recovery;
use recovery::Recovery;
use std::time::Instant;
mod theme;
mod transport;
use theme::*;
mod automation;
mod fx;
mod mixer;
mod regions;
mod scenes;
mod timeline;
mod view;
use eframe::egui::{self, Color32, Key, Modifiers, Panel, Ui, ViewportCommand};
use std::{
    ops::Range,
    path::PathBuf,
    sync::{
        Arc,
        mpsc::{self, Receiver, Sender},
    },
    time::Duration,
};
use tidebox::export::Snapshot;
use tidebox::{
    Diagnostic, Score,
    audio::{Audio, RecordingState},
    compile,
    engine::{Controls, Renderer},
    project::Project,
    samples,
};
#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Workspace {
    #[default]
    Split,
    Score,
    Mix,
    Arrangement,
}
impl Workspace {
    fn editor(self) -> bool {
        matches!(self, Self::Split | Self::Score)
    }
    fn name(self) -> &'static str {
        match self {
            Self::Split => "Split",
            Self::Score => "Score",
            Self::Mix => "Mix",
            Self::Arrangement => "Arrangement",
        }
    }
}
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
    Play(u32),
    Preview,
}
struct ExportPreview {
    snapshot: Snapshot,
    selection: Option<Range<usize>>,
    selected_only: bool,
}
enum Reply {
    Ready(u64, u64, Result<(Box<Renderer>, String), Diagnostic>),
    Checked(u64, String, Result<Arc<Score>, Diagnostic>),
    Browser(browser::ResultMsg),
    Preview(u64, Result<ExportPreview, Diagnostic>),
    Progress(u32),
    Exported(Result<PathBuf, String>),
}
type Playing = (u64, Arc<Controls>);
struct Submission {
    generation: u64,
    draft: u64,
    source: String,
    controls: Arc<Controls>,
}
pub struct Studio {
    workspace: Workspace,
    hint: Option<&'static str>,
    doc: Project,
    editor_state: EditorState,
    selected_track: Option<String>,
    reveal_mix: bool,
    reveal_lane: bool,
    lane_ends: Vec<Vec<f32>>,
    region_lanes: Vec<Vec<usize>>,
    automation: automation::Editor,
    fx_panel: Option<fx::Panel>,
    region_dialog: Option<regions::Editor>,
    performance: scenes::Performance,
    reveal_region: Option<usize>,
    meters: Vec<mixer::Meter>,
    meter_time: Instant,
    path: Option<PathBuf>,
    dirty: bool,
    recovery: Option<Recovery>,
    recovery_error: Option<String>,
    last_played: Option<String>,
    confirm: Option<Replace>,
    closing: bool,
    root: Option<PathBuf>,
    score: Arc<Score>,
    draft: u64,
    live_draft: Option<u64>,
    generation: u64,
    requested: Option<u64>,
    running: bool,
    preparing_cycle: Option<usize>,
    live: Option<Playing>,
    submitted: Vec<Submission>,
    audio: Option<Audio>,
    xruns: u64,
    warn_xrun: bool,
    take_path: Option<PathBuf>,
    take_status: Option<Result<Option<PathBuf>, String>>,
    retry: bool,
    tx: Sender<Reply>,
    rx: Receiver<Reply>,
    error: Option<String>,
    diagnostic: Option<Diagnostic>,
    check_due: Option<Instant>,
    checking: bool,
    // Compiling is a pure function of the text, so Play can reuse the result
    // of the background check or of opening the document.
    compiled: Option<(String, Arc<Score>)>,
    explicit: Option<u64>,
    message: String,
    help: bool,
    reference: usize,
    browser: Option<SampleBrowser>,
    browser_jobs: BrowserJobs,
    preview: Option<ExportPreview>,
    preview_pending: bool,
    destination: Option<PathBuf>,
    progress: Option<u32>,
    stems: bool,
    export_status: Option<Result<PathBuf, String>>,
    zoom: f32,
    selection: Option<Range<usize>>,
    loop_enabled: bool,
    drag_origin: Option<usize>,
}
fn modal(ctx: &egui::Context, id: &'static str, body: impl FnOnce(&mut Ui)) {
    let frame = egui::Frame::window(&ctx.style_of(ctx.theme())).inner_margin(14);
    egui::Modal::new(egui::Id::unique(id))
        .frame(frame)
        .show(ctx, |ui| {
            let p = palette(ui.visuals().dark_mode);
            let inactive = &mut ui.visuals_mut().widgets.inactive;
            inactive.weak_bg_fill = p.hover;
            inactive.bg_stroke = egui::Stroke::new(1., p.line);
            body(ui);
        });
}
fn primary<'a>(p: &Palette, text: &'a str) -> egui::Button<'a> {
    egui::Button::new(egui::RichText::new(text).strong().color(p.on_accent)).fill(p.accent)
}
// add_sized/put center short labels; reserve the column even when its text is short.
fn column_label(
    ui: &mut Ui,
    rect: egui::Rect,
    text: impl Into<egui::WidgetText>,
) -> egui::Response {
    ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    )
    .add(egui::Label::new(text).truncate())
}
fn footer(ui: &mut Ui, actions: impl FnOnce(&mut Ui)) {
    ui.add_space(4.);
    ui.separator();
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), actions);
}
impl ExportPreview {
    fn scope(&mut self, ui: &mut Ui) -> Option<Range<usize>> {
        let p = palette(ui.visuals().dark_mode);
        let selected = self
            .selection
            .clone()
            .map(|cycles| self.snapshot.cycle_frames(cycles));
        ui.horizontal(|ui| {
            ui.radio_value(&mut self.selected_only, false, "Full draft");
            ui.add_enabled_ui(matches!(selected, Some(Ok(_))), |ui| {
                ui.radio_value(&mut self.selected_only, true, "Selected cycles");
            });
            if let Some(range) = &self.selection {
                ui.strong(regions::cycle_label(range));
            }
        });

        let full;
        let (cycles, frames) = if self.selected_only {
            (self.selection.clone()?, selected.as_ref()?)
        } else {
            let cycles = 0..self.snapshot.score.cycles as usize;
            full = self.snapshot.cycle_frames(cycles.clone());
            (cycles, &full)
        };
        match frames {
            Ok(frames) => {
                let seconds = (frames.end - frames.start) as f64 / 48000.;
                let count = cycles.len();
                let unit = if count == 1 { "cycle" } else { "cycles" };
                ui.label(format!(
                    "{count} {unit}  /  {seconds:.2} s  /  48 kHz stereo float"
                ));
            }
            Err(error) => {
                ui.colored_label(p.danger, error);
            }
        }
        match &selected {
            None => ui.weak("Drag the arrangement ruler to select cycles."),
            Some(Err(error)) => ui.colored_label(p.danger, error),
            Some(Ok(_)) if self.selected_only => {
                ui.weak("Exact crop · Only necessary earlier audio is replayed, not saved.")
            }
            Some(Ok(_)) => ui.weak(""),
        };
        frames.is_ok().then_some(cycles)
    }
}
impl Studio {
    pub fn new(ctx: &egui::Context) -> Self {
        theme::install(ctx);
        let (tx, rx) = mpsc::channel();
        let doc = Project::new(EXAMPLES[0].1);
        let score = Arc::new(compile(&doc.source).expect("bundled Prism"));
        let mut app = Self {
            workspace: Workspace::Split,
            hint: None,
            compiled: Some((doc.source.clone(), score.clone())),
            doc,
            editor_state: EditorState::default(),
            selected_track: None,
            reveal_mix: false,
            reveal_lane: false,
            lane_ends: Vec::new(),
            region_lanes: Vec::new(),
            automation: automation::Editor::default(),
            fx_panel: None,
            region_dialog: None,
            performance: scenes::Performance::default(),
            reveal_region: None,
            meters: Vec::new(),
            meter_time: Instant::now(),
            score,
            path: None,
            dirty: false,
            recovery: None,
            recovery_error: None,
            last_played: None,
            confirm: None,
            closing: false,
            root: None,
            draft: 1,
            live_draft: None,
            generation: 0,
            requested: None,
            running: false,
            preparing_cycle: None,
            live: None,
            submitted: Vec::new(),
            audio: None,
            xruns: 0,
            warn_xrun: false,
            take_path: None,
            take_status: None,
            retry: false,
            tx,
            rx,
            error: None,
            diagnostic: None,
            check_due: None,
            checking: false,
            explicit: None,
            message: String::new(),
            help: false,
            reference: 0,
            browser: None,
            browser_jobs: BrowserJobs::default(),
            preview: None,
            preview_pending: false,
            destination: None,
            progress: None,
            stems: true,
            export_status: None,
            zoom: 1.,
            selection: None,
            loop_enabled: false,
            drag_origin: None,
        };
        app.editor_state.index(&app.doc.source);
        app.score_installed();
        app
    }
    fn toggle_workspace(&mut self, target: Workspace) {
        self.workspace = if self.workspace == target {
            Workspace::Split
        } else {
            target
        };
    }
    fn expand_button(&mut self, ui: &mut Ui, target: Workspace) {
        let restore = self.workspace == target;
        if ui
            .add(
                egui::Button::new(if restore { "Restore" } else { "Expand" })
                    .frame_when_inactive(false),
            )
            .on_hover_text(if restore {
                "Restore Split view".into()
            } else {
                format!("Expand {}", target.name())
            })
            .clicked()
        {
            self.toggle_workspace(target);
        }
    }
    fn view_menu(&mut self, ui: &mut Ui) {
        ui.menu_button("View", |ui| {
            for view in [
                Workspace::Split,
                Workspace::Score,
                Workspace::Mix,
                Workspace::Arrangement,
            ] {
                if ui
                    .selectable_label(self.workspace == view, view.name())
                    .clicked()
                {
                    self.workspace = view;
                    ui.close();
                }
            }
        });
    }
    fn score_installed(&mut self) {
        self.lane_ends = self.score.tracks.iter().map(timeline::end_index).collect();
        self.layout_regions();
        self.automation.layout(&self.score.tracks);
        self.meters.clear();
        self.meters
            .resize(self.score.tracks.len() + 1, mixer::Meter::default());
        if self
            .selection
            .as_ref()
            .is_some_and(|r| r.end > self.score.cycles as usize)
        {
            self.clear_loop();
        }
        for tr in &self.score.tracks {
            if !self.doc.mix.contains_key(&tr.name) {
                self.doc.mix.insert(tr.name.clone(), Default::default());
            }
        }
        if !self
            .score
            .tracks
            .iter()
            .any(|tr| Some(&tr.name) == self.selected_track.as_ref())
        {
            self.selected_track = self.score.tracks.first().map(|tr| tr.name.clone());
        }
    }
    fn select_track(&mut self, i: usize, from_mixer: bool) {
        let name = &self.score.tracks[i].name;
        if self.selected_track.as_ref() != Some(name) {
            self.selected_track = Some(name.clone());
            self.reveal_lane = from_mixer;
            self.reveal_mix = !from_mixer;
        }
    }
    fn any_solo(&self) -> bool {
        self.score.tracks.iter().any(|t| self.doc.mix[&t.name].solo)
    }
    fn project_changed(&mut self) {
        self.dirty = true;
        if let Some(r) = &mut self.recovery {
            r.changed(Instant::now());
        }
    }
    fn clear_recovery(&mut self, ctx: &egui::Context) {
        if let Some(r) = &mut self.recovery {
            r.clear(ctx);
        }
    }
    fn source_changed(&mut self) {
        self.editor_state.index(&self.doc.source);
        self.draft += 1;
        self.error = None;
        self.diagnostic = None;
        self.check_due =
            (!self.doc.source.is_empty()).then(|| Instant::now() + Duration::from_millis(350));
        self.message.clear();
        self.project_changed();
    }
    fn track_automation_changed(&mut self, i: usize) {
        self.manual_mix_edit();
        self.project_changed();
        let name = &self.score.tracks[i].name;
        for controls in self.playing_controls() {
            controls.update_automation(&self.doc.mix, Some(name));
        }
    }
    fn mix_changed(&mut self) {
        self.manual_mix_edit();
        self.project_changed();
        for controls in self.playing_controls() {
            controls.update(&self.doc.mix, self.doc.master);
        }
    }
    fn set_root(&mut self, root: Option<PathBuf>) {
        if self.root != root {
            self.root = root;
            self.draft += 1;
            self.error = None;
            self.diagnostic = None;
            self.stop_audition();
            self.message = "Sample root changed  /  Ctrl+Enter to apply".into();
        }
    }
    fn modal_open(&self) -> bool {
        self.help
            || self.region_dialog.is_some()
            || self.fx_panel.is_some()
            || self.performance.editor.is_some()
            || self.confirm.is_some()
            || self.browser.is_some()
            || self.preview.is_some()
            || self.recovery.as_ref().is_some_and(Recovery::offering)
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
        self.settle_scene(true);
        self.stop_audition();
        self.generation += 1;
        self.requested = None;
        self.preparing_cycle = None;
        self.running = false;
        self.live = None;
        self.meters.fill(mixer::Meter::default());
        self.submitted.clear();
        self.live_draft = None;
        if let Some(a) = &mut self.audio {
            a.stop()
        }
        self.message.clear();
    }
    fn finish_take(&mut self, result: Result<Option<PathBuf>, String>, ctx: &egui::Context) {
        if result.is_err() && self.closing {
            self.closing = false;
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
        }
        self.take_status = Some(result);
        self.take_path = None;
    }
    fn device_error(&mut self, ctx: &egui::Context, e: String) {
        self.stop();
        if let Some(mut audio) = self.audio.take()
            && let Some(result) = audio.shutdown()
        {
            self.finish_take(result, ctx);
        }
        self.retry = true;
        self.error = Some(format!("Audio: {e}. Retry or export offline."))
    }
    fn play(&mut self, ctx: &egui::Context) {
        if self.live_draft == Some(self.draft) || self.requested == Some(self.draft) {
            return;
        }
        self.play_from(ctx, 0)
    }
    fn publish_loop(&self) {
        if let Some(a) = &self.audio {
            a.set_loop(if self.loop_enabled {
                self.selection.clone()
            } else {
                None
            });
        }
    }
    fn clear_loop(&mut self) {
        self.selection = None;
        self.drag_origin = None;
        self.loop_enabled = false;
        self.publish_loop();
    }
    fn audition(&mut self, ctx: &egui::Context, cycle: usize) {
        if self.loop_enabled && self.selection.as_ref().is_some_and(|r| !r.contains(&cycle)) {
            self.loop_enabled = false;
            self.publish_loop();
        }
        if self.running {
            if let Some(audio) = &self.audio {
                audio.seek(cycle)
            }
        } else if self.requested == Some(self.draft) && self.preparing_cycle.is_some() {
            self.preparing_cycle = Some(cycle);
        } else {
            self.play_from(ctx, cycle)
        }
    }
    fn ensure_audio(&mut self) -> Result<u32, String> {
        if self.audio.is_none() {
            self.audio = Some(Audio::open()?);
            self.xruns = 0;
            self.warn_xrun = false;
            self.publish_loop();
        }
        self.retry = false;
        Ok(self.audio.as_ref().unwrap().rate)
    }
    fn begin_play(&mut self, cycle: usize) {
        self.publish_loop();
        self.reconcile_audio();
        self.generation += 1;
        self.requested = Some(self.draft);
        self.preparing_cycle = Some(cycle);
        let audio = self.audio.as_mut().unwrap();
        audio.request(self.generation);
    }
    fn play_from(&mut self, ctx: &egui::Context, cycle: usize) {
        let rate = match self.ensure_audio() {
            Ok(rate) => rate,
            Err(e) => {
                self.device_error(ctx, e);
                return;
            }
        };
        self.begin_play(cycle);
        self.job(ctx, Job::Play(rate))
    }
    fn check_source(&mut self, ctx: &egui::Context) {
        let Some(due) = self.check_due else { return };
        if self.checking {
            return;
        }
        let now = Instant::now();
        if now < due {
            ctx.request_repaint_after(due - now);
            return;
        }
        self.check_due = None;
        self.checking = true;
        let (source, rev, tx, ctx) = (
            self.doc.source.clone(),
            self.draft,
            self.tx.clone(),
            ctx.clone(),
        );
        std::thread::spawn(move || {
            let result = compile(&source).map(Arc::new);
            let _ = tx.send(Reply::Checked(rev, source, result));
            ctx.request_repaint();
        });
    }
    fn job(&mut self, ctx: &egui::Context, job: Job) {
        self.error = None;
        self.diagnostic = None;
        self.explicit = Some(self.draft);
        self.check_due = None;
        let ctx = ctx.clone();
        let tx = self.tx.clone();
        let source = self.doc.source.clone();
        let mix = self.doc.mix.clone();
        let master = self.doc.master;
        let root = self.root.clone();
        let g = self.generation;
        let rev = self.draft;
        let name = self.name().to_owned();
        let selection = self.selection.clone();
        let compiled = self
            .compiled
            .as_ref()
            .filter(|(text, _)| *text == source)
            .map(|(_, score)| score.clone());
        self.message.clear();
        if matches!(job, Job::Preview) {
            self.preview_pending = true;
        }
        std::thread::spawn(move || {
            let score = compiled.map_or_else(|| compile(&source).map(Arc::new), Ok);
            let reply = match job {
                Job::Play(rate) => Reply::Ready(
                    g,
                    rev,
                    score
                        .and_then(|s| {
                            samples::prepare(s, root.as_deref(), false).map_err(Diagnostic::from)
                        })
                        .map(|p| (Box::new(Renderer::new(p, rate, &mix, master)), source)),
                ),
                Job::Preview => Reply::Preview(
                    rev,
                    score.map(|score| ExportPreview {
                        snapshot: Snapshot {
                            score,
                            root,
                            mix,
                            master,
                            name,
                        },
                        selection,
                        selected_only: false,
                    }),
                ),
            };
            let _ = tx.send(reply);
            ctx.request_repaint();
        });
    }
    fn poll(&mut self, ctx: &egui::Context) {
        if let Some(result) = self.audio.as_mut().and_then(Audio::poll_recording) {
            self.finish_take(result, ctx);
        }
        if let Some(audio) = &self.audio {
            let count = audio.xruns();
            if count != self.xruns {
                self.xruns = count;
                self.warn_xrun = true;
            }
        }
        if self.audio.as_ref().is_some_and(Audio::lost) {
            self.device_error(ctx, "Output device lost".into())
        }
        while let Ok(reply) = self.rx.try_recv() {
            match reply {
                Reply::Checked(rev, source, result) => {
                    self.checking = false;
                    match result {
                        Ok(score) => {
                            if rev == self.draft && self.explicit != Some(rev) {
                                self.diagnostic = None;
                            }
                            self.compiled = Some((source, score));
                        }
                        Err(e) => {
                            if rev == self.draft && self.explicit != Some(rev) {
                                self.diagnostic = Some(e);
                            }
                        }
                    }
                }
                Reply::Ready(g, rev, res) if g == self.generation => {
                    let Some(start) = self.preparing_cycle.take() else {
                        continue;
                    };
                    if rev != self.draft {
                        self.requested = None;
                        continue;
                    }
                    match res {
                        Ok((mut r, source)) => {
                            let start =
                                start.min(r.controls.score.cycles.saturating_sub(1) as usize);
                            if start != 0 {
                                r.seek_cycle(start as u64);
                            }
                            r.controls.update(&self.doc.mix, self.doc.master);
                            r.controls.update_automation(&self.doc.mix, None);
                            if let Some((i, launch)) = self.performance.pending {
                                let scene = self.doc.scenes.slots[i].as_ref().unwrap();
                                launch.stage(&r.controls, scene, &self.doc.mix, self.doc.master);
                            }
                            self.submitted.push(Submission {
                                generation: g,
                                draft: rev,
                                source,
                                controls: r.controls.clone(),
                            });
                            self.audio.as_mut().unwrap().submit(g, r);
                        }
                        Err(e) => {
                            self.diagnostic = Some(e);
                            self.requested = None
                        }
                    }
                }
                Reply::Browser(msg) => self.browser_result(ctx, msg),
                Reply::Progress(p) => self.progress = Some(p),
                Reply::Exported(result) => {
                    self.progress = None;
                    self.export_status = Some(result);
                }
                Reply::Preview(rev, res) => {
                    self.preview_pending = false;
                    if rev != self.draft
                        || self.closing
                        || self.progress.is_some()
                        || self.modal_open()
                    {
                        continue;
                    }
                    match res {
                        Ok(preview) => {
                            self.destination = self
                                .destination
                                .as_deref()
                                .and_then(|dir| dir.parent())
                                .map(|parent| preview.snapshot.next_destination(parent));
                            self.export_status = None;
                            self.preview = Some(preview);
                            self.message.clear()
                        }
                        Err(e) => self.diagnostic = Some(e),
                    }
                }
                _ => (),
            }
        }
        self.reconcile_audio();
        self.settle_scene(false);
    }
    fn reconcile_audio(&mut self) {
        let Some(audio) = &mut self.audio else { return };
        audio.poll();
        // Read settlement before activity: an applied revision publishes active
        // before settlement, so seeing settlement guarantees active is current.
        let settled = audio.settled();
        let active = audio.active();
        if active != 0 {
            if let Some(index) = self.submitted.iter().position(|s| s.generation == active) {
                let next = self.submitted.remove(index);
                if next.generation == self.generation {
                    self.requested = None;
                }
                self.score = next.controls.score.clone();
                self.score_installed();
                self.live = Some((next.generation, next.controls));
                self.last_played = Some(next.source);
                self.live_draft = Some(next.draft);
                self.running = true;
            }
            self.submitted.retain(|s| s.generation > active);
        }
        self.submitted
            .retain(|s| s.generation > settled || s.generation == active);
    }
    fn save(&mut self, as_new: bool, ctx: &egui::Context) -> bool {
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
                self.error = None;
                self.dirty = false;
                self.clear_recovery(ctx);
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
                self.stop();
                ctx.request_repaint();
                return;
            }
        };
        self.clear_recovery(ctx);
        self.load_document(doc, path);
    }
    fn load_document(&mut self, doc: Project, path: Option<PathBuf>) {
        self.stop();
        self.last_played = None;
        let font = self.editor_state.font;
        self.editor_state = EditorState::default();
        self.editor_state.font = font;
        self.doc = doc;
        self.editor_state.index(&self.doc.source);
        self.path = path;
        self.dirty = false;
        self.draft += 1;
        self.error = None;
        self.close_browser();
        self.preview = None;
        self.region_dialog = None;
        self.fx_panel = None;
        self.performance = scenes::Performance::default();
        self.performance.visible = self.doc.scenes.slots.iter().any(Option::is_some);
        self.automation = automation::Editor::from_mix(&self.doc.mix);
        self.zoom = 1.;
        self.clear_loop();
        self.diagnostic = None;
        self.check_due = None;
        self.score = match compile(&self.doc.source) {
            Ok(score) => {
                let score = Arc::new(score);
                self.compiled = Some((self.doc.source.clone(), score.clone()));
                score
            }
            Err(e) => {
                if !self.doc.source.is_empty() {
                    self.diagnostic = Some(e)
                }
                Arc::new(Score {
                    cycles: 4,
                    bpm: 120.,
                    tracks: vec![],
                })
            }
        };
        self.score_installed();
    }
    fn recording(&self) -> RecordingState {
        self.audio
            .as_ref()
            .map_or(RecordingState::Idle, Audio::recording_state)
    }
    fn menus(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        ui.horizontal(|ui| {
            ui.spacing_mut().button_padding.x = 4.;
            ui.menu_button("File", |ui| {
                for (label, action) in [("New", Replace::New), ("Open…", Replace::Open)] {
                    if ui.button(label).clicked() {
                        ui.close();
                        self.replace(action, &ctx)
                    }
                }
                ui.separator();
                for (label, as_new) in [("Save", false), ("Save As…", true)] {
                    let button = egui::Button::new(label);
                    if ui
                        .add(if as_new {
                            button
                        } else {
                            button.shortcut_text("Ctrl+S")
                        })
                        .clicked()
                    {
                        ui.close();
                        self.save(as_new, &ctx);
                    }
                }
                ui.separator();
                let can_restore = self
                    .last_played
                    .as_ref()
                    .is_some_and(|s| s != &self.doc.source);
                if ui
                    .add_enabled(can_restore, egui::Button::new("Restore last played source"))
                    .clicked()
                {
                    ui.close();
                    self.restore_played(&ctx);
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
            self.view_menu(ui);
            ui.toggle_value(&mut self.performance.visible, "Scenes")
                .on_hover_text("Performance scenes · Ctrl+1–8");
        });
    }
    fn dialogs(&mut self, ctx: &egui::Context) {
        if self.confirm.is_none() && self.recovery.as_ref().is_some_and(Recovery::offering) {
            self.recovery_dialog(ctx);
            return;
        }
        if self.performance.editor.is_some() {
            self.scene_dialog(ctx);
            return;
        }
        if self.region_dialog.is_some() {
            self.show_regions(ctx);
            return;
        }
        if self.fx_panel.is_some() {
            self.effect_dialog(ctx);
            return;
        }
        if let Some(preview) = &mut self.preview {
            let mut render = None;
            let mut cancel = false;
            modal(ctx, "export", |ui| {
                let p = palette(ui.visuals().dark_mode);
                ui.set_width(480.);
                ui.heading("Export current draft");
                if self.running && self.live_draft != Some(self.draft) {
                    ui.colored_label(p.warning, "Draft differs from playback");
                }
                let cycles = preview.scope(ui);
                let snapshot = &preview.snapshot;
                ui.separator();
                egui::ScrollArea::vertical()
                    .max_height(112.)
                    .show(ui, |ui| {
                        for track in &snapshot.score.tracks {
                            ui.add(egui::Label::new(&track.name).truncate())
                                .on_hover_text(&track.name);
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
                    let path = format!("New folder: {}", dir.display());
                    ui.add(egui::Label::new(&path).truncate())
                        .on_hover_text(&path);
                } else {
                    ui.weak("Choose a destination to enable Render.");
                }
                footer(ui, |ui| {
                    let ready = cycles.is_some() && self.destination.is_some();
                    if ui.add_enabled(ready, primary(p, "Render")).clicked() {
                        render = cycles;
                    }
                    cancel = ui.button("Cancel").clicked();
                });
            });
            if let Some(cycles) = render {
                let snapshot = self.preview.take().unwrap().snapshot;
                let dir = self.destination.clone().unwrap();
                let stems = self.stems;
                self.progress = Some(0);
                let tx = self.tx.clone();
                let ctx = ctx.clone();
                std::thread::spawn(move || {
                    let result = snapshot.bounce_cycles_to(dir, cycles, stems, |p| {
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
        if let Some(action) = self.confirm {
            modal(ctx, "save?", |ui| {
                let p = palette(ui.visuals().dark_mode);
                ui.set_width(416.);
                ui.heading("Save changes?");
                ui.add(egui::Label::new(self.name()).truncate())
                    .on_hover_text(self.name());
                ui.weak("Discard loses unsaved score, mix, automation and region changes.");
                footer(ui, |ui| {
                    if ui.add(primary(p, "Save")).clicked() {
                        self.confirm = None;
                        if self.save(false, ctx) {
                            self.proceed(action, ctx)
                        }
                    }
                    if ui
                        .button(egui::RichText::new("Discard").color(p.danger))
                        .clicked()
                    {
                        self.confirm = None;
                        self.proceed(action, ctx)
                    }
                    if ui.button("Cancel").clicked() {
                        self.confirm = None
                    }
                });
            });
        }
        if self.confirm.is_some() || self.preview.is_some() {
            return;
        }
        self.sample_dialog(ctx);
        if !self.help {
            return;
        }
        modal(ctx, "reference", |ui| {
            let p = palette(ui.visuals().dark_mode);
            ui.set_width(620.);
            ui.heading("Pattern reference");
            ui.horizontal(|ui| {
                for (i, name) in ["Patterns", "Mix & samples", "Shortcuts"]
                    .iter()
                    .enumerate()
                {
                    ui.selectable_value(&mut self.reference, i, *name);
                }
            });
            ui.separator();
            egui::ScrollArea::vertical().id_salt(self.reference).max_height((ctx.content_rect().height()-248.).min(400.)).show(ui,|ui| {
                ui.set_min_height(240.);
                match self.reference {
                0=>{
                ui.weak("Four beats per cycle · 20–400 BPM · 1–1024 cycles");
                ui.code(r#"setcpm(30); length(4);
let p = n("0 2 -1").scale("C3:minor");
track("Part", arrange([2,p], [2,p.rev()]));"#);
                ui.add_space(6.);
                ui.strong("Voices and layers");
                ui.monospace(r#"stack([p,q])   silence()   note("c4 db4 67")
s("sine triangle saw square supersaw noise")
s("bd:1 hh")   .s("arpy")   .n(2)   .note("a3")"#);
                ui.add_space(6.);
                ui.strong("Rhythm and scales");
                ui.monospace(r#"~ rest    [a b] divide    [a,b] layer    <a b> alternate
*3 subdivide    !2 repeat    @3 weight    x(3,8,1) Euclid
.fast(2) .slow(2) .ply(3) .mask("1 0") .struct("x ~ x")
major minor dorian phrygian mixolydian pentatonic chromatic"#);
                }
                1=>{
                    ui.label("Mute overrides solo. Select a lane or strip, then Alt+M / Alt+S.");
                    ui.label("In Samples, choose a root. Audition plays a sample; Insert adds its zero-based bank index. Only Fetch downloads files.");
                    ui.monospace(r#"s("bd:1 hh")   .s("arpy")   .n(2)   .note("a3")
.gain("0.2 0.4") .pan(0.5) .legato(1) .speed(-1)
.attack(0.01) .decay(0.1) .sustain(0.6) .release(0.3)
.begin(0) .end(1) .hpf(50) .lpf(6000) .crush(8) .distort(2)"#);
                    ui.label("Record arms a new WAV. End take keeps playing. Browser preview is not recorded. Export renders the full draft or selected cycles.");
                }
                _=>{
                    egui::Grid::new("shortcuts").num_columns(2).spacing([24., 6.]).show(ui, |ui| {
                        for (keys, action) in [
                            ("Ctrl+Enter", "Play or apply changes"),
                            ("Ctrl+.", "Stop playback and end the take"),
                            ("Ctrl+S", "Save project"),
                            ("Ctrl+/  ·  Ctrl+D", "Toggle comment  ·  Duplicate"),
                            ("Alt+Up / Down  ·  Enter", "Move lines  ·  Indent"),
                            ("Ctrl+F / H  ·  Esc", "Find / replace  ·  Close"),
                            ("Shift+F3 / F3", "Previous / next match"),
                            ("Ctrl++ / − / 0", "Larger / smaller / reset editor text"),
                            ("Alt+M / S", "Mute / solo selected track"),
                            ("Ctrl+1–8", "Launch a performance scene"),
                        ] {
                            ui.monospace(keys);
                            ui.label(action);
                            ui.end_row();
                        }
                    });
                    ui.separator();
                    ui.label("Ruler: click to audition, drag to select cycles. Save ranges with Regions. Click a marker to select it for Loop or Export.");
                    ui.label("FX opens track effects. Draw opens a parameter lane. Auto shows or hides automation. Click to add, drag to move, right-click to remove. Shift snaps to cycles.");
                    ui.label("In File, Restore last played source replaces the draft. Undo to reverse.");
                    ui.collapsing("Font licenses", |ui| {
                        ui.strong("IBM Plex Sans");
                        ui.add(egui::Label::new(include_str!("../assets/fonts/ibm-plex-sans/license.txt")).wrap());
                        ui.strong("Lilex");
                        ui.add(egui::Label::new(include_str!("../assets/fonts/lilex/OFL.txt")).wrap());
                    });
                }
                }
            });
            footer(ui, |ui| {
                if ui.add(primary(p, "Close")).clicked() {
                    self.help = false;
                    self.editor_state.focus = true;
                }
            });
        });
    }
    fn pane(&mut self, ui: &mut Ui, view: Workspace) {
        ui.set_min_size(ui.available_size());
        let mut pane = ui.new_child(egui::UiBuilder::new().scope_id(egui::Id::unique(view.name())));
        pane.shrink_clip_rect(pane.max_rect());
        match view {
            Workspace::Mix => self.mixer(&mut pane),
            Workspace::Arrangement => self.timeline(&mut pane),
            Workspace::Score | Workspace::Split => self.editor(&mut pane),
        }
    }
    fn draw(&mut self, ui: &mut Ui) {
        let p = palette(ui.visuals().dark_mode);
        let ctx = ui.ctx().clone();
        let was_closing = self.closing;
        self.hint = None;
        let stopped = take_key(&ctx, Modifiers::CTRL, Key::Period);
        if stopped {
            self.stop();
        }
        let escaped = self.modal_open() && take_key(&ctx, Modifiers::NONE, Key::Escape);
        if escaped {
            if self.confirm.is_some() {
                self.confirm = None;
            } else if self.browser.is_some() {
                self.close_browser();
                self.editor_state.focus = self.workspace.editor();
            } else if self.preview.is_some() {
                self.preview = None;
            } else if self.region_dialog.is_some() {
                self.region_dialog = None;
            } else if self.fx_panel.is_some() {
                self.fx_panel = None;
            } else if self.performance.editor.is_some() {
                self.performance.editor = None;
            } else if self.help {
                self.help = false;
                self.editor_state.focus = true;
            } else if let Some(recovery) = &mut self.recovery {
                recovery.later();
            }
        }
        self.poll(&ctx);
        self.read_meters();
        if self.closing {
            if self.recording() == RecordingState::Idle {
                self.clear_recovery(&ctx);
                ctx.send_viewport_cmd(ViewportCommand::Close);
            } else {
                ctx.send_viewport_cmd(ViewportCommand::CancelClose);
                ctx.request_repaint_after(Duration::from_millis(33));
                egui::CentralPanel::default().show(ui, |ui| {
                    ui.heading("Finishing live take…");
                });
            }
            return;
        }
        if !was_closing && ctx.input(|i| i.viewport().close_requested()) {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            if self.progress.is_some() {
                self.message = "Wait for export to finish before closing".into();
            } else {
                self.close_browser();
                self.preview = None;
                self.region_dialog = None;
                self.fx_panel = None;
                self.performance.editor = None;
                self.help = false;
                self.replace(Replace::Close, &ctx);
                if self.closing {
                    return;
                }
            }
        }
        // egui keeps the previous modal layer through the first frame after closing.
        if self.editor_state.focus
            && ctx.memory(|m| m.top_modal_layer().is_some())
            && !self.modal_open()
        {
            ctx.request_repaint();
        } else if std::mem::take(&mut self.editor_state.focus) && !self.modal_open() {
            ctx.memory_mut(|m| m.request_focus(editing::draft_id()));
            if let Some(range) = self.editor_state.last {
                self.select(&ctx, range, false);
            }
        }
        let shortcut = |key| take_key(&ctx, Modifiers::CTRL, key);
        if !stopped && !escaped && !self.modal_open() {
            if !self.search_focused(&ctx) {
                self.scene_keys(&ctx);
                if shortcut(Key::Enter) {
                    self.play(&ctx)
                }
                if shortcut(Key::S) {
                    self.save(false, &ctx);
                }
            }
            self.edit_keys(&ctx);
        }
        Panel::top("top")
            .resizable(false)
            .exact_size(40.)
            .frame(egui::Frame::NONE.fill(p.chrome))
            .show(ui, |ui| self.top(ui));
        if self.performance.visible {
            Panel::top("scenes")
                .resizable(false)
                .exact_size(36.)
                .frame(
                    egui::Frame::NONE
                        .fill(p.surface)
                        .inner_margin(egui::Margin::symmetric(8, 3)),
                )
                .show(ui, |ui| self.scene_strip(ui));
        }
        let mut rail = Panel::bottom("feedback")
            .exact_size(26.)
            .frame(egui::Frame::NONE.fill(p.chrome))
            .show(ui, |ui| {
                ui.new_child(
                    egui::UiBuilder::new()
                        .max_rect(ui.max_rect().shrink2(egui::vec2(8., 0.)))
                        .layout(egui::Layout::right_to_left(egui::Align::Center)),
                )
            })
            .inner;
        let view = self.workspace;
        if matches!(view, Workspace::Split | Workspace::Mix) {
            Panel::bottom("bottom")
                .frame(egui::Frame::NONE.fill(p.canvas))
                .resizable(true)
                .default_size(220.)
                .size_range(144. ..=(ui.available_height() - 264.).max(144.))
                .show(ui, |ui| self.pane(ui, Workspace::Arrangement));
        }
        if view == Workspace::Split {
            Panel::right("right")
                .frame(egui::Frame::NONE.fill(p.surface))
                .resizable(true)
                .default_size(272.)
                .size_range(240. ..=(ui.available_width() - 520.).clamp(240., 420.))
                .show(ui, |ui| self.pane(ui, Workspace::Mix));
        }
        let mut frame = egui::Frame::NONE;
        if view == Workspace::Mix {
            frame.fill = p.surface;
        }
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            self.pane(
                ui,
                if view.editor() {
                    Workspace::Score
                } else {
                    view
                },
            );
        });
        if !self.workspace.editor() {
            self.editor_state.focus = false;
            if self.search_focused(&ctx) || ctx.memory(|m| m.has_focus(editing::draft_id())) {
                ctx.memory_mut(|m| m.stop_text_input());
            }
        }
        self.dialogs(&ctx);
        self.feedback(&mut rail);
        self.check_source(&ctx);
        if let Some(r) = &mut self.recovery {
            r.tick(
                &ctx,
                &self.doc,
                &self.path,
                Instant::now(),
                &mut self.recovery_error,
            );
        }
        if self.running
            || !self.submitted.is_empty()
            || self.audio.as_ref().is_some_and(Audio::previewing)
            || self.recording() != RecordingState::Idle
        {
            ctx.request_repaint_after(Duration::from_millis(33))
        }
    }
}
impl eframe::App for Studio {
    // Use the existing framebuffer clear as the score and arrangement canvas.
    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        palette(visuals.dark_mode).canvas.to_normalized_gamma_f32()
    }
    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        self.draw(ui)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };
    use tidebox::{audio::Callback, engine::Mix};

    const SRC_B: &str = r#"setcpm(30);length(4);track("Bravo",note("c4"));"#;
    const SRC_C: &str = r#"setcpm(30);length(4);track("Charlie",note("e4"));"#;

    fn renderer_for(source: &str, rate: u32) -> Box<Renderer> {
        let score = compile(source).unwrap();
        let prepared = samples::prepare(score.into(), None, false).unwrap();
        Box::new(Renderer::new(prepared, rate, &Mix::new(), 0.8))
    }
    fn offline_audio(app: &mut Studio, rate: u32) -> Callback {
        let (audio, callback) = Audio::pair(rate);
        app.audio = Some(audio);
        callback
    }
    fn queue_ready(app: &mut Studio, generation: u64, draft: u64, source: &str) -> Arc<Controls> {
        app.generation = generation;
        app.requested = Some(draft);
        app.preparing_cycle = Some(0);
        app.audio.as_mut().unwrap().request(generation);
        let renderer = renderer_for(source, 8000);
        let controls = renderer.controls.clone();
        app.tx
            .send(Reply::Ready(
                generation,
                draft,
                Ok((renderer, source.into())),
            ))
            .unwrap();
        app.poll(&egui::Context::default());
        controls
    }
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
                "Sample banks" => app.browser = Some(SampleBrowser::default()),
                _ => {
                    app.doc.source.push_str("\ntrack(\"Bass\",note(\"c2\"));");
                    app.preview = Some(export_preview(&app, None));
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
            h.key_press(Key::Escape);
            h.run();
            assert!(!h.state().modal_open());
            assert!(h.state().dirty && h.state().path.is_none() && h.state().progress.is_none());
        }
    }
    fn export_preview(app: &Studio, selection: Option<Range<usize>>) -> ExportPreview {
        ExportPreview {
            snapshot: Snapshot {
                score: Arc::new(compile(&app.doc.source).unwrap()),
                root: None,
                mix: app.doc.mix.clone(),
                master: app.doc.master,
                name: app.name().into(),
            },
            selection,
            selected_only: false,
        }
    }

    fn send_preview(app: &mut Studio, selection: Option<Range<usize>>) {
        app.preview_pending = true;
        app.tx
            .send(Reply::Preview(
                app.draft,
                Ok(export_preview(app, selection)),
            ))
            .unwrap();
    }

    #[test]
    fn stale_preview_releases_export_without_replacing_diagnostics() {
        let mut app = Studio::new(&egui::Context::default());
        send_preview(&mut app, Some(0..1));
        app.load_document(Project::new(""), None);
        assert!(app.preview_pending);
        app.diagnostic = Some("current error".into());
        app.poll(&egui::Context::default());
        assert!(!app.preview_pending && !app.modal_open());
        assert_eq!(app.diagnostic.unwrap().message, "current error");
    }

    const FOUR: &str = r#"setcpm(30);length(4);track("T",silence());"#;
    const FULL: &str = "4 cycles  /  8.00 s  /  48 kHz stereo float";

    #[test]
    fn export_uses_captured_cycles_and_resets_to_full_on_reopen() {
        let mut app = Studio::new(&egui::Context::default());
        app.load_document(Project::new(FOUR), None);
        send_preview(&mut app, Some(1..3));
        app.selection = Some(0..1);
        let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        h.get_by_label("Cycles 02–03");
        h.get_by_label(FULL);
        h.get_by_label("Selected cycles").click();
        h.run();
        h.get_by_label("2 cycles  /  4.00 s  /  48 kHz stereo float");
        h.get_by_label("Exact crop · Only necessary earlier audio is replayed, not saved.");
        h.get_by_label("Full draft").click();
        h.run();
        h.get_by_label(FULL);
        h.get_by_label("Selected cycles").click();
        h.run();
        h.key_press_modifiers(Modifiers::CTRL, Key::Period);
        h.run();
        h.get_by_label("2 cycles  /  4.00 s  /  48 kHz stereo float");
        h.key_press(Key::Escape);
        h.run();
        assert!(!h.state().modal_open());
        assert_eq!(h.state().selection, Some(0..1));
        send_preview(h.state_mut(), Some(0..1));
        h.state_mut().clear_loop();
        h.run();
        h.get_by_label("Cycle 01");
        h.get_by_label(FULL);
    }

    #[test]
    fn missing_and_outdated_selections_leave_full_export_available() {
        let tmp = tempfile::tempdir().unwrap();
        for (selection, message) in [
            (None, "Drag the arrangement ruler to select cycles."),
            (Some(2..6), "Selected cycles are outside this draft"),
        ] {
            let mut app = Studio::new(&egui::Context::default());
            app.load_document(Project::new(FOUR), None);
            app.destination = Some(tmp.path().join("prior"));
            send_preview(&mut app, selection.clone());
            let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
            h.run();
            if selection.is_some() {
                h.get_by_label("Cycles 03–06");
            }
            h.get_by_label(message);
            h.get_by_label(FULL);
            assert!(
                h.get_by_label("Selected cycles")
                    .accesskit_node()
                    .is_disabled()
            );
            assert!(!h.get_by_label("Render").accesskit_node().is_disabled());
        }
    }

    #[test]
    fn short_selection_enables_render_for_oversized_draft() {
        let tmp = tempfile::tempdir().unwrap();
        let mut app = Studio::new(&egui::Context::default());
        app.load_document(
            Project::new(r#"setcpm(5);length(1024);track("T",silence());"#),
            None,
        );
        app.destination = Some(tmp.path().join("prior"));
        send_preview(&mut app, Some(1023..1024));
        let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        h.get_by_label("Export exceeds WAV's 4 GiB limit; select fewer cycles or increase tempo");
        assert!(h.get_by_label("Render").accesskit_node().is_disabled());
        h.get_by_label("Selected cycles").click();
        h.run();
        h.get_by_label("1 cycle  /  12.00 s  /  48 kHz stereo float");
        assert!(!h.get_by_label("Render").accesskit_node().is_disabled());
    }

    #[test]
    fn stale_checks_do_not_replace_explicit_results() {
        let mut app = Studio::new(&egui::Context::default());
        app.doc.source.push('!');
        app.source_changed();
        app.tx
            .send(Reply::Checked(
                app.draft - 1,
                app.doc.source.clone(),
                Err("stale".into()),
            ))
            .unwrap();
        app.poll(&egui::Context::default());
        assert!(app.diagnostic.is_none());
        app.explicit = Some(app.draft);
        app.diagnostic = Some("sample unavailable".into());
        app.tx
            .send(Reply::Checked(
                app.draft,
                app.doc.source.clone(),
                Ok(app.score.clone()),
            ))
            .unwrap();
        app.poll(&egui::Context::default());
        assert_eq!(app.diagnostic.unwrap().message, "sample unavailable");
    }
    #[test]
    fn play_reuses_only_the_score_compiled_from_the_same_text() {
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        let _callback = offline_audio(&mut app, 8000);
        let prepare = |app: &mut Studio| {
            app.play_from(&ctx, 0);
            match app.rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                Reply::Ready(_, _, Ok((r, _))) => r.controls.score.clone(),
                _ => panic!("expected a prepared renderer"),
            }
        };
        let opened = app.score.clone();
        assert!(Arc::ptr_eq(&prepare(&mut app), &opened));

        app.doc.source = SRC_B.into();
        app.source_changed();
        app.check_due = Some(Instant::now());
        app.check_source(&ctx);
        let checked = app.rx.recv_timeout(Duration::from_secs(10)).unwrap();
        app.tx.send(checked).unwrap();
        app.poll(&ctx);
        let checked = app.compiled.as_ref().unwrap().1.clone();
        assert_eq!(checked.tracks[0].name, "Bravo");
        assert!(Arc::ptr_eq(&prepare(&mut app), &checked));

        // An edit after the check must compile the new text.
        app.doc.source = SRC_C.into();
        app.source_changed();
        let edited = prepare(&mut app);
        assert!(!Arc::ptr_eq(&edited, &checked));
        assert_eq!(edited.tracks[0].name, "Charlie");
    }
    #[test]
    fn diagnostic_click_selects_without_replacing_score() {
        let mut app = Studio::new(&egui::Context::default());
        let score = app.score.clone();
        app.doc.source = "track(\"Lead\",note(\"c4 d4 e?4 g4\"));".into();
        app.source_changed();
        app.check_due = None;
        app.running = true;
        app.live_draft = Some(app.draft - 1);
        app.diagnostic = Some(compile(&app.doc.source).unwrap_err());
        let msg = app.diagnostic.as_ref().unwrap().message.clone();
        let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        h.get_by_label("Playing previous revision");
        h.get_by_label(&msg).click();
        h.run();
        assert_eq!(
            h.state()
                .editor_state
                .last
                .unwrap()
                .slice_str(&h.state().doc.source),
            "e?4"
        );
        h.event(egui::Event::Text("eb4".into()));
        h.run();
        assert!(h.state().diagnostic.is_none());
        assert!(h.state().running && Arc::ptr_eq(&score, &h.state().score));
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert!(h.state().doc.source.contains("e?4"));
    }
    #[test]
    fn failed_take_cancels_close_and_dismiss_preserves_other_results() {
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        app.dirty = true;
        app.closing = true;
        app.export_status = Some(Ok("render".into()));
        app.recovery_error = Some("read only".into());
        app.finish_take(Err("disk full".into()), &ctx);
        assert!(app.dirty && !app.closing);
        let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        for message in [
            "Take: disk full",
            "Recovery unavailable: read only",
            "Exported: render",
        ] {
            h.get_by_label(message);
            h.get_by_label("Dismiss").click();
            h.run();
        }
        assert!(h.state().export_status.is_none());
    }
    #[test]
    fn scene_cue_follows_apply_and_loop_but_not_cancel_or_stop() {
        use tidebox::project::{Quantize, Scene};
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        let source = r#"setcpm(60);length(3);track("A", note("a4"));"#;
        app.load_document(Project::new(source), None);
        let rev = app.draft;
        let mut cb = offline_audio(&mut app, 8000);
        queue_ready(&mut app, 1, rev, source);
        cb.fill(&mut [0f32; 64], 1);
        app.poll(&ctx);
        let scene = Scene::capture("Dry".into(), &app.score.tracks, &app.doc.mix);
        let mut mute = scene.clone();
        mute.tracks.get_mut("A").unwrap().mute = true;
        app.doc.scenes.slots[0] = Some(mute);
        app.doc.scenes.slots[1] = Some(scene);
        app.launch_scene(0);
        app.launch_scene(0);
        assert!(!app.audio.as_ref().unwrap().scene_pending());
        app.launch_scene(1);
        app.launch_scene(0);
        assert!(!app.doc.mix["A"].mute && !app.dirty);
        app.selection = Some(0..1);
        app.loop_enabled = true;
        app.publish_loop();
        queue_ready(&mut app, 2, rev, source);
        let mut samples = vec![0f32; 8000 - 64];
        cb.fill(&mut samples, 1);
        app.poll(&ctx);
        assert!(samples.iter().any(|v| v.abs() > 0.01));
        assert!(!app.doc.mix["A"].mute && app.performance.pending.is_some());
        cb.fill(&mut samples[..512], 1);
        app.poll(&ctx);
        assert_eq!(app.audio.as_ref().unwrap().active(), 2);
        assert!(samples[64..512].iter().all(|&x| x == 0.));
        assert!(app.doc.mix["A"].mute && app.dirty && app.performance.pending.is_none());
        assert_eq!(app.draft, rev);
        app.doc.scenes.launch = Quantize::Beat;
        app.launch_scene(1);
        app.stop();
        assert!(app.performance.pending.is_none() && app.doc.mix["A"].mute);
        assert!(!app.audio.as_ref().unwrap().scene_pending());
    }

    #[test]
    fn scene_shortcuts_recall_while_editing_but_not_in_modals() {
        use tidebox::project::Scene;
        let mut app = Studio::new(&egui::Context::default());
        let source = app.doc.source.clone();
        let mut scene = Scene::capture("Verse".into(), &app.score.tracks, &app.doc.mix);
        scene.tracks.get_mut("Glass").unwrap().solo = true;
        app.doc.scenes.slots[7] = Some(scene);
        let mut h = Harness::builder()
            .with_size(egui::vec2(960., 640.))
            .build_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        h.key_press_modifiers(Modifiers::CTRL, Key::Num8);
        h.run();
        assert!(h.state().doc.mix["Glass"].solo && !h.state().running);
        assert_eq!(h.state().doc.source, source);
        h.get_by_label("Scenes").click();
        h.run();
        h.get_by_label("+  1").click();
        h.run();
        h.get_by_label("Performance scene 1");
        h.state_mut().doc.mix.get_mut("Glass").unwrap().solo = false;
        h.key_press_modifiers(Modifiers::CTRL, Key::Num8);
        h.run();
        assert!(!h.state().doc.mix["Glass"].solo);
        h.key_press(Key::Escape);
        h.run();
        h.get_by_label("8  Verse").click();
        h.run();
        assert!(h.state().doc.mix["Glass"].solo);
    }

    #[test]
    fn stopping_before_promotion_keeps_acknowledged_source() {
        let mut app = Studio::new(&egui::Context::default());
        app.last_played = Some("old".into());
        app.submitted.push(Submission {
            generation: 1,
            draft: app.draft,
            source: "queued".into(),
            controls: renderer_for(FOUR, 8000).controls.clone(),
        });
        app.requested = Some(app.draft);
        app.stop();
        assert!(app.submitted.is_empty());
        app.restore_played(&egui::Context::default());
        assert_eq!(app.doc.source, "old");
    }
    #[test]
    fn promoted_revision_survives_failed_superseding_request() {
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        let mut callback = offline_audio(&mut app, 8000);
        app.doc.source = SRC_B.into();
        app.source_changed();
        let draft_b = app.draft;
        let controls_b = queue_ready(&mut app, 1, draft_b, SRC_B);
        assert_eq!(app.submitted.len(), 1);
        assert!(app.live.is_none());
        assert_eq!(app.audio.as_ref().unwrap().active(), 0);

        // The callback promotes B after the UI poll but before Apply C.
        callback.fill(&mut [0f32; 128], 1);
        assert_eq!(app.audio.as_ref().unwrap().active(), 1);
        assert!(app.live.is_none());

        app.doc.source = "broken!".into();
        app.source_changed();
        let draft_c = app.draft;
        app.begin_play(0);
        let generation_c = app.generation;
        app.tx
            .send(Reply::Ready(generation_c, draft_c, Err("bad C".into())))
            .unwrap();
        app.poll(&ctx);

        let live = app.live.as_ref().expect("B acknowledged");
        assert_eq!(live.0, 1);
        assert!(Arc::ptr_eq(&live.1, &controls_b));
        assert!(Arc::ptr_eq(&app.score, &controls_b.score));
        assert_eq!(app.score.tracks.len(), 1);
        assert_eq!(app.score.tracks[0].name, "Bravo");
        assert_eq!(app.meters.len(), app.score.tracks.len() + 1);
        assert_eq!(app.last_played.as_deref(), Some(SRC_B));
        assert_eq!(app.live_draft, Some(draft_b));
        assert!(app.running);
        assert!(app.diagnostic.is_some());
        let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        h.get_by_label("Playing previous revision");
        assert_eq!(h.state().score.tracks[0].name, "Bravo");
        let ctx = h.ctx.clone();
        h.state_mut().restore_played(&ctx);
        assert_eq!(h.state().doc.source, SRC_B);
    }
    #[test]
    fn superseded_queued_revisions_never_become_live() {
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        let mut callback = offline_audio(&mut app, 8000);
        app.doc.source = SRC_B.into();
        app.source_changed();
        let draft_b = app.draft;
        let _controls_b = queue_ready(&mut app, 1, draft_b, SRC_B);
        assert_eq!(app.submitted.len(), 1);

        app.doc.source = "broken!".into();
        app.source_changed();
        let draft_c = app.draft;
        app.begin_play(0);
        let generation_c = app.generation;
        assert_eq!(app.submitted.len(), 1);
        let renderer_c = renderer_for(SRC_C, 8000);
        let controls_c = renderer_c.controls.clone();
        app.tx
            .send(Reply::Ready(
                generation_c,
                draft_c,
                Ok((renderer_c, SRC_C.into())),
            ))
            .unwrap();
        app.poll(&ctx);
        assert_eq!(app.submitted.len(), 2);

        callback.fill(&mut [0f32; 128], 1);
        assert_eq!(app.audio.as_ref().unwrap().active(), generation_c);
        app.poll(&ctx);

        assert!(app.submitted.is_empty());
        let live = app.live.as_ref().expect("C acknowledged");
        assert_eq!(live.0, generation_c);
        assert!(Arc::ptr_eq(&live.1, &controls_c));
        assert_eq!(app.score.tracks[0].name, "Charlie");
        assert_eq!(app.last_played.as_deref(), Some(SRC_C));
        assert_eq!(app.live_draft, Some(draft_c));
        assert!(app.running);
    }
    #[test]
    fn superseded_queued_revision_drops_without_restoring() {
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        let mut callback = offline_audio(&mut app, 8000);
        app.doc.source = SRC_B.into();
        app.source_changed();
        let draft_b = app.draft;
        let _controls_b = queue_ready(&mut app, 1, draft_b, SRC_B);
        assert_eq!(app.submitted.len(), 1);

        app.doc.source = "broken!".into();
        app.source_changed();
        let draft_c = app.draft;
        app.begin_play(0);
        let generation_c = app.generation;
        app.tx
            .send(Reply::Ready(generation_c, draft_c, Err("bad C".into())))
            .unwrap();
        app.poll(&ctx);
        assert_eq!(app.submitted.len(), 1);

        callback.fill(&mut [0f32; 128], 1);
        assert_eq!(app.audio.as_ref().unwrap().active(), 0);
        assert!(app.audio.as_ref().unwrap().settled() >= 1);
        app.poll(&ctx);

        assert!(app.submitted.is_empty());
        assert!(app.live.is_none());
        assert!(!app.running);
        assert!(app.last_played.is_none());
        assert_eq!(app.score.tracks[0].name, "Glass");
    }
    #[test]
    fn stopped_and_late_revisions_do_not_restore_playback() {
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        let mut callback = offline_audio(&mut app, 8000);
        app.last_played = Some("old".into());
        app.doc.source = SRC_B.into();
        app.source_changed();
        let draft_b = app.draft;
        let _controls_b = queue_ready(&mut app, 1, draft_b, SRC_B);
        callback.fill(&mut [0f32; 128], 1);
        assert_eq!(app.audio.as_ref().unwrap().active(), 1);
        assert!(app.live.is_none());

        app.stop();
        assert!(app.submitted.is_empty() && app.live.is_none() && !app.running);
        app.poll(&ctx);
        assert!(app.submitted.is_empty() && app.live.is_none() && !app.running);
        assert_eq!(app.last_played.as_deref(), Some("old"));

        app.tx
            .send(Reply::Ready(
                1,
                draft_b,
                Ok((renderer_for(SRC_B, 8000), SRC_B.into())),
            ))
            .unwrap();
        app.poll(&ctx);
        assert!(app.submitted.is_empty() && app.live.is_none() && !app.running);
        assert_eq!(app.last_played.as_deref(), Some("old"));

        callback.fill(&mut [0f32; 128], 1);
        assert_eq!(app.audio.as_ref().unwrap().active(), 0);
        app.poll(&ctx);
        assert!(app.live.is_none() && !app.running);
        app.restore_played(&ctx);
        assert_eq!(app.doc.source, "old");
    }
    #[test]
    fn system_theme_refreshes_score_inks_without_disturbing_the_workspace() {
        use egui::Theme::{Dark, Light};
        use egui::text::{CCursor, CCursorRange};
        const SOURCE: &str = "// λ\ntrack(\"A\",note(\"c4\").gain(0.5));";
        let mut app = Studio::new(&egui::Context::default());
        app.load_document(
            Project::new(SOURCE),
            Some(format!("{}.tide", "λé".repeat(80)).into()),
        );
        let score = app.score.clone();
        app.performance.visible = true;
        let mut h = Harness::builder()
            .with_size(egui::vec2(960., 640.))
            .with_context_setup(theme::install)
            .build_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        let ctx = h.ctx.clone();
        ctx.set_theme(egui::ThemePreference::System);
        h.run();
        let stop = h.get_by_label("Stop").rect();
        let selection = CCursorRange::two(CCursor::new(5), CCursor::new(10));
        h.state_mut().select(&ctx, selection, true);
        h.state_mut().open_search(&ctx, true);
        h.state_mut().running = true;
        h.state_mut().progress = Some(100);
        let layout = |app: &Studio| app.editor_state.layout.as_ref().unwrap().galley.clone();
        let luminance = |color: Color32| {
            let c = egui::Rgba::from(color);
            0.2126 * c.r() + 0.7152 * c.g() + 0.0722 * c.b()
        };
        for system in [Some(Dark), Some(Light), Some(Dark), None] {
            h.input_mut().system_theme = system;
            h.step();
            let expected = system.unwrap_or(Dark);
            let p = palette(expected == Dark);
            assert_eq!(ctx.theme(), expected);
            let visuals = &ctx.style_of(expected).visuals;
            assert_eq!(
                eframe::App::clear_color(h.state(), visuals),
                p.canvas.to_normalized_gamma_f32()
            );
            let galley = layout(h.state());
            assert_eq!(galley.text(), SOURCE);
            for (token, ink) in [("gain", p.call), ("\"c4\"", p.string)] {
                let section = galley
                    .job
                    .sections
                    .iter()
                    .find(|s| {
                        &SOURCE[usize::from(s.byte_range.start)..usize::from(s.byte_range.end)]
                            == token
                    })
                    .unwrap();
                assert_eq!(section.format.color, ink);
                let a = luminance(ink);
                let b = luminance(p.canvas);
                assert!((a.max(b) + 0.05) / (a.min(b) + 0.05) >= 4.5);
            }
            assert!(Arc::ptr_eq(&score, &h.state().score));
            assert_eq!(h.state().doc.source, SOURCE);
            assert_eq!(h.state().editor_state.last, Some(selection));
            assert!(h.state().search_focused(&ctx));
            assert_eq!(stop, h.get_by_label("Stop").rect());
            let mut right = 0.;
            for name in [
                "File",
                "Examples",
                "View",
                "Scenes",
                "Apply",
                "Stop",
                "Record",
                "Samples",
                "Export 100%",
            ] {
                let rect = h.get_by_label(name).rect();
                assert!(
                    rect.left() >= right && rect.right() <= 960.,
                    "{name}: {rect:?}"
                );
                right = rect.right();
            }
            let editor = h.get_by_label("Score").rect();
            assert!(editor.top() >= h.get_by_label("Replace all").rect().bottom());
            assert!(editor.right() <= h.get_by_label("Master").rect().left());
            assert!(editor.bottom() <= h.get_by_label("Arrangement").rect().top());
            h.input_mut().system_theme = system;
            h.step();
            assert!(Arc::ptr_eq(&galley, &layout(h.state())));
        }
    }

    #[test]
    #[ignore]
    fn perf_workspace() {
        use std::time::{Duration, Instant};

        // Time what eframe does on the CPU each frame: the UI pass plus
        // tessellation, without GPU upload or paint. The kittest harness is
        // not used here: it always enables AccessKit, which only runs in the
        // app while assistive technology is connected, and skips tessellation.
        let prism = include_str!("../examples/prism.rhai");
        let long = format!("{prism}\n{}", "// line 0123456789\n".repeat(500));
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(960., 640.),
            )),
            ..Default::default()
        };
        for (name, source) in [
            ("prism", prism),
            ("long", long.as_str()),
            ("dense", r#"length(64);track("Dense",note("a4*128"));"#),
        ] {
            for (mode, accesskit) in [("app", false), ("accesskit", true)] {
                let ctx = egui::Context::default();
                if accesskit {
                    ctx.enable_accesskit();
                }
                let mut app = Studio::new(&ctx);
                app.load_document(Project::new(source), None);
                app.workspace = Workspace::Split;
                app.performance.visible = true;
                app.running = true;
                let mut frame = || {
                    let output = ctx.run_ui(input(), |ui| app.draw(ui));
                    std::hint::black_box(ctx.tessellate(output.shapes, output.pixels_per_point));
                };
                for _ in 0..20 {
                    frame();
                }
                let mut count = 0;
                let mut times = [0.; 5];
                for batch in &mut times {
                    let start = Instant::now();
                    let mut n = 0;
                    while start.elapsed() < Duration::from_millis(5) {
                        frame();
                        n += 1;
                    }
                    *batch = start.elapsed().as_secs_f64() * 1e6 / n as f64;
                    count += n;
                }
                times.sort_by(f64::total_cmp);
                println!(
                    "workspace-{name}-{mode} CPU us/frame median={:.3} min={:.3} max={:.3} n={count} batches=5",
                    times[2], times[0], times[4]
                );
            }
        }
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        let _callback = offline_audio(&mut app, 8000);
        let before = app.generation;
        for i in 0..10 {
            app.audition(&ctx, i % 4);
        }
        println!("stopped ruler preparations={}", app.generation - before);
    }

    #[test]
    fn layout_cache_and_transport_stay_in_sync() {
        let mut app = Studio::new(&egui::Context::default());
        app.load_document(Project::new("// λ\ntrack(\"A\",note(\"c4\"));"), None);
        let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        let layout = |app: &Studio| app.editor_state.layout.as_ref().unwrap().galley.clone();
        let initial = layout(h.state());
        let stop = h.get_by_label("Stop").rect();
        let y = h.ctx.read_response(editing::draft_id()).unwrap().rect.top();
        h.state_mut().running = true;
        h.state_mut().progress = Some(100);
        h.state_mut().path = Some(format!("{}.tide", "λé".repeat(80)).into());
        h.run();
        assert_eq!(stop, h.get_by_label("Stop").rect());
        assert!(Arc::ptr_eq(&initial, &layout(h.state())));
        let app = h.state_mut();
        app.doc.source = app.doc.source.replace("c4", "?4");
        app.source_changed();
        app.diagnostic = Some(compile(&app.doc.source).unwrap_err());
        h.run();
        assert_eq!(
            h.ctx.read_response(editing::draft_id()).unwrap().rect.top(),
            y
        );
        assert!(layout(h.state()).text().contains("?4"));
        assert_eq!(h.state().editor_state.line_starts, [0, 5]);
        h.state_mut().editor_state.font = 22.;
        h.run();
        assert!(layout(h.state()).size().y > initial.size().y);
        h.ctx
            .style_mut_of(h.ctx.theme(), |s| s.spacing.item_spacing.x = 11.);
        h.run();
        assert_eq!(
            h.state()
                .editor_state
                .layout
                .as_ref()
                .unwrap()
                .style
                .spacing
                .item_spacing
                .x,
            11.
        );
        h.ctx.set_pixels_per_point(1.5);
        h.run();
        assert_eq!(h.state().editor_state.layout.as_ref().unwrap().scale, 1.5);
    }
    #[test]
    fn hidden_draft_retains_selection_loop_and_undo() {
        let mut app = Studio::new(&egui::Context::default());
        app.selection = Some(0..1);
        app.loop_enabled = true;
        let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        let ctx = h.ctx.clone();
        let before = h.state().doc.source.clone();
        h.state_mut().replace_selection(&ctx, "// λ");
        h.run();
        h.state_mut().open_search(&ctx, true);
        h.run();
        for view in [Workspace::Score, Workspace::Mix, Workspace::Arrangement] {
            h.state_mut().toggle_workspace(view);
            h.run();
            if !view.editor() {
                assert!(!h.state().search_focused(&ctx));
            }
            assert!(h.state().dirty && h.state().loop_enabled);
            assert_eq!(h.state().selection, Some(0..1));
            assert_eq!(h.state().selected_track.as_deref(), Some("Glass"));
        }
        h.state_mut().toggle_workspace(Workspace::Arrangement);
        h.run();
        h.get_by_label("Replace all");
        h.key_press(Key::Escape);
        h.run();
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(h.state().doc.source, before);
    }
    #[test]
    fn rack_routes_edits_to_the_selected_track_without_changing_the_draft() {
        let app = Studio::new(&egui::Context::default());
        let draft = app.draft;
        let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        h.get_all_by_label("FX").nth(1).unwrap().click();
        h.run();
        assert!(!h.state().dirty);
        h.get_all_by_label("Off").nth(1).unwrap().click();
        h.run();
        let app = h.state();
        let name = &app.score.tracks[1].name;
        assert!(
            app.doc.mix[name]
                .fx
                .enabled
                .contains(&tidebox::effects::Effect::Delay)
        );
        assert!(app.doc.mix["Glass"].fx.is_empty());
        assert!(app.dirty);
        assert_eq!(app.draft, draft);
        h.get_all_by_label("Draw").next().unwrap().click();
        h.run();
        let app = h.state();
        assert!(app.fx_panel.is_none() && app.automation.open(1));
        assert_eq!(app.selected_track.as_ref(), Some(&app.score.tracks[1].name));
        assert!(app.doc.mix[&app.score.tracks[1].name].fx.curves.is_empty());
    }

    #[test]
    fn mixer_and_guard() {
        let mut app = Studio::new(&egui::Context::default());
        app.set_root(Some("samples".into()));
        app.set_root(Some("samples".into()));
        assert_eq!(app.draft, 2);
        assert!(!app.dirty);
        let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        assert!(!h.state().dirty);
        h.get_all_by_label("M").next().unwrap().click();
        h.run();
        assert!(h.state().doc.mix["Glass"].mute);
        h.get_all_by_label("S").next().unwrap().click();
        h.run();
        assert!(h.state().doc.mix["Glass"].solo);
        assert_eq!(h.state().draft, 2);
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

    #[test]
    fn stopped_ruler_requests_coalesce_into_one_preparation() {
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        let mut callback = offline_audio(&mut app, 8000);
        app.doc.source = SRC_B.into();
        app.source_changed();
        let draft = app.draft;
        let before = app.generation;
        app.begin_play(0);
        assert_eq!(app.generation, before + 1);
        assert_eq!(app.preparing_cycle, Some(0));
        assert_eq!(app.requested, Some(draft));
        for cycle in [1, 3, 2] {
            app.audition(&ctx, cycle);
            assert_eq!(app.generation, before + 1);
            assert_eq!(app.preparing_cycle, Some(cycle));
        }
        assert_eq!(app.requested, Some(draft));
        let generation = app.generation;
        app.tx
            .send(Reply::Ready(
                generation,
                draft,
                Ok((renderer_for(SRC_B, 8000), SRC_B.into())),
            ))
            .unwrap();
        app.poll(&ctx);
        assert_eq!(app.preparing_cycle, None);
        assert_eq!(app.submitted.len(), 1);
        callback.fill(&mut [0f32; 128], 1);
        app.poll(&ctx);
        assert_eq!(app.audio.as_ref().unwrap().position(), 32128);
        assert_eq!(app.last_played.as_deref(), Some(SRC_B));
        assert!(app.running);
        assert_eq!(app.score.tracks[0].name, "Bravo");
    }

    #[test]
    fn stopped_ruler_admits_new_preparations_after_stop_edits_root_and_submission() {
        let ctx = egui::Context::default();

        {
            let mut app = Studio::new(&ctx);
            let _callback = offline_audio(&mut app, 8000);
            app.doc.source = SRC_B.into();
            app.source_changed();
            let draft = app.draft;
            app.begin_play(2);
            let old = app.generation;
            app.stop();
            let stopped = app.generation;
            app.tx
                .send(Reply::Ready(
                    old,
                    draft,
                    Ok((renderer_for(SRC_B, 8000), SRC_B.into())),
                ))
                .unwrap();
            app.poll(&ctx);
            assert_eq!(app.preparing_cycle, None);
            assert_eq!(app.requested, None);
            assert!(app.submitted.is_empty());
            assert!(app.live.is_none());
            assert!(!app.running);
            assert_eq!(app.audio.as_ref().unwrap().position(), 0);
            app.audition(&ctx, 1);
            assert_eq!(app.generation, stopped + 1);
            assert_eq!(app.preparing_cycle, Some(1));
            assert_eq!(app.requested, Some(draft));
            assert!(!app.running);
            app.stop();
        }

        {
            let mut app = Studio::new(&ctx);
            let _callback = offline_audio(&mut app, 8000);
            app.doc.source = SRC_B.into();
            app.source_changed();
            app.begin_play(0);
            let before = app.generation;
            app.doc.source = SRC_C.into();
            app.source_changed();
            let draft = app.draft;
            app.audition(&ctx, 2);
            assert_eq!(app.generation, before + 1);
            assert_eq!(app.preparing_cycle, Some(2));
            assert_eq!(app.requested, Some(draft));
            app.stop();
        }

        {
            let mut app = Studio::new(&ctx);
            let _callback = offline_audio(&mut app, 8000);
            app.doc.source = SRC_B.into();
            app.source_changed();
            app.begin_play(0);
            let before = app.generation;
            app.set_root(Some("samples".into()));
            let draft = app.draft;
            app.audition(&ctx, 2);
            assert_eq!(app.generation, before + 1);
            assert_eq!(app.preparing_cycle, Some(2));
            assert_eq!(app.requested, Some(draft));
            app.stop();
        }

        {
            let mut app = Studio::new(&ctx);
            let _callback = offline_audio(&mut app, 8000);
            app.doc.source = SRC_B.into();
            app.source_changed();
            let draft = app.draft;
            let controls = queue_ready(&mut app, 1, draft, SRC_B);
            assert!(Arc::ptr_eq(&app.submitted[0].controls, &controls));
            assert_eq!(app.preparing_cycle, None);
            assert!(!app.running);
            let before = app.generation;
            app.audition(&ctx, 2);
            assert_eq!(app.generation, before + 1);
            assert_eq!(app.preparing_cycle, Some(2));
            assert_eq!(app.requested, Some(draft));
            assert_eq!(app.submitted.len(), 1);
            app.stop();
        }
    }

    #[test]
    fn stopped_ruler_clamps_cycles_and_ignores_duplicate_completion() {
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        let mut callback = offline_audio(&mut app, 8000);
        app.doc.source = SRC_B.into();
        app.source_changed();
        let draft = app.draft;
        app.begin_play(0);
        let generation = app.generation;
        app.audition(&ctx, 99);
        assert_eq!(app.generation, generation);
        assert_eq!(app.preparing_cycle, Some(99));
        app.tx
            .send(Reply::Ready(
                generation,
                draft,
                Ok((renderer_for(SRC_B, 8000), SRC_B.into())),
            ))
            .unwrap();
        app.poll(&ctx);
        assert_eq!(app.preparing_cycle, None);
        assert_eq!(app.submitted.len(), 1);
        app.tx
            .send(Reply::Ready(
                generation,
                draft,
                Ok((renderer_for(SRC_C, 8000), SRC_C.into())),
            ))
            .unwrap();
        app.poll(&ctx);
        assert_eq!(app.submitted.len(), 1);
        callback.fill(&mut [0f32; 128], 1);
        app.poll(&ctx);
        assert_eq!(app.audio.as_ref().unwrap().position(), 48128);
        assert_eq!(app.last_played.as_deref(), Some(SRC_B));
        assert_eq!(app.score.tracks[0].name, "Bravo");
    }

    #[test]
    fn failed_preparation_clears_and_retry_is_admitted() {
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        let mut callback = offline_audio(&mut app, 8000);
        app.doc.source = SRC_B.into();
        app.source_changed();
        let draft = app.draft;
        app.begin_play(0);
        let failed = app.generation;
        app.tx
            .send(Reply::Ready(failed, draft, Err("bad".into())))
            .unwrap();
        app.poll(&ctx);
        assert_eq!(
            app.diagnostic.as_ref().map(|d| d.message.as_str()),
            Some("bad")
        );
        assert_eq!(app.preparing_cycle, None);
        assert_eq!(app.requested, None);
        assert!(app.submitted.is_empty());
        assert!(!app.running);

        app.audition(&ctx, 1);
        let retry = app.generation;
        assert_eq!(retry, failed + 1);
        assert_eq!(app.preparing_cycle, Some(1));
        assert_eq!(app.requested, Some(draft));
        assert!(app.diagnostic.is_none());
        app.tx
            .send(Reply::Ready(
                retry,
                draft,
                Ok((renderer_for(SRC_B, 8000), SRC_B.into())),
            ))
            .unwrap();
        app.poll(&ctx);
        assert_eq!(app.preparing_cycle, None);
        assert_eq!(app.submitted.len(), 1);
        callback.fill(&mut [0f32; 128], 1);
        app.poll(&ctx);
        assert_eq!(app.audio.as_ref().unwrap().position(), 16128);
        assert_eq!(app.last_played.as_deref(), Some(SRC_B));
        assert!(app.running);
    }

    #[test]
    fn running_ruler_seek_does_not_start_preparation() {
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        let mut callback = offline_audio(&mut app, 8000);
        app.doc.source = SRC_B.into();
        app.source_changed();
        let draft = app.draft;
        app.begin_play(0);
        let generation = app.generation;
        app.tx
            .send(Reply::Ready(
                generation,
                draft,
                Ok((renderer_for(SRC_B, 8000), SRC_B.into())),
            ))
            .unwrap();
        app.poll(&ctx);
        callback.fill(&mut [0f32; 128], 1);
        app.poll(&ctx);
        assert!(app.running);
        assert_eq!(app.audio.as_ref().unwrap().position(), 128);
        let live = app.live.as_ref().unwrap().1.clone();
        app.audition(&ctx, 2);
        assert_eq!(app.generation, generation);
        assert_eq!(app.preparing_cycle, None);
        assert_eq!(app.requested, None);
        assert!(app.submitted.is_empty());
        callback.fill(&mut [0f32; 128], 1);
        assert_eq!(app.audio.as_ref().unwrap().position(), 32128);
        app.poll(&ctx);
        assert!(Arc::ptr_eq(&app.live.as_ref().unwrap().1, &live));
        assert_eq!(app.last_played.as_deref(), Some(SRC_B));
        assert!(app.running);
    }

    #[test]
    fn stale_draft_and_root_completions_are_rejected() {
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        let _callback = offline_audio(&mut app, 8000);
        app.doc.source = SRC_B.into();
        app.source_changed();
        let draft_b = app.draft;
        let score = app.score.clone();
        app.begin_play(0);
        let generation = app.generation;
        app.doc.source = SRC_C.into();
        app.source_changed();
        let draft_c = app.draft;
        assert_ne!(draft_b, draft_c);
        app.tx
            .send(Reply::Ready(
                generation,
                draft_b,
                Ok((renderer_for(SRC_B, 8000), SRC_B.into())),
            ))
            .unwrap();
        app.poll(&ctx);
        assert_eq!(app.preparing_cycle, None);
        assert_eq!(app.requested, None);
        assert!(app.submitted.is_empty());
        assert!(app.live.is_none());
        assert!(!app.running);
        assert!(Arc::ptr_eq(&app.score, &score));

        app.begin_play(0);
        let generation = app.generation;
        app.set_root(Some("samples".into()));
        let draft_r = app.draft;
        assert_ne!(draft_c, draft_r);
        app.tx
            .send(Reply::Ready(
                generation,
                draft_c,
                Ok((renderer_for(SRC_C, 8000), SRC_C.into())),
            ))
            .unwrap();
        app.poll(&ctx);
        assert_eq!(app.preparing_cycle, None);
        assert_eq!(app.requested, None);
        assert!(app.submitted.is_empty());
        assert!(app.live.is_none());
        assert!(!app.running);
        assert!(Arc::ptr_eq(&app.score, &score));
    }

    #[test]
    fn stale_completions_preserve_newer_preparation_and_audible_revision() {
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        let mut callback = offline_audio(&mut app, 8000);
        app.doc.source = SRC_B.into();
        app.source_changed();
        let draft = app.draft;
        app.begin_play(0);
        let stale = app.generation;
        app.begin_play(1);
        let current = app.generation;
        assert_eq!(app.preparing_cycle, Some(1));
        app.tx
            .send(Reply::Ready(
                stale,
                draft,
                Ok((renderer_for(SRC_C, 8000), SRC_C.into())),
            ))
            .unwrap();
        app.poll(&ctx);
        assert_eq!(app.generation, current);
        assert_eq!(app.preparing_cycle, Some(1));
        assert_eq!(app.requested, Some(draft));
        assert!(app.submitted.is_empty());
        assert_eq!(app.audio.as_ref().unwrap().active(), 0);
        app.tx
            .send(Reply::Ready(
                current,
                draft,
                Ok((renderer_for(SRC_B, 8000), SRC_B.into())),
            ))
            .unwrap();
        app.poll(&ctx);
        assert_eq!(app.preparing_cycle, None);
        assert_eq!(app.submitted.len(), 1);
        callback.fill(&mut [0f32; 128], 1);
        app.poll(&ctx);
        assert!(app.running);
        let position = app.audio.as_ref().unwrap().position();
        assert_eq!(position, 16128);
        let live = app.live.as_ref().unwrap().1.clone();
        let active = app.audio.as_ref().unwrap().active();
        assert_eq!(active, current);

        app.begin_play(2);
        let newer = app.generation;
        app.tx
            .send(Reply::Ready(
                stale,
                draft,
                Ok((renderer_for(SRC_C, 8000), SRC_C.into())),
            ))
            .unwrap();
        app.poll(&ctx);
        assert_eq!(app.generation, newer);
        assert_eq!(app.preparing_cycle, Some(2));
        assert!(app.submitted.is_empty());
        assert!(Arc::ptr_eq(&app.live.as_ref().unwrap().1, &live));
        assert_eq!(app.last_played.as_deref(), Some(SRC_B));
        assert_eq!(app.audio.as_ref().unwrap().active(), active);
        assert_eq!(app.audio.as_ref().unwrap().position(), position);
        assert!(app.running);
    }

    #[test]
    fn ruler_clicks_coalesce_and_seek_through_draw() {
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        app.load_document(Project::new(SRC_B), None);
        let mut callback = offline_audio(&mut app, 8000);
        app.workspace = Workspace::Split;
        app.begin_play(0);
        let draft = app.draft;
        let before = app.generation;
        let mut h = Harness::builder()
            .with_size(egui::vec2(960., 640.))
            .build_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        let header = h.get_by_label("Arrangement").rect();
        let x = 628.;
        let hint = "Click a cycle to play · drag either way to select · Loop repeats the range";
        let ruler_y = (0..80)
            .map(|offset| header.center().y + 16. + offset as f32)
            .find(|&y| {
                h.event(egui::Event::PointerMoved(egui::pos2(x, y)));
                h.step();
                h.state().hint == Some(hint)
            })
            .expect("timeline ruler hit area");
        h.event(egui::Event::PointerMoved(egui::pos2(x, ruler_y)));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: egui::pos2(x, ruler_y),
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::default(),
            });
        }
        h.run();
        assert_eq!(h.state().generation, before);
        assert_eq!(h.state().preparing_cycle, Some(2));
        assert_eq!(h.state().requested, Some(draft));
        let generation = h.state().generation;
        h.state_mut()
            .tx
            .send(Reply::Ready(
                generation,
                draft,
                Ok((renderer_for(SRC_B, 8000), SRC_B.into())),
            ))
            .unwrap();
        h.step();
        assert_eq!(h.state().preparing_cycle, None);
        assert_eq!(h.state().submitted.len(), 1);
        callback.fill(&mut [0f32; 128], 1);
        let ctx = h.ctx.clone();
        h.state_mut().poll(&ctx);
        assert_eq!(h.state().audio.as_ref().unwrap().position(), 32128);
        assert_eq!(h.state().last_played.as_deref(), Some(SRC_B));
        assert!(h.state().running);
        let live = h.state().live.as_ref().unwrap().1.clone();

        h.event(egui::Event::PointerMoved(egui::pos2(428., ruler_y)));
        for pressed in [true, false] {
            h.event(egui::Event::PointerButton {
                pos: egui::pos2(428., ruler_y),
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: Modifiers::default(),
            });
        }
        h.run();
        assert_eq!(h.state().generation, generation);
        assert_eq!(h.state().preparing_cycle, None);
        assert!(Arc::ptr_eq(&h.state().live.as_ref().unwrap().1, &live));
        callback.fill(&mut [0f32; 128], 1);
        assert_eq!(h.state().audio.as_ref().unwrap().position(), 16128);
    }
}

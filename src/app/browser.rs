use super::*;
use samples::{Bank, Origin};
use tidebox::engine::PreviewVoice;

fn cell(ui: &mut Ui, width: f32, text: impl Into<egui::WidgetText>) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 28.), egui::Sense::hover());
    column_label(ui, rect, text)
}

#[derive(Default)]
pub(super) struct SampleBrowser {
    banks: Vec<Bank>,
    selected: usize,
    filter: String,
    filtered: Vec<usize>,
    filename: Option<String>,
    loading: bool,
    needed: Option<Result<String, String>>,
    error: Option<String>,
    fetching: bool,
}
impl SampleBrowser {
    fn filter_banks(&mut self) {
        let filter = self.filter.to_ascii_lowercase();
        self.filtered.clear();
        self.filtered
            .extend(self.banks.iter().enumerate().filter_map(|(i, b)| {
                (filter.is_empty() || b.name.to_ascii_lowercase().contains(&filter)).then_some(i)
            }));
        if !self.filtered.contains(&self.selected) {
            self.selected = self.filtered.first().copied().unwrap_or(usize::MAX);
        }
    }
}
#[derive(Default)]
pub(super) struct BrowserJobs {
    version: u64,
    action: u64,
    scanning: bool,
    decoding: bool,
    scan_pending: bool,
    pending: Option<Request>,
}
struct Request {
    name: String,
    filename: String,
    origin: Origin,
    index: usize,
    rate: Option<u32>,
}
pub(super) enum ResultMsg {
    Catalog(u64, Result<Vec<Bank>, String>, Result<String, String>),
    Row(u64, Result<Row, String>),
    Fetched(u64, Result<(), String>),
}
pub(super) enum Row {
    Insert(String),
    Listen(Box<PreviewVoice>),
    Changed,
}
impl Request {
    fn run(self, root: Option<&std::path::Path>, master: f32) -> Result<Row, String> {
        let Some(expr) =
            samples::resolve_entry(root, &self.name, self.origin, self.index, &self.filename)?
        else {
            return Ok(Row::Changed);
        };
        let Some(rate) = self.rate else {
            return Ok(Row::Insert(expr));
        };
        let src = format!("length(1);track(\"Preview\",{expr});");
        let score = compile(&src).map_err(|e| e.message)?;
        let prepared = samples::prepare(score.into(), root, false)?;
        Ok(Row::Listen(Box::new(PreviewVoice::new(
            prepared, rate, master,
        )?)))
    }
}
impl Studio {
    pub(super) fn stop_audition(&mut self) {
        self.browser_jobs.action += 1;
        self.browser_jobs.pending = None;
        if let Some(b) = &mut self.browser {
            b.loading = false;
        }
        if let Some(a) = &mut self.audio {
            a.stop_preview();
        }
    }
    pub(super) fn close_browser(&mut self) {
        self.stop_audition();
        self.browser_jobs.version += 1;
        self.browser_jobs.scan_pending = false;
        self.browser = None;
    }
    pub(super) fn refresh_browser(&mut self) {
        self.stop_audition();
        self.browser_jobs.version += 1;
        self.browser_jobs.scan_pending = true;
        let b = self.browser.get_or_insert_default();
        b.error = None;
        b.banks.clear();
        b.filtered.clear();
        b.filename = None;
        b.selected = 0;
        b.needed = None;
        b.fetching = false;
    }
    fn browser_job(&self, ctx: &egui::Context, job: impl FnOnce() -> ResultMsg + Send + 'static) {
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(Reply::Browser(job()));
            ctx.request_repaint();
        });
    }
    fn run_browser_jobs(&mut self, ctx: &egui::Context) {
        if !self.browser_jobs.scanning && std::mem::take(&mut self.browser_jobs.scan_pending) {
            self.browser_jobs.scanning = true;
            let (version, source, root) = (
                self.browser_jobs.version,
                self.doc.source.clone(),
                self.root.clone(),
            );
            self.browser_job(ctx, move || {
                let catalog = samples::catalog(root.as_deref());
                let needed = compile(&source)
                    .map(|s| {
                        samples::required(&s)
                            .into_iter()
                            .collect::<Vec<_>>()
                            .join(", ")
                    })
                    .map_err(|e| e.message);
                ResultMsg::Catalog(version, catalog, needed)
            });
        }
        if !self.browser_jobs.decoding
            && let Some(request) = self.browser_jobs.pending.take()
        {
            self.browser_jobs.decoding = true;
            let (id, root, master) = (self.browser_jobs.action, self.root.clone(), self.doc.master);
            self.browser_job(ctx, move || {
                ResultMsg::Row(id, request.run(root.as_deref(), master))
            });
        }
    }
    pub(super) fn browser_result(&mut self, ctx: &egui::Context, result: ResultMsg) {
        match result {
            ResultMsg::Catalog(v, catalog, needed) => {
                self.browser_jobs.scanning = false;
                if v == self.browser_jobs.version
                    && let Some(b) = &mut self.browser
                {
                    b.needed = Some(needed);
                    match catalog {
                        Ok(banks) => {
                            b.banks = banks;
                            b.filter_banks();
                        }
                        Err(e) => b.error = Some(e),
                    }
                }
            }
            ResultMsg::Row(id, row) => {
                self.browser_jobs.decoding = false;
                if id != self.browser_jobs.action || self.browser.is_none() {
                    return;
                }
                self.browser.as_mut().unwrap().loading = false;
                match row {
                    Ok(Row::Insert(text)) => {
                        self.close_browser();
                        self.replace_selection(ctx, &text);
                        self.editor_state.focus = true;
                    }
                    Ok(Row::Listen(voice)) => {
                        if let Some(a) = &mut self.audio {
                            a.preview(voice);
                        }
                    }
                    Ok(Row::Changed) => {
                        self.refresh_browser();
                        self.browser.as_mut().unwrap().error =
                            Some("Bank changed; choose a sample again".into());
                    }
                    Err(e) => self.browser.as_mut().unwrap().error = Some(e),
                }
            }
            ResultMsg::Fetched(v, result) => {
                if v == self.browser_jobs.version
                    && let Some(b) = &mut self.browser
                {
                    b.fetching = false;
                    match result {
                        Ok(()) => self.refresh_browser(),
                        Err(e) => b.error = Some(e),
                    }
                }
            }
        }
    }
    pub(super) fn sample_dialog(&mut self, ctx: &egui::Context) {
        let Some(b) = &mut self.browser else { return };
        let mut close = false;
        let mut stop = false;
        let mut refresh = false;
        let mut fetch = false;
        let mut root = None;
        let mut action = None;
        let playing = self.audio.as_ref().is_some_and(Audio::previewing);
        modal(ctx, "samples", |ui| {
            let p = palette(ui.visuals().dark_mode);
            ui.set_width(708.);
            let height = (ctx.content_rect().height() - 374.).clamp(120., 390.);
            ui.heading("Sample banks");
            let needed = match &b.needed {
                None => "Scanning…",
                Some(Ok(s)) if s.is_empty() => "synths only",
                Some(Ok(s) | Err(s)) => s,
            };
            let failed = matches!(b.needed, Some(Err(_)));
            let text = if failed {
                format!("Draft error: {needed}")
            } else {
                format!("Needed: {needed}")
            };
            ui.add(
                egui::Label::new(egui::RichText::new(text).color(if failed {
                    p.danger
                } else {
                    p.muted
                }))
                .truncate(),
            )
            .on_hover_text(needed);
            let path = self
                .root
                .as_ref()
                .map_or("No local root".into(), |p| p.display().to_string());
            ui.horizontal(|ui| {
                cell(ui, 452., &path).on_hover_text(&path);
                if ui.button("Choose root…").clicked()
                    && let Some(p) = rfd::FileDialog::new().pick_folder()
                {
                    root = Some(Some(p));
                }
                if ui
                    .add_enabled(self.root.is_some(), egui::Button::new("Clear"))
                    .clicked()
                {
                    root = Some(None);
                }
                refresh = ui.button("Refresh").clicked();
            });
            ui.separator();
            ui.allocate_ui_with_layout(
                egui::vec2(708., height),
                egui::Layout::left_to_right(egui::Align::Min),
                |ui| {
                    ui.vertical(|ui| {
                        ui.set_width(212.);
                        ui.set_height(height);
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut b.filter)
                                    .hint_text("Search banks")
                                    .desired_width(198.),
                            )
                            .changed()
                        {
                            b.filter_banks();
                        }
                        egui::ScrollArea::vertical()
                            .id_salt("bank_names")
                            .max_height(height - 36.)
                            .show_rows(ui, 28., b.filtered.len(), |ui, rows| {
                                for j in rows {
                                    let i = b.filtered[j];
                                    let bank = &b.banks[i];
                                    ui.horizontal(|ui| {
                                        let (badge, color) = if bank.origin == Origin::Local {
                                            ("Local", p.success)
                                        } else {
                                            ("Cache", p.warning)
                                        };
                                        ui.add_sized(
                                            [44., 26.],
                                            egui::Label::new(
                                                egui::RichText::new(badge).small().color(color),
                                            ),
                                        );
                                        if ui
                                            .add_sized(
                                                [148., 28.],
                                                egui::Button::selectable(
                                                    b.selected == i,
                                                    (&bank.name, egui::Atom::grow()),
                                                )
                                                .truncate(),
                                            )
                                            .on_hover_text(&bank.name)
                                            .clicked()
                                        {
                                            b.selected = i;
                                            stop = true;
                                            b.filename = None;
                                            b.error = None;
                                        }
                                    });
                                }
                            });
                    });
                    ui.separator();
                    ui.vertical(|ui| {
                        ui.set_width(464.);
                        ui.set_height(height);
                        let Some(bank) = b.banks.get(b.selected) else {
                            if b.needed.is_none() {
                                ui.weak("Reading banks…");
                            } else if b.banks.is_empty() {
                                ui.weak("Choose a sample root");
                            } else {
                                ui.weak("No matching banks");
                                if ui.button("Clear search").clicked() {
                                    b.filter.clear();
                                    b.filter_banks();
                                }
                            }
                            return;
                        };
                        let count = bank.entries.len();
                        let unit = if count == 1 { "sample" } else { "samples" };
                        cell(
                            ui,
                            460.,
                            egui::RichText::new(format!("{}  ·  {count} {unit}", bank.name))
                                .strong(),
                        )
                        .on_hover_text(&bank.name);
                        if let Some(e) = &bank.problem {
                            ui.add(
                                egui::Label::new(egui::RichText::new(e).color(p.danger)).truncate(),
                            )
                            .on_hover_text(e);
                        }
                        egui::ScrollArea::vertical()
                            .id_salt(("entries", b.selected))
                            .max_height(height - if bank.problem.is_some() { 64. } else { 36. })
                            .show_rows(ui, 28., bank.entries.len(), |ui, rows| {
                                for i in rows {
                                    let row = &bank.entries[i];
                                    ui.horizontal(|ui| {
                                        ui.add_sized(
                                            [40., 28.],
                                            egui::Label::new(
                                                egui::RichText::new(row.index.to_string())
                                                    .monospace(),
                                            ),
                                        );
                                        let reason =
                                            row.unavailable.as_ref().or(bank.problem.as_ref());
                                        let label = if let Some(e) = reason {
                                            egui::RichText::new(format!("{}  ·  {e}", row.filename))
                                                .color(p.danger)
                                        } else {
                                            egui::RichText::new(&row.filename)
                                        };
                                        cell(ui, 244., label).on_hover_ui(|ui| {
                                            ui.label(&row.filename);
                                            if let Some(e) = reason {
                                                ui.colored_label(p.danger, e);
                                            }
                                        });
                                        ui.add_enabled_ui(reason.is_none(), |ui| {
                                            if ui.button("Audition").clicked() {
                                                action = Some((i, true));
                                            }
                                            if ui
                                                .button("Insert")
                                                .on_hover_ui(|ui| {
                                                    if let Some(expr) = bank.expression(i) {
                                                        ui.monospace(expr);
                                                    }
                                                })
                                                .clicked()
                                            {
                                                action = Some((i, false));
                                            }
                                        });
                                    });
                                }
                            });
                    });
                },
            );
            ui.separator();
            ui.horizontal(|ui| {
                let state = if b.loading {
                    "Loading"
                } else if playing {
                    "Auditioning"
                } else {
                    ""
                };
                let filename = b.filename.as_deref().unwrap_or("");
                let line = if let Some(e) = &b.error {
                    format!("{e}  {filename}")
                } else {
                    format!("{state}  {filename}")
                };
                cell(
                    ui,
                    570.,
                    egui::RichText::new(&line).color(if b.error.is_some() {
                        p.danger
                    } else {
                        p.success
                    }),
                )
                .on_hover_text(&line);
                if playing || b.loading {
                    stop |= ui.button("Stop preview").clicked();
                }
            });
            ui.horizontal(|ui| {
                ui.hyperlink_to(
                    format!("Dirt-Samples · {}", &samples::REV[..8]),
                    format!(
                        "https://github.com/tidalcycles/Dirt-Samples/tree/{}",
                        samples::REV
                    ),
                )
                .on_hover_text(format!("{}{}", samples::ORIGIN, samples::REV));
                ui.weak("Check sample rights before use or distribution.");
            });
            footer(ui, |ui| {
                close = ui.add(primary(p, "Close")).clicked();
                let enabled = matches!(&b.needed,Some(Ok(s)) if !s.is_empty()) && !b.fetching;
                fetch = ui
                    .add_enabled(
                        enabled,
                        egui::Button::new(if b.fetching {
                            "Fetching…"
                        } else {
                            "Fetch used Dirt samples"
                        }),
                    )
                    .clicked();
            });
        });
        if close {
            self.close_browser();
            self.editor_state.focus = self.workspace.editor();
            return;
        }
        if stop {
            self.stop_audition();
        }
        if let Some(root) = root {
            self.set_root(root);
            refresh = true;
        }
        if refresh {
            self.refresh_browser();
        } else if fetch {
            self.browser.as_mut().unwrap().fetching = true;
            let (v, root, src) = (
                self.browser_jobs.version,
                self.root.clone(),
                self.doc.source.clone(),
            );
            self.browser_job(ctx, move || {
                ResultMsg::Fetched(
                    v,
                    compile(&src)
                        .map_err(|e| e.message)
                        .and_then(|s| samples::prepare(s.into(), root.as_deref(), true).map(drop)),
                )
            });
        } else if let Some((index, listen)) = action {
            self.stop_audition();
            let rate = if listen {
                match self.ensure_audio() {
                    Ok(rate) => Some(rate),
                    Err(e) => {
                        self.browser.as_mut().unwrap().error = Some(e);
                        return;
                    }
                }
            } else {
                None
            };
            let b = self.browser.as_mut().unwrap();
            b.error = None;
            let bank = &b.banks[b.selected];
            b.filename = Some(bank.entries[index].filename.clone());
            b.loading = true;
            self.browser_jobs.pending = Some(Request {
                name: bank.name.clone(),
                origin: bank.origin,
                filename: bank.entries[index].filename.clone(),
                index,
                rate,
            });
        }
        self.run_browser_jobs(ctx);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn insertion_after_modal_is_undoable() {
        use egui_kittest::Harness;
        let mut app = Studio::new(&egui::Context::default());
        app.doc.source = "λ!".into();
        app.browser = Some(SampleBrowser::default());
        let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        h.state_mut().editor_state.last = Some(egui::text::CCursorRange::select_all_str("λ!"));
        h.state()
            .tx
            .send(Reply::Browser(ResultMsg::Row(
                0,
                Ok(Row::Insert("s(\"bd:0\")".into())),
            )))
            .unwrap();
        h.run();
        assert!(h.ctx.memory(|m| m.has_focus(editing::draft_id())));
        assert_eq!(h.state().doc.source, "s(\"bd:0\")");
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(h.state().doc.source, "λ!");
    }
    #[test]
    fn cancelled_rows_and_insert() {
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        app.doc.source = "λ!".into();
        app.select(&ctx, egui::text::CCursorRange::select_all_str("λ!"), false);
        app.refresh_browser();
        let id = app.browser_jobs.action;
        app.stop();
        let reply = |id| ResultMsg::Row(id, Ok(Row::Insert("s(\"bd:3\")".into())));
        app.browser_result(&ctx, reply(id));
        assert_eq!(app.doc.source, "λ!");
        app.browser_result(&ctx, reply(app.browser_jobs.action));
        assert_eq!(app.doc.source, "s(\"bd:3\")");
        assert!(app.browser.is_none() && app.dirty && !app.running);
        app.browser_result(&ctx, reply(id));
        assert_eq!(app.draft, 2);
    }
}

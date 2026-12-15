use super::*;
use egui::{Align2, Button, FontId, Label, Rect, RichText, Shape, Stroke, pos2, vec2};

#[derive(Clone, Copy)]
enum Notice {
    Take,
    Recovery,
    Export,
    Audio,
    Xrun,
}

// Let egui lay out the icon and text as one centered, named button.
fn transport_button(
    ui: &mut Ui,
    rect: Rect,
    label: RichText,
    fill: Option<Color32>,
    icon: impl FnOnce(&egui::Painter, egui::Pos2),
) -> egui::Response {
    let id = egui::IdSalt::new("transport-icon");
    let mut button = Button::new((egui::Atom::custom(id, [12., 12.]), label)).min_size(rect.size());
    if let Some(color) = fill {
        button = button.fill(color);
    }
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(
        egui::Layout::centered_and_justified(egui::Direction::TopDown),
    ));
    let output = button.atom_ui(&mut child);
    if let Some(slot) = output.rect(id) {
        icon(child.painter(), slot.center());
    }
    output.response
}

impl Studio {
    pub(super) fn hint(&mut self, r: &egui::Response, text: &'static str) {
        if r.hovered() || r.has_focus() {
            self.hint = Some(text);
        }
    }
    pub(super) fn top(&mut self, ui: &mut Ui) {
        let bounds = ui.max_rect().shrink2(vec2(12., 0.));
        let y = bounds.center().y;
        // Center the transport as a unit, reserving room for both edge groups.
        let start = bounds.center().x - 247.;
        let project = start - bounds.left() - 16.;
        let slot = |x, w, h| Rect::from_center_size(pos2(x + w / 2., y), vec2(w, h));
        let left = bounds.left();
        let p = ui.painter().clone();
        for (i, h) in [9., 17., 12.].into_iter().enumerate() {
            p.rect_filled(
                Rect::from_center_size(pos2(left + 3. + i as f32 * 6., y - 13.), vec2(4., h)),
                2.,
                TEAL,
            );
        }
        let name = format!("{}{}", if self.dirty { "* " } else { "" }, self.name());
        ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(
                    pos2(left + 26., y - 24.),
                    vec2(project - 26., 22.),
                ))
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        )
        .add(Label::new(RichText::new(&name).strong()).truncate())
        .on_hover_ui(|ui| {
            if let Some(path) = &self.path {
                ui.label(path.display().to_string());
            } else {
                ui.label(&name);
            }
        });
        let mut menus = ui.new_child(
            egui::UiBuilder::new().max_rect(Rect::from_min_size(pos2(left, y), vec2(project, 28.))),
        );
        menus.spacing_mut().item_spacing.x = 4.;
        menus.spacing_mut().interact_size.y = 26.;
        self.menus(&mut menus);
        let play = if self.retry {
            "Retry"
        } else if self.running {
            "Apply"
        } else {
            "Play"
        };
        let r = transport_button(
            ui,
            slot(start, 84., 42.),
            RichText::new(play).strong().color(BG),
            Some(TEAL),
            |p, c| {
                p.add(Shape::convex_polygon(
                    vec![c + vec2(-4., -6.), c + vec2(5., 0.), c + vec2(-4., 6.)],
                    BG,
                    Stroke::NONE,
                ));
            },
        );
        self.hint(&r, "Ctrl+Enter  Play the draft or apply at the next cycle");
        if r.clicked() {
            self.play(ui.ctx());
        }
        let stop = transport_button(
            ui,
            slot(start + 90., 76., 42.),
            RichText::new("Stop"),
            None,
            |p, c| {
                p.rect_filled(Rect::from_center_size(c, vec2(10., 10.)), 1., TEXT);
            },
        );
        self.hint(&stop, "Ctrl+.  Stop playback, preview and recording");
        if stop.clicked() {
            self.stop();
        }
        self.record_button(ui, slot(start + 172., 108., 42.));
        let clock = slot(start + 296., 198., 48.);
        p.rect_filled(clock, 4., WELL);
        let position = self.playhead();
        for (x, title, value) in [
            (clock.left() + 46., "BPM", format!("{:.1}", self.score.bpm)),
            (
                clock.right() - 54.,
                "Cycle · beat",
                format!(
                    "{:04}.{}",
                    position as usize + 1,
                    1 + (position.fract() * 4.) as usize
                ),
            ),
        ] {
            p.text(
                pos2(x, y - 12.),
                Align2::CENTER_CENTER,
                title,
                FontId::proportional(12.),
                MUTED,
            );
            p.text(
                pos2(x, y + 7.),
                Align2::CENTER_CENTER,
                value,
                FontId::monospace(20.),
                if self.running { TEAL } else { TEXT },
            );
        }
        p.vline(
            clock.left() + 91.,
            y - 15. ..=y + 15.,
            Stroke::new(1., LINE),
        );
        if self.running {
            let x = clock.right() - 94.;
            p.hline(
                x..=x + 80. * position.fract(),
                y + 20.,
                Stroke::new(2., TEAL),
            );
        }
        if !self.submitted.is_empty() {
            p.vline(
                clock.right() - 5.,
                y - 16. ..=y + 16.,
                Stroke::new(3., GOLD),
            );
        }
        let samples = ui.put(
            slot(bounds.right() - 192., 92., 42.),
            Button::new("Samples"),
        );
        self.hint(&samples, "Browse, audition and insert samples");
        if samples.clicked() {
            self.refresh_browser();
        }
        let export = slot(bounds.right() - 92., 92., 42.);
        if let Some(percent) = self.progress {
            ui.put(
                export,
                Label::new(RichText::new(format!("Export {percent}%")).color(GOLD)),
            );
        } else if self.preview_pending {
            ui.add_enabled_ui(false, |ui| ui.put(export, Button::new("Reading…")));
        } else {
            let r = ui.put(export, Button::new("Export"));
            self.hint(
                &r,
                "Render the whole draft or selected cycles, with optional stems",
            );
            if r.clicked() {
                self.job(ui.ctx(), Job::Preview);
            }
        }
    }
    fn record_button(&mut self, ui: &mut Ui, rect: Rect) {
        let state = self.recording();
        let label = match state {
            RecordingState::Idle => "Record".into(),
            RecordingState::Armed => "End take\nArmed".into(),
            RecordingState::Recording(n) => {
                let s = n / self.audio.as_ref().unwrap().rate as u64;
                format!("End take\nREC {:02}:{:02}", s / 60, s % 60)
            }
            RecordingState::Finishing => "End take\nFinishing".into(),
        };
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
        if state == RecordingState::Finishing {
            child.disable();
        }
        let active = state != RecordingState::Idle;
        let r = transport_button(
            &mut child,
            rect,
            RichText::new(label).color(if active { BG } else { TEXT }),
            active.then_some(RED),
            |p, c| {
                p.circle_filled(c, 5., if active { BG } else { RED });
            },
        )
        .on_hover_ui(|ui| {
            if let (Some(path), Some(audio)) = (&self.take_path, &self.audio) {
                ui.label(format!("{} · {} Hz stereo", path.display(), audio.rate));
            } else {
                ui.label("Record live stereo output to a new WAV");
            }
        });
        self.hint(
            &r,
            if active {
                "End the take without stopping playback"
            } else {
                "Capture live output to a new WAV · preview excluded"
            },
        );
        if !r.clicked() {
            return;
        }
        if active {
            self.audio.as_mut().unwrap().end_recording();
        } else if let Some(path) = rfd::FileDialog::new()
            .add_filter("WAV", &["wav"])
            .set_file_name(format!("{}-live.wav", self.name()))
            .save_file()
        {
            self.take_status = None;
            match self
                .ensure_audio()
                .and_then(|_| self.audio.as_mut().unwrap().start_recording(path.clone()))
            {
                Ok(()) => self.take_path = Some(path),
                Err(e) => self.take_status = Some(Err(e)),
            }
        }
    }
    pub(super) fn feedback(&mut self, ui: &mut Ui) {
        ui.spacing_mut().interact_size.y = 24.;
        ui.spacing_mut().button_padding.y = 2.;
        if self.meters[0].over() {
            ui.colored_label(RED, "OVER");
        }
        let status = self.revision_status();
        ui.colored_label(
            if self.requested.is_some() || (self.running && self.live_draft != Some(self.draft)) {
                GOLD
            } else if self.running {
                TEAL
            } else {
                TEXT
            },
            status,
        );
        ui.separator();
        if !self.performance.visible
            && let Some((name, color)) = self.scene_status()
        {
            let status = if self.performance.pending.is_some() {
                "Queued"
            } else {
                "Scene"
            };
            ui.add_sized(
                [146., 24.],
                Label::new(RichText::new(format!("{status}: {name}")).color(color)).truncate(),
            )
            .on_hover_text(name);
            ui.separator();
        }
        let mut notices = Vec::new();
        if let Some(e) = &self.error {
            notices.push((Notice::Audio, RED, e.clone()));
        }
        if let Some(Err(e)) = &self.take_status {
            notices.push((Notice::Take, RED, format!("Take: {e}")));
        }
        if let Some(e) = &self.recovery_error {
            notices.push((Notice::Recovery, RED, format!("Recovery unavailable: {e}")));
        }
        if let Some(Err(e)) = &self.export_status {
            notices.push((Notice::Export, RED, format!("Export: {e}")));
        }
        if self.warn_xrun {
            notices.push((
                Notice::Xrun,
                GOLD,
                format!("Audio dropouts: {} · check system load", self.xruns),
            ));
        }
        if let Some(Ok(path)) = &self.take_status {
            notices.push((
                Notice::Take,
                TEAL,
                path.as_ref().map_or_else(
                    || "Disarmed · no audio captured".into(),
                    |p| format!("Saved take: {}", p.display()),
                ),
            ));
        }
        if let Some(Ok(path)) = &self.export_status {
            notices.push((
                Notice::Export,
                TEAL,
                format!("Exported: {}", path.display()),
            ));
        }
        let mut dismiss = None;
        if notices.len() > 1 {
            ui.menu_button(format!("{} results", notices.len()), |ui| {
                ui.set_max_width(460.);
                for (kind, color, msg) in &notices {
                    ui.colored_label(*color, msg);
                    if ui.button("Dismiss").clicked() {
                        dismiss = Some(*kind);
                        ui.close();
                    }
                }
            });
        }
        let show_error = !self.workspace.editor()
            && self.diagnostic.is_some()
            && notices.first().is_none_or(|(_, color, _)| *color != RED);
        if !show_error
            && let Some((kind, _, _)) = notices.first()
            && ui.button("Dismiss").clicked()
        {
            dismiss = Some(*kind);
        }
        ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
            if show_error {
                let d = self.diagnostic.as_ref().unwrap();
                if ui
                    .add(
                        Label::new(RichText::new(&d.message).color(RED))
                            .truncate()
                            .sense(egui::Sense::click()),
                    )
                    .on_hover_text(&d.message)
                    .clicked()
                {
                    if d.span.is_none() {
                        self.workspace = Workspace::Split;
                    } else {
                        self.jump_error(ui.ctx());
                    }
                }
            } else if let Some((_, color, msg)) = notices.first() {
                ui.add(Label::new(RichText::new(msg).color(*color)).truncate())
                    .on_hover_text(msg);
            } else {
                let default = if !self.workspace.editor() && !self.message.is_empty() {
                    &self.message
                } else {
                    "Ctrl+Enter  Play / Apply     Ctrl+.  Stop     Ctrl+S  Save"
                };
                ui.add(
                    Label::new(RichText::new(self.hint.unwrap_or(default)).color(MUTED)).truncate(),
                );
            }
        });
        match dismiss {
            Some(Notice::Xrun) => self.warn_xrun = false,
            Some(Notice::Audio) => self.error = None,
            Some(Notice::Recovery) => self.recovery_error = None,
            Some(Notice::Take) => self.take_status = None,
            Some(Notice::Export) => self.export_status = None,
            None => (),
        }
    }
}

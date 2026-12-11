use super::*;
use egui::{Align2, FontId, Rect, Stroke, TextFormat, TextStyle, pos2, vec2};
use tidebox::pattern::Time;
fn color(name: &str) -> Color32 {
    let i = name
        .bytes()
        .fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize));
    [
        TEAL,
        GOLD,
        rgb(155, 153, 255),
        rgb(242, 132, 153),
        rgb(121, 187, 255),
        rgb(175, 213, 124),
    ][i % 6]
}
fn meter(ui: &mut Ui, peak: f32) {
    let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 4.), egui::Sense::hover());
    ui.painter().rect_filled(r, 1., rgb(48, 55, 65));
    ui.painter().rect_filled(
        Rect::from_min_size(r.min, vec2(r.width() * peak.min(1.), 4.)),
        1.,
        if peak > 1. { RED } else { TEAL },
    );
}
fn val(x: Time) -> f32 {
    *x.numer() as f32 / *x.denom() as f32
}
fn pitch_label(pitch: f32) -> String {
    let names = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let note = pitch.round() as usize;
    let octave = (note / 12) as i32 - 1;
    format!("{}{}  /  MIDI {pitch}", names[note % 12], octave)
}
impl Studio {
    pub(super) fn mixer(&mut self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.strong("MIXER");
            ui.weak(format!("{} tracks", self.score.tracks.len()));
        });
        ui.separator();
        let mut changed = false;
        let live = self.live.as_ref().map(|(_, c)| c);
        egui::ScrollArea::vertical().id_salt("mix").show(ui, |ui| {
            ui.strong("Master");
            changed |= ui
                .add(
                    egui::Slider::new(&mut self.doc.master, 0.0..=2.)
                        .fixed_decimals(2)
                        .text("Level"),
                )
                .changed();
            meter(ui, live.map_or(0., |c| c.peak(None)));
            ui.add_space(6.);
            for (i, tr) in self.score.tracks.iter().enumerate() {
                ui.push_id(&tr.name, |ui| {
                    ui.separator();
                    let f = self.doc.mix.entry(tr.name.clone()).or_default();
                    ui.horizontal(|ui| {
                        changed |= ui
                            .toggle_value(&mut f.mute, "M")
                            .on_hover_text("Mute")
                            .changed();
                        changed |= ui
                            .toggle_value(&mut f.solo, "S")
                            .on_hover_text("Solo")
                            .changed();
                        ui.add(
                            egui::Label::new(
                                egui::RichText::new(&tr.name)
                                    .color(color(&tr.name))
                                    .strong(),
                            )
                            .truncate(),
                        )
                        .on_hover_text(&tr.name);
                    });
                    changed |= ui
                        .add(
                            egui::Slider::new(&mut f.gain, 0.0..=2.)
                                .fixed_decimals(2)
                                .text("Gain"),
                        )
                        .changed();
                    meter(ui, live.map_or(0., |c| c.peak(Some(i))));
                    ui.add_space(6.);
                });
            }
        });
        if changed {
            self.dirty = true;
            for (_, c) in self.live.iter().chain(self.queued.iter()) {
                c.update(&self.doc.mix, self.doc.master)
            }
        }
    }
    pub(super) fn timeline(&mut self, ui: &mut Ui) {
        let cycles = self.score.cycles as usize;
        let rewind = ui
            .horizontal(|ui| {
                ui.strong("ARRANGEMENT");
                ui.weak(format!(
                    "{cycles} cycles   /   {:.1} s",
                    cycles as f64 * 240. / self.score.bpm
                ));
                ui.separator();
                ui.add(
                    egui::Slider::new(&mut self.zoom, 0.25..=4.)
                        .text("Zoom")
                        .logarithmic(true)
                        .show_value(false),
                );
                ui.separator();
                let rewind = ui.button("Return to start").clicked();
                ui.weak("Click ruler to play from a cycle");
                rewind
            })
            .inner;
        ui.separator();
        let width = ((ui.available_width() - 128.) / cycles as f32).max(72.) * self.zoom;
        let lane = 32.;
        let h = 24. + lane * self.score.tracks.len() as f32;
        let mut area = egui::ScrollArea::both()
            .id_salt("arr")
            .auto_shrink([false; 2]);
        if rewind {
            area = area.horizontal_scroll_offset(0.);
            if self.running || self.preparing || self.queued.is_some() {
                self.audition(ui.ctx(), 0);
            }
        }
        let mut seek = None;
        area.show_viewport(ui, |ui, visible| {
            let (r, canvas) =
                ui.allocate_exact_size(vec2(112. + width * cycles as f32, h), egui::Sense::hover());
            let x = r.left() + 112.;
            let y = r.top();
            let ruler = ui
                .interact(
                    Rect::from_min_size(pos2(x, y), vec2(width * cycles as f32, 24.)),
                    canvas.id.with("ruler"),
                    egui::Sense::click(),
                )
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if ruler.clicked()
                && let Some(p) = ruler.interact_pointer_pos()
            {
                seek = Some((((p.x - x) / width) as usize).min(cycles - 1));
            }
            let hover = canvas
                .hover_pos()
                .filter(|p| p.x >= r.left() + visible.left() + 110.);
            let mut pitches = Vec::new();
            let paint = ui.painter();
            let left = ((visible.left() - 112.) / width).floor().max(0.) as usize;
            let right = ((visible.right() / width).ceil() as usize).min(cycles);
            let text = |x, y, label: &str, c| {
                paint.text(
                    pos2(x, y),
                    Align2::LEFT_CENTER,
                    label,
                    FontId::monospace(12.),
                    c,
                );
            };
            for i in left..right {
                let xx = x + i as f32 * width;
                text(xx + 4., y + 10., &(i + 1).to_string(), Color32::LIGHT_GRAY);
                for j in 0..4 {
                    let line = xx + width * j as f32 / 4.;
                    paint.vline(
                        line,
                        y + 20. ..=y + h,
                        Stroke::new(
                            1.,
                            if j == 0 {
                                rgb(66, 74, 85)
                            } else {
                                rgb(40, 47, 56)
                            },
                        ),
                    );
                }
            }
            for (i, tr) in self.score.tracks.iter().enumerate() {
                let top = y + 24. + i as f32 * lane;
                if top + lane < paint.clip_rect().top() || top > paint.clip_rect().bottom() {
                    continue;
                }
                let tint = color(&tr.name);
                let mut last = None;
                for (j, &a) in tr.sections.iter().enumerate() {
                    let b = tr.sections.get(j + 1).copied().unwrap_or(cycles as i64);
                    let band = Rect::from_min_max(
                        pos2(x + a as f32 * width + 1., top),
                        pos2(x + b as f32 * width - 1., top + lane - 2.),
                    );
                    paint.rect_filled(
                        band,
                        1.,
                        tint.gamma_multiply(if j % 2 == 0 { 0.065 } else { 0.13 }),
                    );
                    paint.hline(
                        band.x_range(),
                        top,
                        Stroke::new(2., tint.gamma_multiply(0.55)),
                    );
                }
                let stop = tr.events.partition_point(|e| val(e.start) < right as f32);
                for e in &tr.events[..stop] {
                    if val(e.end) < left as f32 {
                        continue;
                    }
                    let a = (x + width * val(e.start)).floor();
                    let b = x + width * val(e.end);
                    let row = e.pitch.map_or(1, |p| (p as usize / 5) % 3);
                    let key = (a as i32, row);
                    if b - a < 1. && last == Some(key) {
                        continue;
                    }
                    last = Some(key);
                    let bar = Rect::from_min_size(
                        pos2(a + 1., top + 5. + (2 - row) as f32 * 6.),
                        vec2((b - a - 3.).max(1.), 6.),
                    );
                    paint.rect_filled(bar, 2., tint);
                    if let Some(pitch) = e.pitch
                        && hover.is_some_and(|p| bar.expand(1.).contains(p))
                    {
                        pitches.push(pitch_label(pitch));
                    }
                }
                let label_x = r.left() + visible.left();
                let label = Rect::from_min_size(pos2(label_x, top), vec2(110., lane - 1.));
                paint.rect_filled(label, 0., BG);
                paint
                    .with_clip_rect(label.intersect(paint.clip_rect()))
                    .text(
                        pos2(label_x + 6., top + 15.),
                        Align2::LEFT_CENTER,
                        &tr.name,
                        FontId::proportional(14.),
                        tint,
                    );
            }
            if !pitches.is_empty() {
                canvas.on_hover_text(pitches.join(", "));
            }
            let cursor = x + width * self.playhead();
            if cursor >= r.left() + visible.left() + 110. {
                paint.vline(cursor, y + 17. ..=y + h, Stroke::new(2., GOLD));
                paint.circle_filled(pos2(cursor, y + 17.), 3., GOLD);
            }
        });
        if let Some(cycle) = seek {
            self.audition(ui.ctx(), cycle);
        }
    }
    pub(super) fn editor(&mut self, ui: &mut Ui) {
        let title = ui
            .horizontal(|ui| {
                let title = ui.strong("SCORE");
                ui.weak("Rhai");
                ui.separator();
                ui.weak("Ctrl+Enter  play / apply     Ctrl+.  stop     Ctrl+S  save");
                if ui.small_button("Reference").clicked() {
                    self.help = true
                }
                title.id
            })
            .inner;
        ui.separator();
        if let Some(err) = &self.error {
            ui.colored_label(RED, err);
            if self.running && self.live_draft != Some(self.draft) {
                ui.colored_label(GOLD, "Playing the last valid score");
            }
        } else if self.running && self.live_draft != Some(self.draft) {
            ui.colored_label(GOLD, "Draft differs from playback");
        } else {
            ui.colored_label(TEAL, &self.message);
        }
        ui.add_space(5.);
        egui::ScrollArea::both()
            .id_salt("code")
            .auto_shrink([false; 2])
            .show(ui, |ui| {
                ui.horizontal_top(|ui| {
                    let font = TextStyle::Monospace.resolve(ui.style());
                    let height = ui.text_style_height(&TextStyle::Monospace);
                    let (r, _) = ui.allocate_exact_size(
                        vec2(
                            40.,
                            height * (1 + self.doc.source.matches('\n').count()) as f32,
                        ),
                        egui::Sense::hover(),
                    );
                    let clip = ui.clip_rect();
                    let first = ((clip.top() - r.top()) / height).max(0.) as usize;
                    let last = ((clip.bottom().min(r.bottom()) - r.top()) / height).ceil() as usize;
                    for i in first..last {
                        ui.painter().text(
                            pos2(r.right() - 8., r.top() + i as f32 * height),
                            Align2::RIGHT_TOP,
                            (i + 1).to_string(),
                            font.clone(),
                            rgb(110, 128, 142),
                        );
                    }
                    let mut layout = |ui: &Ui, s: &dyn egui::TextBuffer, _: f32| {
                        let job = highlight(s.as_str(), font.clone());
                        ui.fonts_mut(|f| f.layout_job(job))
                    };
                    let edit = egui::TextEdit::multiline(&mut self.doc.source)
                        .code_editor()
                        .id(egui::Id::unique("draft"))
                        .desired_width(ui.available_width().max(450.))
                        .desired_rows(24)
                        .margin(0.)
                        .frame(egui::Frame::NONE)
                        .layouter(&mut layout);
                    if ui.add(edit).labelled_by(title).changed() {
                        self.draft += 1;
                        self.dirty = true;
                        self.error = None;
                        self.message = "Edited  /  Ctrl+Enter to apply".into()
                    }
                });
            });
    }
}
fn highlight(src: &str, font: FontId) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    let mut rest = src;
    while !rest.is_empty() {
        let first = rest.chars().next().unwrap();
        let (len, color) = if rest.starts_with("//") {
            (rest.find('\n').unwrap_or(rest.len()), rgb(130, 152, 166))
        } else if first == '"' {
            let mut escape = false;
            let mut end = rest.len();
            for (i, c) in rest.char_indices().skip(1) {
                if c == '"' && !escape {
                    end = i + 1;
                    break;
                }
                escape = c == '\\' && !escape
            }
            (end, rgb(163, 217, 170))
        } else if first.is_ascii_alphanumeric() || first == '_' {
            let n = rest
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            (
                n,
                match &rest[..n] {
                    "let" | "fn" | "if" | "else" | "for" | "in" | "const" | "return" => {
                        rgb(191, 161, 255)
                    }
                    "track" | "arrange" | "setcpm" | "length" => TEAL,
                    _ if first.is_ascii_digit() => GOLD,
                    _ => rgb(210, 224, 238),
                },
            )
        } else {
            (first.len_utf8(), rgb(156, 172, 191))
        };
        job.append(
            &rest[..len],
            0.,
            TextFormat {
                font_id: font.clone(),
                color,
                ..Default::default()
            },
        );
        rest = &rest[len..]
    }
    job
}

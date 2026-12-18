use super::*;
use egui::{Align2, FontId, Rect, Stroke, TextFormat, pos2, vec2};
impl Studio {
    pub(super) fn revision_status(&self) -> &'static str {
        let newer = self.requested.is_some_and(|r| r != self.draft);
        if self.preparing_cycle.is_some() {
            if newer {
                "Preparing · newer edits"
            } else {
                "Preparing"
            }
        } else if !self.submitted.is_empty() {
            if newer {
                "Queued · newer edits"
            } else {
                "Queued"
            }
        } else if self.running && self.live_draft != Some(self.draft) {
            "Playing previous revision"
        } else if self.running {
            "Playing"
        } else if self.dirty {
            "Edited"
        } else {
            "Stopped"
        }
    }
    fn error_span(&self) -> Option<std::ops::Range<usize>> {
        if self.error.is_some() {
            None
        } else {
            self.diagnostic.as_ref()?.span.clone()
        }
    }
    pub(super) fn jump_error(&mut self, ctx: &egui::Context) {
        if let Some(span) = self.error_span() {
            use egui::text::{CCursor, CCursorRange};
            let range = CCursorRange::two(CCursor::new(span.start), CCursor::new(span.end));
            // A fix is a separate undo step even if the error was just typed.
            let id = editing::draft_id();
            let mut state = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
            let mut undo = state.undoer();
            undo.add_undo(&(range, self.doc.source.clone()));
            state.set_undoer(undo);
            state.store(ctx, id);
            self.select(ctx, range, true);
        }
    }
    pub(super) fn editor(&mut self, ui: &mut Ui) {
        let p = palette(ui.visuals().dark_mode);
        let show_name = ui.available_width() >= 600.;
        let title = pane_header(ui, "Score", |ui| {
            if show_name {
                ui.allocate_ui(vec2(160., 24.), |ui| {
                    ui.add(
                        egui::Label::new(egui::RichText::new(self.name()).color(p.muted))
                            .truncate(),
                    )
                    .on_hover_text(self.name());
                });
            }
            self.edit_menu(ui);
            if ui.button("Find").clicked() {
                self.open_search(ui.ctx(), false);
            }
            if ui.button("Reference").clicked() {
                self.help = true;
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.expand_button(ui, Workspace::Score)
            });
        });
        self.search_strip(ui);
        let mut body = ui.available_rect_before_wrap().shrink2(vec2(8., 0.));
        body.set_top(body.top() + 6.);
        let error = self
            .error
            .as_deref()
            .or_else(|| self.diagnostic.as_ref().map(|d| d.message.as_str()));
        if error.is_some() || !self.message.is_empty() {
            let mut bar = body;
            bar.set_top(bar.bottom() - 26.);
            body.set_bottom(bar.top());
            ui.painter()
                .hline(bar.x_range(), bar.top(), Stroke::new(1., p.line));
            let jump = self.error_span().is_some();
            let mut feedback = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(bar)
                    .layout(egui::Layout::left_to_right(egui::Align::Center)),
            );
            if let Some(message) = error {
                let mut label = egui::Label::new(
                    egui::RichText::new(message.lines().next().unwrap_or("")).color(p.danger),
                )
                .truncate();
                if jump {
                    label = label.sense(egui::Sense::click());
                }
                let mut clicked = false;
                if jump {
                    let mut button = bar;
                    button.set_left(bar.right() - 96.);
                    clicked = feedback
                        .put(button, egui::Button::new("Go to error"))
                        .clicked();
                    feedback = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(Rect::from_min_max(bar.min, bar.max - vec2(104., 0.)))
                            .layout(egui::Layout::left_to_right(egui::Align::Center)),
                    );
                }
                if feedback.add(label).on_hover_text(message).clicked() || clicked {
                    self.jump_error(ui.ctx());
                }
            } else if !self.message.is_empty() {
                feedback
                    .add(egui::Label::new(&self.message).truncate())
                    .on_hover_text(&self.message);
            }
        }
        let id = editing::draft_id();
        let mut area = egui::ScrollArea::both()
            .id_salt("code")
            .auto_shrink([false; 2]);
        if std::mem::take(&mut self.editor_state.reset) {
            egui::text_edit::TextEditState::default().store(ui.ctx(), id);
            area = area.scroll_offset(egui::Vec2::ZERO);
        }
        let font = FontId::monospace(self.editor_state.font);
        let (height, digit) = ui.fonts_mut(|f| (f.row_height(&font), f.glyph_width(&font, '0')));

        let mut gutter = body;
        gutter.set_width(
            22. + (self.editor_state.line_starts.len().ilog10() + 1).max(3) as f32 * digit,
        );
        body.set_left(gutter.right() + 8.);
        let mut code = ui.new_child(egui::UiBuilder::new().max_rect(body));
        code.shrink_clip_rect(body);
        let active_row = ui.painter().add(egui::Shape::Noop);
        let output = area
            .show(&mut code, |ui| {
                let cache = &mut self.editor_state.layout;
                let mut layout = |ui: &Ui, s: &dyn egui::TextBuffer, _: f32| {
                    let scale = ui.pixels_per_point();
                    let style = ui.style();
                    if let Some(old) = cache
                        && old.font == font
                        && old.scale == scale
                        && (Arc::ptr_eq(&old.style, style) || old.style.as_ref() == style.as_ref())
                        && old.galley.text() == s.as_str()
                    {
                        return old.galley.clone();
                    }
                    let job = highlight(s.as_str(), font.clone(), p);
                    let galley = ui.fonts_mut(|f| f.layout_job(job));
                    *cache = Some(editing::CachedLayout {
                        galley: galley.clone(),
                        font: font.clone(),
                        scale,
                        style: style.clone(),
                    });
                    galley
                };
                let edit = egui::TextEdit::multiline(&mut self.doc.source)
                    .hint_text("Write a track or open Examples")
                    .code_editor()
                    .id(id)
                    .font(font.clone())
                    .desired_width(ui.available_width())
                    .desired_rows((body.height() / height).floor().max(1.) as usize)
                    .margin(0.)
                    .frame(egui::Frame::NONE)
                    .layouter(&mut layout);
                let output = edit.show(ui);
                if output
                    .response
                    .response
                    .clone()
                    .labelled_by(title)
                    .changed()
                {
                    self.source_changed();
                }
                if let Some(range) = output.cursor_range {
                    self.editor_state.last = Some(range);
                } else if self.search_focused(ui.ctx())
                    && let Some(range) = self.editor_state.last
                    && !range.is_empty()
                {
                    let [a, b] = range.sorted_cursors();
                    let left = output.galley.pos_from_cursor(a);
                    let right = output.galley.pos_from_cursor(b);
                    if left.top() == right.top() {
                        let rect = left.union(right).translate(output.galley_pos.to_vec2());
                        ui.painter()
                            .with_clip_rect(output.text_clip_rect)
                            .rect_filled(rect, 0., p.accent.gamma_multiply(0.25));
                    }
                }
                if let Some(span) = self.error_span() {
                    let pos = |i: usize| {
                        output
                            .galley
                            .pos_from_cursor(egui::text::CCursor::new(i))
                            .translate(output.galley_pos.to_vec2())
                    };
                    let start = pos(span.start);
                    let end = pos(span.end);
                    let painter = ui.painter().with_clip_rect(output.text_clip_rect);
                    let x2 = if end.top() > start.top() {
                        output.text_clip_rect.right()
                    } else {
                        end.left()
                    };
                    painter.hline(
                        start.left()..=x2.max(start.left() + 5.),
                        start.bottom() - 1.,
                        Stroke::new(2., p.danger),
                    );
                }
                if std::mem::take(&mut self.editor_state.reveal)
                    && let Some(range) = self.editor_state.last
                {
                    let rect = output
                        .galley
                        .pos_from_cursor(range.primary)
                        .translate(output.galley_pos.to_vec2());
                    ui.scroll_to_rect(rect.expand(8.), None);
                }
                output
            })
            .inner;
        gutter.set_bottom(gutter.bottom().min(output.text_clip_rect.bottom()));
        let painter = ui.painter().with_clip_rect(gutter);
        let current = self.editor_state.position().0;
        let starts = &self.editor_state.line_starts;
        let first = ((gutter.top() - output.galley_pos.y) / height) as usize;
        let last =
            (((gutter.bottom() - output.galley_pos.y) / height).ceil() as usize).min(starts.len());
        let row_rect = |i| {
            output
                .galley
                .pos_from_cursor(egui::text::CCursor::new(i))
                .translate(output.galley_pos.to_vec2())
        };
        for i in first..last {
            let r = row_rect(starts[i]);
            if current == i + 1
                && !self.doc.source.is_empty()
                && self.editor_state.last.is_none_or(|range| range.is_empty())
            {
                // The text clip can end at the longest line, short of the viewport.
                let row = Rect::from_min_max(
                    pos2(gutter.left(), r.top().max(gutter.top())),
                    pos2(body.right(), r.bottom().min(gutter.bottom())),
                );
                if row.is_positive() {
                    ui.painter().set(
                        active_row,
                        egui::Shape::rect_filled(row, 0., p.surface.gamma_multiply(0.75)),
                    );
                }
            }
            painter.text(
                pos2(gutter.right() - 4., r.center().y),
                Align2::RIGHT_CENTER,
                (i + 1).to_string(),
                font.clone(),
                if current == i + 1 {
                    p.text
                } else {
                    p.muted.gamma_multiply(0.82)
                },
            );
        }
        if let Some(span) = self.error_span() {
            let center = pos2(gutter.left() + 7., row_rect(span.start).center().y);
            let hit = Rect::from_center_size(center, vec2(14., height)).intersect(gutter);
            if hit.is_positive() {
                painter.circle_filled(center, 4.5, p.danger);
                if ui
                    .interact(hit, id.with("marker"), egui::Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_text("Go to error")
                    .clicked()
                {
                    self.jump_error(ui.ctx());
                }
            }
        }
    }
}
fn highlight(src: &str, font: FontId, p: &Palette) -> egui::text::LayoutJob {
    let mut job = egui::text::LayoutJob::default();
    if src.is_empty() {
        job.append(
            "",
            0.,
            TextFormat {
                font_id: font,
                ..Default::default()
            },
        );
        return job;
    }
    let mut rest = src;
    while !rest.is_empty() {
        let first = rest.chars().next().unwrap();
        let (len, color) = if rest.starts_with("//") {
            (rest.find('\n').unwrap_or(rest.len()), p.comment)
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
            (end, p.string)
        } else if first.is_ascii_alphanumeric() || first == '_' {
            let n = rest
                .find(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .unwrap_or(rest.len());
            (
                n,
                match &rest[..n] {
                    "let" | "fn" | "if" | "else" | "for" | "in" | "const" | "return" => p.keyword,
                    "track" | "arrange" | "setcpm" | "length" => p.call,
                    _ if first.is_ascii_digit() => p.number,
                    _ if rest[n..].starts_with('(') => p.call,
                    _ => p.code,
                },
            )
        } else {
            (first.len_utf8(), p.punctuation)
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

use super::*;
use egui::{Align2, FontId, Rect, Sense, Stroke, pos2, vec2};
use tidebox::{Track, pattern::Time};
const GUTTER: f32 = 128.;
const RULER: f32 = 28.;
const LANE: f32 = 32.;
fn val(x: Time) -> f32 {
    *x.numer() as f32 / *x.denom() as f32
}
// Ends are not sorted: a chord can outlast many later, shorter notes.
pub(super) fn end_index(track: &Track) -> Vec<f32> {
    let mut end = 0f32;
    track
        .events
        .iter()
        .map(|e| {
            end = end.max(val(e.end));
            end
        })
        .collect()
}
fn visible_events(track: &Track, ends: &[f32], left: f32, right: f32) -> std::ops::Range<usize> {
    ends.partition_point(|&end| end < left)..track.events.partition_point(|e| val(e.start) < right)
}
fn pitch_label(pitch: f32) -> String {
    let names = [
        "C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B",
    ];
    let note = pitch.round() as usize;
    format!(
        "{}{}  /  MIDI {pitch}",
        names[note % 12],
        note as i32 / 12 - 1
    )
}
impl Studio {
    pub(super) fn timeline(&mut self, ui: &mut Ui) {
        let cycles = self.score.cycles as usize;
        let mut rewind = false;
        ui.horizontal(|ui| {
            ui.heading("Arrangement");
            let unit = if cycles == 1 { "cycle" } else { "cycles" };
            ui.weak(format!(
                "{cycles} {unit}  ·  {:.1} s",
                cycles as f64 * 240. / self.score.bpm
            ));
            ui.add_space(12.);
            let zoom_label = ui.weak("Zoom");
            ui.spacing_mut().slider_width = 92.;
            let zoom = ui
                .add(
                    egui::Slider::new(&mut self.zoom, 0.25..=4.)
                        .logarithmic(true)
                        .show_value(false),
                )
                .labelled_by(zoom_label.id);
            self.hint(&zoom, "Zoom the cycle grid · 0.25× to 4×");
            if ui.button("Return to start").clicked() {
                self.loop_enabled = false;
                self.publish_loop();
                rewind = true;
                if self.running || self.preparing || self.queued.is_some() {
                    self.audition(ui.ctx(), 0);
                }
            }
            ui.add_space(12.);
            let range = self.selection.as_ref().map_or_else(
                || egui::RichText::new("Drag ruler to select").color(MUTED),
                |r| {
                    egui::RichText::new(format!("Cycles {:02}–{:02}", r.start + 1, r.end))
                        .color(TEAL)
                },
            );
            ui.add_sized([128., 28.], egui::Label::new(range))
                .on_hover_text("Drag the ruler to select cycles");
            ui.add_enabled_ui(self.selection.is_some(), |ui| {
                if ui.toggle_value(&mut self.loop_enabled, "Loop").changed() {
                    self.publish_loop();
                }
                if ui.button("Clear").clicked() {
                    self.clear_loop();
                }
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.expand_button(ui, Workspace::Arrangement)
            });
        });
        ui.separator();
        if self.score.tracks.is_empty() {
            ui.weak("Play a valid score to see tracks");
            return;
        }
        let width = ((ui.available_width() - GUTTER) / cycles as f32).max(72.) * self.zoom;
        let mut seek = None;
        let mut select = None;
        let solo = self.any_solo();
        let mut area = egui::ScrollArea::both()
            .id_salt("arr")
            .auto_shrink([false; 2]);
        if rewind {
            area = area.horizontal_scroll_offset(0.);
        }
        area.show_viewport(ui, |ui, visible| {
            let (r, canvas) = ui.allocate_exact_size(
                vec2(
                    GUTTER + width * cycles as f32,
                    RULER + LANE * self.score.tracks.len() as f32,
                ),
                Sense::hover(),
            );
            let viewport = visible.translate(r.min.to_vec2());
            let body = Rect::from_min_max(viewport.min + vec2(GUTTER, RULER), viewport.max);
            let head = Rect::from_min_max(pos2(body.left(), viewport.top()), body.right_top());
            let labels = Rect::from_min_max(pos2(viewport.left(), body.top()), body.left_bottom());
            let x = r.left() + GUTTER;
            let y = r.top() + RULER;
            let end = x + width * cycles as f32;
            let mut hit = head;
            hit.set_right(end.min(head.right()));
            let ruler = ui
                .interact(hit, canvas.id.with("ruler"), Sense::click_and_drag())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            self.hint(
                &ruler,
                "Click a cycle to play · drag either way to select · Loop repeats the range",
            );
            let cycle = |p: egui::Pos2| (((p.x - x) / width) as usize).min(cycles - 1);
            if ruler.clicked()
                && let Some(p) = ruler.interact_pointer_pos()
            {
                seek = Some(cycle(p));
            }
            if ruler.drag_started() {
                self.drag_origin = ui
                    .input(|i| i.pointer.press_origin())
                    .filter(|p| hit.contains(*p))
                    .map(cycle);
            }
            if (ruler.dragged() || ruler.drag_stopped())
                && let Some(a) = self.drag_origin
                && let Some(p) = ruler.interact_pointer_pos()
            {
                let b = cycle(p);
                self.selection = Some(a.min(b)..a.max(b) + 1);
            }
            if ruler.drag_stopped() {
                self.drag_origin = None;
                self.publish_loop();
            }
            let left = ((body.left() - x) / width).max(0.);
            let right = ((body.right() - x) / width).min(cycles as f32);
            let first = ((body.top() - y) / LANE) as usize;
            let last = (((body.bottom() - y) / LANE).ceil() as usize).min(self.score.tracks.len());
            let paint = ui.painter().with_clip_rect(body);
            let header = ui.painter().with_clip_rect(head);
            let gutter = ui.painter().with_clip_rect(labels);
            // Keep each clip space contiguous: interleaving the grid and ruler
            // forces a new scissor and draw call for practically every beat.
            let columns = left as usize..right.ceil() as usize;
            for i in columns.clone() {
                let xx = x + i as f32 * width;
                if i % 8 >= 4 {
                    paint.rect_filled(
                        Rect::from_min_size(pos2(xx, body.top()), vec2(width, body.height())),
                        0.,
                        PANEL,
                    );
                }
                paint.vline(xx, body.y_range(), Stroke::new(1., LINE));
                if width >= 32. {
                    for j in 1..4 {
                        let beat = xx + width * j as f32 / 4.;
                        paint.vline(beat, body.y_range(), Stroke::new(1., RAIL));
                    }
                }
            }
            let hover = canvas.hover_pos().filter(|p| body.contains(*p));
            let mut pitches = Vec::new();
            if std::mem::take(&mut self.reveal_lane)
                && let Some(i) = self
                    .score
                    .tracks
                    .iter()
                    .position(|t| Some(&t.name) == self.selected_track.as_ref())
            {
                let top = y + i as f32 * LANE;
                ui.scroll_to_rect(
                    Rect::from_min_max(
                        pos2(body.center().x, top - RULER),
                        pos2(body.center().x, top + LANE),
                    ),
                    None,
                );
            }
            for i in first..last {
                let tr = &self.score.tracks[i];
                let top = y + i as f32 * LANE;
                let f = self.doc.mix[&tr.name];
                let tint = accent(i);
                let ink = if f.mute || solo && !f.solo {
                    tint.gamma_multiply(0.35)
                } else {
                    tint
                };
                let selected = self.selected_track.as_ref() == Some(&tr.name);
                if selected {
                    paint.rect_filled(
                        Rect::from_min_size(pos2(body.left(), top), vec2(body.width(), LANE)),
                        0.,
                        tint.gamma_multiply(0.06),
                    );
                }
                let begin = tr
                    .sections
                    .partition_point(|&a| a as f32 <= left)
                    .saturating_sub(1);
                let stop = tr.sections.partition_point(|&a| (a as f32) < right);
                for j in begin..stop {
                    let a = tr.sections[j];
                    let b = tr.sections.get(j + 1).copied().unwrap_or(cycles as i64);
                    let band = Rect::from_min_max(
                        pos2(x + a as f32 * width, top),
                        pos2(x + b as f32 * width, top + LANE - 1.),
                    );
                    paint.rect_filled(
                        band,
                        0.,
                        ink.gamma_multiply(if j % 2 == 0 { 0.07 } else { 0.14 }),
                    );
                    paint.vline(band.left(), band.y_range(), Stroke::new(2., ink));
                    paint.hline(
                        band.x_range(),
                        top,
                        Stroke::new(1., ink.gamma_multiply(0.55)),
                    );
                }
                let mut previous = None;
                for j in visible_events(tr, &self.lane_ends[i], left, right) {
                    let e = &tr.events[j];
                    if val(e.end) < left {
                        continue;
                    }
                    let a = (x + width * val(e.start)).floor();
                    let b = x + width * val(e.end);
                    let row = e.pitch.map_or(1, |p| (p as usize / 5) % 3);
                    let key = (a as i32, row);
                    if b - a < 1. && previous == Some(key) {
                        continue;
                    }
                    previous = Some(key);
                    let bar = Rect::from_min_size(
                        pos2(a + 1., top + 6. + (2 - row) as f32 * 6.),
                        vec2((b - a - 3.).max(1.), 6.),
                    );
                    // Sub-beat ticks narrower than the corner diameter are straight.
                    paint.rect_filled(bar, if bar.width() < 4. { 0. } else { 2. }, ink);
                    if let Some(pitch) = e.pitch
                        && hover.is_some_and(|p| bar.expand(1.).contains(p))
                    {
                        pitches.push(pitch_label(pitch));
                    }
                }
            }
            header.rect_filled(head, 0., RAIL);
            let mut step = 1;
            while width * (step as f32) < 40. {
                step *= 2;
            }
            for i in columns {
                let xx = x + i as f32 * width;
                header.vline(xx, head.y_range(), Stroke::new(1., LINE));
                if i % step == 0 {
                    header.text(
                        pos2(xx + 5., head.center().y),
                        Align2::LEFT_CENTER,
                        format!("{:02}", i + 1),
                        FontId::monospace(13.),
                        TEXT,
                    );
                }
                if width >= 32. {
                    for j in 1..4 {
                        header.vline(
                            xx + width * j as f32 / 4.,
                            head.bottom() - 5. ..=head.bottom(),
                            Stroke::new(1., MUTED),
                        );
                    }
                }
            }
            ui.painter()
                .rect_filled(Rect::from_min_max(viewport.min, body.min), 0., RAIL);
            ui.painter().text(
                viewport.min + vec2(8., 14.),
                Align2::LEFT_CENTER,
                "Track",
                FontId::proportional(13.),
                MUTED,
            );
            for i in first..last {
                let tr = &self.score.tracks[i];
                let top = y + i as f32 * LANE;
                let f = self.doc.mix[&tr.name];
                let state = if f.mute {
                    "M"
                } else if solo && !f.solo {
                    "Off"
                } else if f.solo {
                    "S"
                } else {
                    ""
                };
                let tint = accent(i);
                let selected = self.selected_track.as_ref() == Some(&tr.name);
                let label = Rect::from_min_size(pos2(labels.left(), top), vec2(GUTTER, LANE - 1.));
                gutter.rect_filled(label, 0., if selected { CONTROL } else { PANEL });
                gutter.rect_filled(
                    Rect::from_min_size(label.min, vec2(3., LANE - 1.)),
                    0.,
                    tint,
                );
                let mut clip = label;
                if !state.is_empty() {
                    clip.set_right(label.right() - 28.);
                    gutter.text(
                        label.right_center() - vec2(4., 0.),
                        Align2::RIGHT_CENTER,
                        state,
                        FontId::proportional(12.),
                        GOLD,
                    );
                }
                let mut job = egui::text::LayoutJob::simple(
                    format!("{:02}  {}", i + 1, tr.name),
                    FontId::proportional(14.),
                    tint,
                    clip.width() - 16.,
                );
                job.wrap.max_rows = 1;
                job.wrap.break_anywhere = true;
                let text = gutter.layout_job(job);
                gutter.galley(
                    label.left_center() + vec2(8., -text.size().y / 2.),
                    text,
                    tint,
                );
                if ui
                    .interact(label.intersect(labels), canvas.id.with(i), Sense::click())
                    .on_hover_cursor(egui::CursorIcon::PointingHand)
                    .on_hover_ui(|ui| {
                        ui.label(&tr.name);
                        if f.mute {
                            ui.label("Muted");
                        } else if solo && !f.solo {
                            ui.label("Excluded by solo");
                        }
                    })
                    .clicked()
                {
                    select = Some(i);
                }
            }
            if !pitches.is_empty() {
                canvas.on_hover_text(pitches.join(", "));
            }
            let overlay = ui.painter().with_clip_rect(head.union(body));
            if let Some(range) = &self.selection {
                let band = Rect::from_min_max(
                    pos2(x + width * range.start as f32, head.top()),
                    pos2(x + width * range.end as f32, body.bottom()),
                );
                overlay.rect_filled(
                    band,
                    0.,
                    TEAL.gamma_multiply(if self.loop_enabled { 0.15 } else { 0.08 }),
                );
                overlay.rect_stroke(
                    band,
                    0.,
                    if self.loop_enabled {
                        Stroke::new(2., TEAL)
                    } else {
                        Stroke::new(1., MUTED)
                    },
                    egui::StrokeKind::Inside,
                );
            }
            let cursor = x + width * self.playhead();
            if !head.x_range().contains(cursor) {
                return;
            }
            overlay.vline(
                cursor,
                head.top() + 3. ..=body.bottom(),
                Stroke::new(2., GOLD),
            );
            ui.painter().add(egui::Shape::convex_polygon(
                vec![
                    pos2(cursor - 6., head.top()),
                    pos2(cursor + 6., head.top()),
                    pos2(cursor, head.top() + 8.),
                ],
                GOLD,
                Stroke::NONE,
            ));
        });
        if let Some(i) = select {
            self.select_track(i, false);
        }
        if let Some(cycle) = seek {
            self.audition(ui.ctx(), cycle);
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn index_retains_overlapping_notes_and_skips_elapsed_events() {
        let score =
            compile("length(64);track(\"A\", stack([note(\"c4\").slow(3),note(\"d4*16\")]));")
                .unwrap();
        let tr = &score.tracks[0];
        let ends = end_index(tr);
        assert!(tr.events.windows(2).any(|e| e[0].end > e[1].end));
        for left in [0., 1.3, 2., 56.5, 63.95] {
            let range = visible_events(tr, &ends, left, left + 1.);
            if left > 50. {
                assert!(range.start > 800);
            }
            let indexed = range.filter(|&i| val(tr.events[i].end) >= left);
            let linear = (0..tr.events.len())
                .filter(|&i| val(tr.events[i].end) >= left && val(tr.events[i].start) < left + 1.);
            assert!(indexed.eq(linear));
        }
    }
}

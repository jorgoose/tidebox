use super::*;
use egui::{Align2, FontId, Rect, Sense, Stroke, pos2, vec2};
use tidebox::{Track, pattern::Time};
const GUTTER: f32 = 128.;
const RULER: f32 = 28.;
pub(super) const LANE: f32 = 32.;
const REGION: f32 = 28.;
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
        let p = palette(ui.visuals().dark_mode);
        let cycles = self.score.cycles as usize;
        let mut rewind = false;
        let compact = ui.available_width() < 900.;
        pane_header(ui, "Arrangement", |ui| {
            if !compact {
                let unit = if cycles == 1 { "cycle" } else { "cycles" };
                ui.weak(format!(
                    "{cycles} {unit}  ·  {:.1} s",
                    cycles as f64 * 240. / self.score.bpm
                ));
            }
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
            if ui
                .button(if compact { "Rewind" } else { "Return to start" })
                .clicked()
            {
                self.loop_enabled = false;
                self.publish_loop();
                rewind = true;
                if self.running || self.preparing_cycle.is_some() || !self.submitted.is_empty() {
                    self.audition(ui.ctx(), 0);
                }
            }
            let range = self.selection.as_ref().map_or_else(
                || egui::RichText::new("Drag ruler to select").color(p.muted),
                |r| egui::RichText::new(regions::cycle_label(r)).color(p.accent),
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
            let regions = ui.button("Regions");
            self.hint(
                &regions,
                "Name the selection or recall and edit saved regions",
            );
            if regions.clicked() {
                self.region_dialog = Some(regions::Editor::default());
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.expand_button(ui, Workspace::Arrangement)
            });
        });

        if self.score.tracks.is_empty() {
            ui.weak("Play a valid score to see tracks");
            return;
        }
        // Keep scrollbars out of the hit area for automation endpoints.
        ui.spacing_mut().scroll.floating = false;
        let mut seek = None;
        let mut select = None;
        let mut recall = None;
        let mut toggle = None;
        let mut edited = None;
        let region_height = REGION * self.region_lanes.len() as f32;
        let solo = self.any_solo();
        let mut area = egui::ScrollArea::both()
            .id_salt("arr")
            .auto_shrink([false; 2]);
        if rewind {
            area = area.horizontal_scroll_offset(0.);
        }
        area.show_viewport(ui, |ui, visible| {
            let width = ((visible.width() - GUTTER) / cycles as f32).max(72.) * self.zoom;
            let (r, canvas) = ui.allocate_exact_size(
                vec2(
                    GUTTER + width * cycles as f32,
                    RULER + region_height + self.automation.offsets[self.score.tracks.len()],
                ),
                Sense::hover(),
            );
            let viewport = visible.translate(r.min.to_vec2());
            let body = Rect::from_min_max(viewport.min + vec2(GUTTER, RULER), viewport.max);
            let head = Rect::from_min_max(pos2(body.left(), viewport.top()), body.right_top());
            let labels = Rect::from_min_max(pos2(viewport.left(), body.top()), body.left_bottom());
            let x = r.left() + GUTTER;
            let region_top = r.top() + RULER;
            let y = region_top + region_height;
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
            let offsets = &self.automation.offsets;
            let first = offsets[1..].partition_point(|&v| y + v <= body.top());
            let last = offsets[..self.score.tracks.len()].partition_point(|&v| y + v < body.bottom());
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
                        p.surface.gamma_multiply(0.4),
                    );
                }
                paint.vline(xx, body.y_range(), Stroke::new(1., p.line));
                if width >= 32. {
                    for j in 1..4 {
                        let beat = xx + width * j as f32 / 4.;
                        paint.vline(beat, body.y_range(), Stroke::new(1., p.subtle));
                    }
                }
            }
            if let Some(i) = self.reveal_region.take()
                && let Some(row) = self.region_lanes.iter().position(|lane| lane.contains(&i))
            {
                let start = x + self.doc.regions[i].cycles.start as f32 * width;
                let top = region_top + row as f32 * REGION;
                ui.scroll_to_rect(
                    Rect::from_min_max(
                        pos2(start - GUTTER, top - RULER),
                        pos2(start + width.min(body.width()), top + REGION),
                    ),
                    None,
                );
            }
            for (row, lane) in self.region_lanes.iter().enumerate() {
                let top = region_top + row as f32 * REGION;
                if top >= body.bottom() {
                    break;
                }
                if top + REGION <= body.top() {
                    continue;
                }
                let label = Rect::from_min_size(pos2(labels.left(), top), vec2(GUTTER, REGION));
                gutter.rect_filled(label, 0., p.surface);
                gutter.text(
                    label.left_center() + vec2(8., 0.),
                    Align2::LEFT_CENTER,
                    "Regions",
                    FontId::proportional(13.),
                    p.muted,
                );
                let from = lane.partition_point(|&i| self.doc.regions[i].cycles.end as f32 <= left);
                for &i in &lane[from..] {
                    let region = &self.doc.regions[i];
                    if region.cycles.start as f32 >= right {
                        break;
                    }
                    let marker = Rect::from_min_size(
                        pos2(x + width * region.cycles.start as f32, top),
                        vec2(width * region.cycles.len() as f32, REGION),
                    )
                    .shrink2(vec2(1., 2.))
                    .intersect(body);
                    if !marker.is_positive() {
                        continue;
                    }
                    let color = p.track(i);
                    let active = self.selection.as_ref() == Some(&region.cycles);
                    let mut cell = ui.new_child(
                        egui::UiBuilder::new()
                            .id_salt(("region", i))
                            .max_rect(marker),
                    );
                    cell.shrink_clip_rect(marker);
                    cell.spacing_mut().interact_size.y = marker.height();
                    cell.spacing_mut().button_padding = vec2(3., 0.);
                    let button = egui::Button::new(egui::RichText::new(&region.name).color(color))
                        .fill(color.gamma_multiply(if active { 0.25 } else { 0.13 }))
                        .stroke(if active {
                            Stroke::new(1., color)
                        } else {
                            Stroke::NONE
                        })
                        .truncate();
                    let response = cell
                        .add_sized(marker.size(), button)
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_ui(|ui| {
                            ui.strong(&region.name);
                            ui.label(regions::cycle_label(&region.cycles));
                            ui.weak("Click to select for Loop or Export");
                        });
                    if response.clicked() {
                        recall = Some(i);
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
                let top = y + offsets[i];
                ui.scroll_to_rect(
                    Rect::from_min_max(
                        pos2(body.center().x, top - RULER),
                        pos2(body.center().x, (y + offsets[i + 1]).min(top + body.height())),
                    ),
                    None,
                );
            }
            for i in first..last {
                let tr = &self.score.tracks[i];
                let top = y + self.automation.offsets[i];
                let f = &self.doc.mix[&tr.name];
                let tint = p.track(i);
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
                    paint.rect_filled(bar, if bar.width() < 4. { 0. } else { 1. }, ink);
                    if let Some(pitch) = e.pitch
                        && hover.is_some_and(|p| bar.expand(1.).contains(p))
                    {
                        pitches.push(pitch_label(pitch));
                    }
                }
            }
            let grid = automation::Grid { x, step: width / 4., beats: cycles * 4, body, labels };
            for i in first..last {
                if !self.automation.open(i) {
                    continue;
                }
                let top = y + self.automation.offsets[i] + LANE;
                let fader = self.doc.mix.get_mut(&self.score.tracks[i].name).unwrap();
                if self.automation.draw(ui, &grid, i, top, &self.score.tracks[i].name, fader) {
                    edited = Some(i);
                }
                if ui.rect_contains_pointer(Rect::from_min_max(pos2(body.left(), top), pos2(body.right().min(end), y + self.automation.offsets[i + 1])).intersect(body)) {
                    self.hint = Some("Click to add · Drag to move · Right-click to remove · Shift snaps to cycles");
                }
            }
            header.rect_filled(head, 0., p.surface);
            let mut step = 1;
            while width * (step as f32) < 40. {
                step *= 2;
            }
            for i in columns {
                let xx = x + i as f32 * width;
                header.vline(xx, head.y_range(), Stroke::new(1., p.line));
                if i % step == 0 {
                    header.text(
                        pos2(xx + 5., head.center().y),
                        Align2::LEFT_CENTER,
                        format!("{:02}", i + 1),
                        FontId::monospace(12.),
                        p.text,
                    );
                }
                if width >= 32. {
                    for j in 1..4 {
                        header.vline(
                            xx + width * j as f32 / 4.,
                            head.bottom() - 5. ..=head.bottom(),
                            Stroke::new(1., p.muted),
                        );
                    }
                }
            }
            ui.painter()
                .rect_filled(Rect::from_min_max(viewport.min, body.min), 0., p.surface);
            ui.painter().text(
                viewport.min + vec2(8., 14.),
                Align2::LEFT_CENTER,
                "Track",
                FontId::proportional(13.),
                p.muted,
            );
            for i in first..last {
                let tr = &self.score.tracks[i];
                let top = y + self.automation.offsets[i];
                let f = &self.doc.mix[&tr.name];
                let state = if f.mute {
                    "M"
                } else if solo && !f.solo {
                    "Off"
                } else if f.solo {
                    "S"
                } else {
                    ""
                };
                let tint = p.track(i);
                let selected = self.selected_track.as_ref() == Some(&tr.name);
                let mut label = Rect::from_min_size(pos2(labels.left(), top), vec2(GUTTER, LANE - 1.));
                if !labels.intersects(label) {
                    continue;
                }
                gutter.rect_filled(label, 0., p.surface);
                if selected {
                    gutter.rect_filled(label, 0., tint.gamma_multiply(0.10));
                }
                let expanded = self.automation.open(i);
                let has_points = !f.gain_curve.is_empty() || !f.pan_curve.is_empty() || !f.fx.curves.is_empty();
                let slot = Rect::from_center_size(label.right_center() - vec2(22., 0.), vec2(38., 22.));
                let mut cell = ui.new_child(egui::UiBuilder::new().id_salt(("auto", i)).max_rect(slot));
                cell.shrink_clip_rect(labels);
                cell.spacing_mut().interact_size.y = 22.;
                cell.spacing_mut().button_padding = vec2(3., 1.);
                let text = egui::RichText::new("Auto").size(12.);
                let button = if expanded {
                    active_button(text, tint)
                } else {
                    egui::Button::new(text.color(if has_points { tint } else { p.muted }))
                };
                let response = cell.add_sized(slot.size(), button).on_hover_text("Show or hide track automation");
                if response.hovered() || response.has_focus() {
                    self.hint = Some("Show or hide track automation");
                }
                if response.clicked() {
                    toggle = Some(i);
                }
                label.set_right(slot.left());
                gutter.rect_filled(
                    Rect::from_min_size(label.min, vec2(2., LANE - 1.)),
                    0.,
                    tint,
                );
                let mut clip = label;
                if !state.is_empty() {
                    clip.set_right(label.right() - if state == "Off" { 22. } else { 16. });
                    gutter.text(
                        label.right_center() - vec2(4., 0.),
                        Align2::RIGHT_CENTER,
                        state,
                        FontId::proportional(12.),
                        if f.mute { p.danger } else if f.solo { p.warning } else { p.muted },
                    );
                }
                let mut job = egui::text::LayoutJob::simple(
                    format!("{:02} {}", i + 1, tr.name),
                    FontId::proportional(13.),
                    p.text,
                    clip.width() - 10.,
                );
                job.wrap.max_rows = 1;
                job.wrap.break_anywhere = true;
                let text = gutter.layout_job(job);
                gutter.galley(
                    label.left_center() + vec2(8., -text.size().y / 2.),
                    text,
                    p.text,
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
                    p.accent.gamma_multiply(if self.loop_enabled { 0.15 } else { 0.08 }),
                );
                overlay.rect_stroke(
                    band,
                    0.,
                    if self.loop_enabled {
                        Stroke::new(2., p.accent)
                    } else {
                        Stroke::new(1., p.muted)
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
                Stroke::new(2., p.warning),
            );
            ui.painter().add(egui::Shape::convex_polygon(
                vec![
                    pos2(cursor - 6., head.top()),
                    pos2(cursor + 6., head.top()),
                    pos2(cursor, head.top() + 8.),
                ],
                p.warning,
                Stroke::NONE,
            ));
        });
        if let Some(i) = toggle {
            self.automation.toggle(&self.score.tracks, i);
            if self.automation.open(i) {
                self.select_track(i, false);
                self.reveal_lane = true;
            }
        }
        if let Some(i) = edited {
            self.track_automation_changed(i);
        }
        if let Some(i) = recall {
            self.recall_region(i);
        }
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

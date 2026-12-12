use super::*;
use egui::{Align2, FontId, Id, Pos2, Rect, Sense, Stroke, pos2, vec2};
use std::collections::BTreeSet;
use tidebox::{
    Track,
    engine::{Fader, Point},
};

const HEIGHT: f32 = 54.;
const PAD: f32 = 7.;

#[derive(Default)]
pub(super) struct Editor {
    expanded: BTreeSet<String>,
    pub offsets: Vec<f32>,
    drag: Option<(Id, usize)>,
}

pub(super) struct Grid {
    pub x: f32,
    pub step: f32,
    pub beats: usize,
    pub body: Rect,
    pub labels: Rect,
}

impl Grid {
    fn beat(&self, x: f32, cycles: bool) -> usize {
        let stride = if cycles { 4 } else { 1 };
        let n = ((x - self.x) / (self.step * stride as f32)).round() as usize;
        (n * stride).min(self.beats)
    }
    fn x(&self, beat: usize) -> f32 {
        self.x + self.step * beat as f32
    }
}

#[derive(Clone, Copy)]
enum Parameter {
    Gain,
    Pan,
}
impl Parameter {
    fn max(self) -> f32 {
        match self {
            Self::Gain => 2.,
            Self::Pan => 1.,
        }
    }
    fn label(self, value: f32) -> String {
        match self {
            Self::Gain => format!("{value:.2}×"),
            Self::Pan if value == 0.5 => "Center".into(),
            Self::Pan => format!(
                "{} {:.0}%",
                if value < 0.5 { "L" } else { "R" },
                (value - 0.5).abs() * 200.
            ),
        }
    }
}

impl Editor {
    pub fn layout(&mut self, tracks: &[Track]) {
        self.drag = None;
        self.offsets.clear();
        self.offsets.push(0.);
        let mut y = 0.;
        for track in tracks {
            y += timeline::LANE;
            if self.expanded.contains(&track.name) {
                y += HEIGHT * 2.;
            }
            self.offsets.push(y);
        }
    }
    pub fn toggle(&mut self, tracks: &[Track], i: usize) {
        let name = &tracks[i].name;
        if !self.expanded.remove(name) {
            self.expanded.insert(name.clone());
        }
        self.layout(tracks);
    }
    pub fn open(&self, i: usize) -> bool {
        self.offsets[i + 1] - self.offsets[i] > timeline::LANE
    }
    pub fn draw(
        &mut self,
        ui: &mut Ui,
        grid: &Grid,
        i: usize,
        top: f32,
        fader: &mut Fader,
    ) -> bool {
        let mut changed = false;
        for (row, (parameter, points)) in [
            (Parameter::Gain, &mut fader.gain_curve),
            (Parameter::Pan, &mut fader.pan_curve),
        ]
        .into_iter()
        .enumerate()
        {
            let top = top + row as f32 * HEIGHT;
            let id = ui.scope_id().with(("automation", i, row));
            let rect =
                Rect::from_min_max(pos2(grid.x, top), pos2(grid.x(grid.beats), top + HEIGHT));
            let visible = rect.intersect(grid.body);
            if !visible.is_positive() {
                continue;
            }
            let max = parameter.max();
            let y = |value: f32| rect.bottom() - PAD - (HEIGHT - 2. * PAD) * value / max;
            let pos = |p: Point| pos2(grid.x(p.beat), y(p.value));
            let point = |p: Pos2, cycles: bool| {
                let normalized = ((rect.bottom() - PAD - p.y) / (HEIGHT - 2. * PAD)).clamp(0., 1.);
                let value = if (p.y - rect.center().y).abs() <= 1.5 {
                    max / 2.
                } else {
                    normalized * max
                };
                Point {
                    beat: grid.beat(p.x, cycles),
                    value,
                }
            };
            let hit = |p: Pos2, points: &[Point]| {
                let beat = grid.beat(p.x, false);
                points
                    .binary_search_by_key(&beat, |p| p.beat)
                    .ok()
                    .filter(|&j| pos(points[j]).distance(p) <= 7.)
            };
            let r = ui
                .interact(visible, id, Sense::click_and_drag())
                .on_hover_cursor(egui::CursorIcon::Crosshair);
            let cycles = ui.input(|i| i.modifiers.shift);
            if r.secondary_clicked()
                && let Some(p) = r.interact_pointer_pos()
                && let Some(j) = hit(p, points)
            {
                points.remove(j);
                changed = true;
            } else if r.clicked()
                && let Some(p) = r.interact_pointer_pos()
            {
                let new = point(p, cycles);
                match points.binary_search_by_key(&new.beat, |p| p.beat) {
                    Ok(j) if points[j] != new => {
                        points[j] = new;
                        changed = true;
                    }
                    Ok(_) => (),
                    Err(j) => {
                        points.insert(j, new);
                        changed = true;
                    }
                }
            }
            if r.drag_started_by(egui::PointerButton::Primary) {
                self.drag = ui
                    .input(|i| i.pointer.press_origin())
                    .and_then(|p| hit(p, points))
                    .map(|j| (id, j));
            }
            let dragging = self
                .drag
                .filter(|(key, _)| *key == id && (r.dragged() || r.drag_stopped()));
            if let Some((_, j)) = dragging
                && let Some(p) = r.interact_pointer_pos()
            {
                let mut new = point(p, cycles);
                let first = if j == 0 { 0 } else { points[j - 1].beat + 1 };
                let last = points
                    .get(j + 1)
                    .map_or(grid.beats, |p| grid.beats.min(p.beat - 1));
                new.beat = if cycles {
                    let lo = first.div_ceil(4) * 4;
                    let hi = last / 4 * 4;
                    if lo <= hi {
                        new.beat.clamp(lo, hi)
                    } else {
                        points[j].beat
                    }
                } else {
                    new.beat.clamp(first, last)
                };
                if points[j] != new {
                    points[j] = new;
                    changed = true;
                }
            }
            if r.drag_stopped() {
                self.drag = None;
            }
            let cursor = dragging.map(|(_, j)| points[j]).or_else(|| {
                r.hover_pos()
                    .map(|p| hit(p, points).map_or_else(|| point(p, cycles), |j| points[j]))
            });
            let ink = accent(i);
            let paint = ui.painter().with_clip_rect(visible);
            paint.rect_filled(rect, 0., WELL.gamma_multiply(0.62));
            paint.hline(visible.x_range(), top, Stroke::new(1., LINE));
            paint.hline(visible.x_range(), rect.center().y, Stroke::new(1., CONTROL));
            let points = &points[..points.partition_point(|p| p.beat <= grid.beats)];
            let left = points
                .partition_point(|p| grid.x(p.beat) < visible.left())
                .saturating_sub(1);
            let right = (points.partition_point(|p| grid.x(p.beat) <= visible.right()) + 1)
                .min(points.len());
            let stroke = Stroke::new(1.7, ink);
            if let Some(a) = points.first() {
                paint.hline(rect.left()..=pos(*a).x, y(a.value), stroke);
                let b = *points.last().unwrap();
                paint.hline(pos(b).x..=rect.right(), y(b.value), stroke);
                for pair in points[left..right].windows(2) {
                    paint.line_segment([pos(pair[0]), pos(pair[1])], stroke);
                }
                for p in &points[left..right] {
                    paint.circle_filled(pos(*p), 4., ink);
                    paint.circle_filled(pos(*p), 2., WELL);
                }
            }
            if let Some(p) = cursor {
                paint.vline(pos(p).x, rect.y_range(), Stroke::new(1., GOLD));
                paint.circle_filled(pos(p), 4., GOLD);
            }
            let gutter = ui.painter().with_clip_rect(grid.labels);
            let label = Rect::from_min_size(
                pos2(grid.labels.left(), top),
                vec2(grid.labels.width(), HEIGHT),
            );
            gutter.rect_filled(label, 0., PANEL);
            gutter.hline(label.x_range(), top, Stroke::new(1., LINE));
            let (title, scale) = match parameter {
                Parameter::Gain => ("Gain", "0 – 2×"),
                Parameter::Pan => ("Pan", "Up R  ·  Down L"),
            };
            gutter.text(
                label.min + vec2(10., 15.),
                Align2::LEFT_CENTER,
                title,
                FontId::proportional(13.),
                ink,
            );
            let at = label.min + vec2(10., 36.);
            if let Some(p) = cursor {
                let time = if p.beat == grid.beats {
                    "End".into()
                } else {
                    format!("{:02}.{}", p.beat / 4 + 1, p.beat % 4 + 1)
                };
                gutter.text(
                    at,
                    Align2::LEFT_CENTER,
                    format!("{time}  {}", parameter.label(p.value)),
                    FontId::proportional(12.),
                    GOLD,
                );
            } else {
                gutter.text(
                    at,
                    Align2::LEFT_CENTER,
                    scale,
                    FontId::proportional(12.),
                    MUTED,
                );
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{
        Event,
        PointerButton::{Primary, Secondary},
    };
    use egui_kittest::Harness;

    #[test]
    fn editing_scrolled_lanes_preserves_neighbors_and_other_parameters() {
        let mut h = Harness::new_ui_state(
            |ui, (editor, fader): &mut (Editor, Fader)| {
                let grid = Grid {
                    x: -60.,
                    step: 20.,
                    beats: 32,
                    body: Rect::from_min_max(pos2(100., 50.), pos2(580., 200.)),
                    labels: Rect::from_min_max(pos2(0., 50.), pos2(100., 200.)),
                };
                ui.allocate_rect(grid.body, Sense::hover());
                editor.draw(ui, &grid, 0, 50., fader);
            },
            (Editor::default(), Fader::default()),
        );
        h.run();
        let mut gesture = |from, to, button| {
            h.event(Event::PointerMoved(from));
            h.step();
            h.event(Event::PointerButton {
                pos: from,
                button,
                pressed: true,
                modifiers: Modifiers::NONE,
            });
            h.step();
            h.event(Event::PointerMoved(to));
            h.step();
            h.event(Event::PointerButton {
                pos: to,
                button,
                pressed: false,
                modifiers: Modifiers::NONE,
            });
            h.step();
        };
        let a = pos2(139., 77.);
        let b = pos2(260., 57.);
        let pan = pos2(338., 151.);
        gesture(a, a, Primary);
        gesture(b, b, Primary);
        gesture(pan, pan, Primary);
        gesture(a, pos2(302., 87.), Primary);
        gesture(b, b, Secondary);
        let f = &h.state().1;
        assert_eq!(
            f.gain_curve,
            [Point {
                beat: 15,
                value: 0.5
            }]
        );
        assert_eq!(
            f.pan_curve,
            [Point {
                beat: 20,
                value: 0.
            }]
        );
    }
}

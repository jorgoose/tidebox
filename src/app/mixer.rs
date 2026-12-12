use super::*;
use egui::{Button, DragValue, Rect, RichText, ScrollArea, Slider, Stroke, pos2, vec2};

#[derive(Clone, Copy, Default)]
pub(super) struct Meter {
    level: f32, // dB above the -60 dB floor
    hold: f32,
}
impl Meter {
    pub(super) fn over(self) -> bool {
        self.hold > 0.
    }
    fn update(&mut self, peak: f32, dt: f32) {
        let level = if peak > 0. {
            (60. + 20. * peak.log10()).clamp(0., 60.)
        } else {
            0.
        };
        self.level = level.max(self.level - 24. * dt);
        self.hold = if peak > 1. {
            1.
        } else {
            (self.hold - dt).max(0.)
        };
    }
    fn draw(self, ui: &Ui, rect: Rect, vertical: bool) {
        let p = ui.painter();
        p.rect_filled(rect, 1., WELL);
        let length = if vertical {
            rect.height()
        } else {
            rect.width()
        };
        for i in 0..30 {
            let step = length / 30.;
            let amount = (self.level / 2. - i as f32).min(1.);
            if amount <= 0. {
                break;
            }
            let a = i as f32 * step;
            let b = a + amount * (step - 1.);
            let bar = if vertical {
                Rect::from_min_max(
                    pos2(rect.left(), rect.bottom() - b),
                    pos2(rect.right(), rect.bottom() - a),
                )
            } else {
                Rect::from_min_max(
                    pos2(rect.left() + a, rect.top()),
                    pos2(rect.left() + b, rect.bottom()),
                )
            };
            p.rect_filled(
                bar,
                0.,
                if self.over() && i >= 28 {
                    RED
                } else if i >= 24 {
                    GOLD
                } else {
                    TEAL
                },
            );
        }
    }
}
impl Studio {
    pub(super) fn read_meters(&mut self) {
        let now = Instant::now();
        let elapsed = (now - self.meter_time).as_secs_f32();
        self.meter_time = now;
        if let Some((_, c)) = &self.live {
            for (i, meter) in self.meters.iter_mut().enumerate() {
                meter.update(c.peak(i.checked_sub(1)), elapsed);
            }
        }
    }
    pub(super) fn mixer(&mut self, ui: &mut Ui) {
        let vertical = self.workspace == Workspace::Mix;
        ui.horizontal(|ui| {
            ui.heading("Mixer");
            ui.weak(format!("{} tracks", self.score.tracks.len()));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.expand_button(ui, Workspace::Mix)
            });
        });
        ui.separator();
        let solo = self.any_solo();
        let mut changed = false;
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        if vertical {
            ScrollArea::vertical()
                .id_salt("strip-height")
                .show(ui, |ui| {
                    let h = ui.available_height().max(224.);
                    ui.horizontal_top(|ui| {
                        let size = vec2(96., h);
                        changed |= self.channel(ui, None, solo, true, size);
                        ScrollArea::horizontal()
                            .id_salt("strips")
                            .auto_shrink([false; 2])
                            .show(ui, |ui| {
                                ui.horizontal_top(|ui| {
                                    for i in 0..self.score.tracks.len() {
                                        changed |= self.channel(ui, Some(i), solo, true, size);
                                    }
                                });
                            });
                    });
                });
        } else {
            changed |= self.channel(ui, None, solo, false, vec2(ui.available_width(), 74.));
            ScrollArea::vertical()
                .id_salt("mix")
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    for i in 0..self.score.tracks.len() {
                        changed |=
                            self.channel(ui, Some(i), solo, false, vec2(ui.available_width(), 74.));
                    }
                });
        }
        if changed {
            self.mix_changed();
        }
    }
    fn channel(
        &mut self,
        ui: &mut Ui,
        index: Option<usize>,
        solo: bool,
        vertical: bool,
        size: egui::Vec2,
    ) -> bool {
        let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
        let name = index.map(|i| self.score.tracks[i].name.as_str());
        let selected = name.is_some() && self.selected_track.as_deref() == name;
        if selected && std::mem::take(&mut self.reveal_mix) {
            ui.scroll_to_rect(rect, None);
        }
        if !ui.is_rect_visible(rect) {
            return false;
        }
        let mut child = ui.new_child(egui::UiBuilder::new().id_salt(index).max_rect(rect));
        let ui = &mut child;
        let meter = self.meters[index.map_or(0, |i| i + 1)];
        let tint = index.map_or(TEXT, accent);
        let p = ui.painter().clone();
        let bg = if selected {
            CONTROL
        } else if index.is_none() {
            RAIL
        } else {
            PANEL
        };
        p.rect_filled(rect, 2., bg);
        let w = size.x;
        let h = size.y;
        let slot = |x, y, w, h| Rect::from_min_size(rect.min + vec2(x, y), vec2(w, h));
        if vertical {
            p.rect_filled(slot(0., 0., w, 3.), 0., tint);
            p.vline(rect.right() - 1., rect.y_range(), Stroke::new(1., LINE));
        } else {
            p.rect_filled(slot(0., 0., 3., h), 0., tint);
            p.hline(rect.x_range(), rect.bottom() - 1., Stroke::new(1., LINE));
        }
        let mut clicked = false;
        let mut changed = false;
        let mut hint = None;
        let gain = if let (Some(name), Some(i)) = (name, index) {
            let f = self.doc.mix.get_mut(name).unwrap();
            let state = if f.mute {
                "Muted"
            } else if solo && !f.solo {
                "Excluded by solo"
            } else {
                ""
            };
            let label = if vertical {
                slot(2., 5., w - 4., 26.)
            } else {
                slot(6., 2., w - 80., 26.)
            };
            let r = ui
                .put(
                    label,
                    Button::new(
                        RichText::new(format!("{:02}  {name}", i + 1))
                            .color(tint)
                            .strong(),
                    )
                    .frame(false)
                    .truncate(),
                )
                .on_hover_ui(|ui| {
                    ui.label(name);
                    if !state.is_empty() {
                        ui.label(state);
                    }
                });
            clicked |= r.clicked();
            if r.hovered() || r.has_focus() {
                hint = Some("Select track · Alt+M mute · Alt+S solo");
            }
            for (j, (value, key, color, help)) in [
                (&mut f.mute, "M", RED, "Mute · Alt+M"),
                (&mut f.solo, "S", GOLD, "Solo · Alt+S"),
            ]
            .into_iter()
            .enumerate()
            {
                let r = if vertical {
                    slot(12. + 38. * j as f32, 34., 34., 26.)
                } else {
                    slot(w - 68. + 33. * j as f32, 2., 30., 26.)
                };
                let button = if *value {
                    Button::new(RichText::new(key).strong().color(BG)).fill(color)
                } else {
                    Button::new(key).stroke(Stroke::new(1., MUTED))
                };
                let response = ui.put(r, button).on_hover_text(help);
                if response.hovered() || response.has_focus() {
                    hint = Some(help);
                }
                if response.clicked() {
                    *value = !*value;
                    changed = true;
                }
            }
            &mut f.gain
        } else {
            ui.put(
                slot(6., 4., w - 12., 24.),
                egui::Label::new(RichText::new("Master").strong()),
            );
            &mut self.doc.master
        };
        let (slider, value, level) = if vertical {
            (
                slot(22., 68., 32., h - 112.),
                slot(22., h - 35., 52., 28.),
                slot(65., 68., 6., h - 112.),
            )
        } else {
            (
                slot(10., 30., w - 76., 26.),
                slot(w - 58., 30., 54., 26.),
                slot(10., 60., w - 16., 6.),
            )
        };
        if meter.over() {
            let at = if vertical {
                pos2(rect.right() - 5., rect.bottom() - 40.)
            } else {
                pos2(rect.right() - 7., rect.bottom() - 2.)
            };
            p.text(
                at,
                egui::Align2::RIGHT_BOTTOM,
                "OVER",
                egui::FontId::monospace(11.),
                RED,
            );
        }
        ui.spacing_mut().slider_width = if vertical {
            slider.height()
        } else {
            slider.width()
        };
        let mut rail = ui.new_child(egui::UiBuilder::new().max_rect(slider));
        let v = rail.visuals_mut();
        v.widgets.inactive.bg_fill = WELL;
        v.widgets.hovered.bg_fill = BG;
        v.widgets.active.bg_fill = BG;
        v.widgets.inactive.fg_stroke = Stroke::new(2., TEXT);
        v.widgets.hovered.fg_stroke = Stroke::new(2., GOLD);
        v.widgets.active.fg_stroke = Stroke::new(2., GOLD);
        v.selection.bg_fill = tint;
        let mut fader = Slider::new(gain, 0.0..=2.)
            .show_value(false)
            .trailing_fill(true)
            .fixed_decimals(2);
        if vertical {
            fader = fader.vertical();
        }
        let r = rail.put(slider, fader).on_hover_text("Gain · unity 1.00");
        if vertical {
            p.hline(
                slider.left() - 4. ..=slider.left() + 3.,
                slider.center().y,
                Stroke::new(2., TEXT),
            );
        } else {
            p.vline(
                slider.center().x,
                slider.top()..=slider.top() + 5.,
                Stroke::new(2., TEXT),
            );
        }
        let numeric = ui
            .put(
                value,
                DragValue::new(gain)
                    .speed(0.01)
                    .range(0.0..=2.)
                    .fixed_decimals(2),
            )
            .on_hover_text("Type exact gain · 0.00 to 2.00");
        if r.hovered() || r.has_focus() || numeric.hovered() || numeric.has_focus() {
            hint = Some("Gain 0–2 · unity at 1.00 · click the value to type");
        }
        if hint.is_some() {
            self.hint = hint;
        }
        meter.draw(ui, level, vertical);
        changed |= r.changed() || numeric.changed();
        if let Some(i) = index
            && (clicked || changed || r.clicked() || r.dragged() || numeric.clicked())
        {
            self.select_track(i, true);
        }
        changed
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn db_fall_and_peak_hold() {
        let mut m = Meter::default();
        m.update(0.1, 0.);
        assert!((m.level - 40.).abs() < 0.001);
        m.update(1.2, 0.);
        m.update(0., 0.5);
        assert_eq!(m.level, 48.);
        assert!(m.over());
        m.update(0., 0.5);
        assert!(!m.over());
        m.update(0., 2.);
        assert_eq!(m.level, 0.);
    }
}

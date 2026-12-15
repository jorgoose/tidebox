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
        let colors = palette(ui.visuals().dark_mode);
        let p = ui.painter();
        p.rect_filled(rect, 1., colors.field);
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
                    colors.danger
                } else if i >= 24 {
                    colors.warning
                } else {
                    colors.success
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
        let tracks = self.score.tracks.len();
        pane_header(ui, "Mixer", |ui| {
            ui.weak(if tracks == 1 {
                "1 track".into()
            } else {
                format!("{tracks} tracks")
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                self.expand_button(ui, Workspace::Mix)
            });
        });

        let solo = self.any_solo();
        let mut changed = false;
        ui.spacing_mut().item_spacing = egui::Vec2::ZERO;
        if vertical {
            ScrollArea::vertical()
                .id_salt("strip-height")
                .show(ui, |ui| {
                    let h = ui.available_height().max(244.);
                    let w = (ui.available_width() / (tracks + 1) as f32)
                        .floor()
                        .clamp(104., 200.);
                    ui.horizontal_top(|ui| {
                        let size = vec2(w, h);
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
            let height = (ui.available_height() / (tracks + 1) as f32)
                .floor()
                .clamp(54., 68.);
            changed |= self.channel(ui, None, solo, false, vec2(ui.available_width(), height));
            ScrollArea::vertical()
                .id_salt("mix")
                .auto_shrink([false; 2])
                .show(ui, |ui| {
                    for i in 0..self.score.tracks.len() {
                        changed |= self.channel(
                            ui,
                            Some(i),
                            solo,
                            false,
                            vec2(ui.available_width(), height),
                        );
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
        let colors = palette(ui.visuals().dark_mode);
        let meter = self.meters[index.map_or(0, |i| i + 1)];
        let tint = index.map_or(colors.text, |i| colors.track(i));
        let p = ui.painter().clone();
        if selected {
            p.rect_filled(rect, 0., tint.gamma_multiply(0.10));
        }
        let w = size.x;
        let h = size.y;
        let slot = |x, y, w, h| Rect::from_min_size(rect.min + vec2(x, y), vec2(w, h));
        if vertical {
            p.rect_filled(slot(0., 0., w, 2.), 0., tint);
            p.vline(
                rect.right() - 1.,
                rect.y_range(),
                Stroke::new(1., colors.line),
            );
        } else {
            p.rect_filled(slot(0., 0., 2., h), 0., tint);
            p.hline(
                rect.x_range(),
                rect.bottom() - 1.,
                Stroke::new(1., colors.line),
            );
        }
        let inset = (h - 54.) * 0.25;
        if !vertical {
            ui.spacing_mut().interact_size.y = 22.;
            ui.spacing_mut().button_padding.y = 2.;
        }
        let title = if vertical {
            slot(4., 5., w - 8., 26.)
        } else {
            slot(
                10.,
                inset,
                w - 116. - if meter.over() { 36. } else { 0. },
                24.,
            )
        };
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
            let label = RichText::new(format!("{:02}  {name}", i + 1))
                .color(colors.text)
                .size(13.);
            let button = if vertical {
                Button::new(label)
            } else {
                Button::new((label, egui::Atom::grow()))
            };
            let r = ui
                .put(title, button.frame_when_inactive(false).truncate())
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
            let fx_rect = if vertical {
                slot(w / 2. - 49., 34., 32., 28.)
            } else {
                slot(w - 100., inset + 1., 30., 22.)
            };
            let label = RichText::new("FX").size(12.).strong();
            let fx = if f.fx.enabled.is_empty() {
                Button::new(label)
            } else {
                active_button(label, tint)
            }
            .wrap_mode(egui::TextWrapMode::Extend);
            let response = ui
                .put(fx_rect, fx)
                .on_hover_text("Track effects and automation");
            if response.hovered() || response.has_focus() {
                hint = Some("FX · EQ, delay, reverb and compression");
            }
            if response.clicked() {
                self.fx_panel = Some(fx::Panel::new(name, &f.fx));
                clicked = true;
            }
            for (j, (value, key, color, help)) in [
                (&mut f.mute, "M", colors.danger, "Mute · Alt+M"),
                (&mut f.solo, "S", colors.warning, "Solo · Alt+S"),
            ]
            .into_iter()
            .enumerate()
            {
                let r = if vertical {
                    slot(w / 2. - 14. + 33. * j as f32, 34., 30., 28.)
                } else {
                    slot(w - 66. + 32. * j as f32, inset + 1., 28., 22.)
                };
                let button = if *value {
                    active_button(RichText::new(key).strong(), color)
                } else {
                    Button::new(key)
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
            let text = RichText::new("Master").strong();
            if vertical {
                ui.put(title, egui::Label::new(text));
            } else {
                column_label(ui, title, text);
            }
            &mut self.doc.master
        };
        let (slider, value, level) = if vertical {
            (
                slot(w / 2. - 30., 84., 32., h - 132.),
                slot(w / 2. - 28., h - 36., 56., 28.),
                slot(w / 2. + 16., 84., 8., h - 132.),
            )
        } else {
            (
                slot(10., 24. + 2. * inset, w - 84., 24.),
                slot(w - 66., 26. + 2. * inset, 60., 24.),
                slot(10., h - 7. - inset, w - 84., 4.),
            )
        };
        if meter.over() {
            let at = if vertical {
                rect.min + vec2(w / 2., 73.)
            } else {
                rect.min + vec2(w - if index.is_some() { 122. } else { 88. }, inset + 12.)
            };
            p.text(
                at,
                egui::Align2::CENTER_CENTER,
                "OVER",
                egui::FontId::monospace(12.),
                colors.danger,
            );
        }
        ui.spacing_mut().slider_width = if vertical {
            slider.height()
        } else {
            slider.width()
        };
        let mut rail = ui.new_child(egui::UiBuilder::new().max_rect(slider));
        let v = rail.visuals_mut();
        v.widgets.inactive.bg_fill = colors.line;
        v.widgets.hovered.bg_fill = colors.canvas;
        v.widgets.active.bg_fill = colors.canvas;
        v.widgets.inactive.fg_stroke = Stroke::new(2., colors.text);
        v.widgets.hovered.fg_stroke = Stroke::new(2., colors.accent);
        v.widgets.active.fg_stroke = Stroke::new(2., colors.accent);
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
                Stroke::new(2., colors.text),
            );
        } else {
            p.vline(
                slider.center().x,
                slider.top()..=slider.top() + 5.,
                Stroke::new(2., colors.text),
            );
        }
        ui.style_mut().override_font_id = Some(egui::FontId::monospace(12.));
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

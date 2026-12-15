use super::*;
use egui::{Button, DragValue, RichText, Slider, vec2};
use tidebox::effects::{Effect, ORDER, Param, Rack};

pub(super) struct Panel {
    track: String,
    selected: Effect,
}
impl Panel {
    pub fn new(track: &str, fx: &Rack) -> Self {
        Self {
            track: track.into(),
            selected: fx.enabled.first().copied().unwrap_or(Effect::Eq),
        }
    }
}

fn knob(ui: &mut Ui, param: Param, fx: &mut Rack) -> bool {
    let spec = param.spec();
    let mut value = fx.value(param);
    let changed = if param == Param::Division {
        let before = value;
        egui::ComboBox::from_id_salt("division")
            .width(252.)
            .selected_text(param.display(value))
            .show_ui(ui, |ui| {
                for n in 0..=spec.max as usize {
                    ui.selectable_value(&mut value, n as f32, param.display(n as f32));
                }
            })
            .response
            .on_hover_text(spec.label);
        value != before
    } else {
        let scale = if spec.unit == "%" { 100. } else { 1. };
        let decimals = if matches!(param, Param::MidHz | Param::Release) || scale == 100. {
            0
        } else {
            1
        };
        value *= scale;
        let range = spec.min * scale..=spec.max * scale;
        ui.spacing_mut().slider_width = 164.;
        let slider = ui
            .add(
                Slider::new(&mut value, range.clone())
                    .show_value(false)
                    .fixed_decimals(decimals),
            )
            .on_hover_text(spec.label);
        let number = ui
            .add_sized(
                [80., 28.],
                DragValue::new(&mut value)
                    .range(range)
                    .speed(if decimals == 0 { 1. } else { 0.1 })
                    .fixed_decimals(decimals)
                    .suffix(spec.unit),
            )
            .on_hover_text("Click to type an exact value");
        value /= scale;
        slider.changed() || number.changed()
    };
    if changed {
        if value == spec.initial {
            fx.values.remove(&param);
        } else {
            fx.values.insert(param, value);
        }
    }
    changed
}

impl Studio {
    pub(super) fn effect_dialog(&mut self, ctx: &egui::Context) {
        let panel = self.fx_panel.as_mut().unwrap();
        let Some(index) = self.score.tracks.iter().position(|t| t.name == panel.track) else {
            self.fx_panel = None;
            return;
        };
        let fx = &mut self.doc.mix.get_mut(&panel.track).unwrap().fx;
        let mut changed = false;
        let mut lane = None;
        let mut close = false;
        modal(ctx, "track-fx", |ui| {
            let p = palette(ui.visuals().dark_mode);
            ui.set_width(660.);
            ui.horizontal(|ui| {
                ui.heading("Effects rack");
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("{:02}  {}", index + 1, panel.track))
                            .color(p.track(index)),
                    )
                    .truncate(),
                )
                .on_hover_text(&panel.track);
            });
            ui.separator();
            ui.horizontal_top(|ui| {
                ui.set_height(201.);
                ui.vertical(|ui| {
                    ui.set_width(184.);
                    ui.weak("Signal chain");
                    for (i, effect) in ORDER.into_iter().enumerate() {
                        ui.horizontal(|ui| {
                            let selected = panel.selected == effect;
                            let button = Button::new(format!("{:02}  {}", i + 1, effect.name()))
                                .selected(selected);
                            if ui.add_sized([130., 36.], button).clicked() {
                                panel.selected = effect;
                            }
                            let on = fx.enabled.contains(&effect);
                            let button = if on {
                                active_button(RichText::new("On"), p.track(index))
                            } else {
                                Button::new("Off")
                            };
                            if ui
                                .add_sized([44., 28.], button)
                                .on_hover_text(format!(
                                    "{} {}",
                                    if on { "Bypass" } else { "Enable" },
                                    effect.name()
                                ))
                                .clicked()
                            {
                                if on {
                                    fx.enabled.remove(&effect);
                                } else {
                                    fx.enabled.insert(effect);
                                }
                                panel.selected = effect;
                                changed = true;
                            }
                        });
                    }
                });
                ui.separator();
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.strong(panel.selected.name());
                        if fx.enabled.contains(&panel.selected) {
                            ui.colored_label(p.track(index), "Active");
                        } else {
                            ui.weak("Bypassed");
                        }
                    });
                    ui.add_space(4.);
                    for &param in panel.selected.params() {
                        ui.push_id(param as usize, |ui| {
                            ui.horizontal(|ui| {
                                ui.add_sized([108., 28.], egui::Label::new(param.spec().label));
                                let points = fx.curves.get(&param).map_or(0, |c| {
                                    c.partition_point(|p| p.beat <= self.score.cycles as usize * 4)
                                });
                                if points > 0 {
                                    ui.allocate_ui(vec2(252., 28.), |ui| {
                                        ui.colored_label(
                                            p.accent,
                                            format!(
                                                "Automated · {points} {}",
                                                if points == 1 { "point" } else { "points" }
                                            ),
                                        );
                                        if ui.button("Clear curve").clicked() {
                                            fx.curves.remove(&param);
                                            changed = true;
                                        }
                                    });
                                } else {
                                    changed |= knob(ui, param, fx);
                                }
                                if ui
                                    .add_sized(
                                        [62., 28.],
                                        Button::new(if points > 0 { "Edit" } else { "Draw" }),
                                    )
                                    .on_hover_text(format!(
                                        "Open {} automation",
                                        param.spec().label
                                    ))
                                    .clicked()
                                {
                                    lane = Some(param);
                                }
                            });
                        });
                    }
                });
            });
            ui.weak("Draw opens an automation lane. Points override the manual value. Off bypasses the effect.");
            footer(ui, |ui| close = ui.button("Close").clicked());
        });
        if changed {
            self.track_automation_changed(index);
        }
        if let Some(param) = lane {
            self.workspace = Workspace::Arrangement;
            self.automation.show_param(&self.score.tracks, index, param);
            self.select_track(index, true);
            self.reveal_lane = true;
        }
        if close || lane.is_some() {
            self.fx_panel = None;
        }
    }
}

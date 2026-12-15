use super::*;
use egui::{Button, RichText, TextEdit};
use tidebox::{
    audio::SceneLaunch,
    project::{Quantize, Region, SLOTS, Scene},
};

#[derive(Default)]
pub(super) struct Performance {
    pub visible: bool,
    pub editor: Option<Editor>,
    pub pending: Option<(usize, SceneLaunch)>,
    active: Option<usize>,
}

pub(super) struct Editor {
    slot: usize,
    name: String,
    focus: bool,
    clearing: bool,
}

const KEYS: [Key; SLOTS] = [
    Key::Num1,
    Key::Num2,
    Key::Num3,
    Key::Num4,
    Key::Num5,
    Key::Num6,
    Key::Num7,
    Key::Num8,
];

impl Studio {
    pub(super) fn playing_controls(&self) -> impl Iterator<Item = &Controls> {
        self.live
            .iter()
            .map(|(_, c)| c.as_ref())
            .chain(self.submitted.iter().map(|s| s.controls.as_ref()))
    }

    fn commit_scene(&mut self, slot: usize) {
        self.doc.scenes.slots[slot]
            .as_ref()
            .unwrap()
            .recall(&mut self.doc.mix);
        self.performance.active = Some(slot);
        self.project_changed();
    }

    // A staged scene is not part of the project mix until the callback
    // acknowledges it. Cancellation and the boundary race on one atomic.
    pub(super) fn settle_scene(&mut self, cancel: bool) {
        let Some((slot, _)) = self.performance.pending else {
            return;
        };
        let audio = self.audio.as_ref().unwrap();
        if !cancel && audio.scene_pending() {
            return;
        }
        self.performance.pending = None;
        if !cancel || !audio.cancel_scene() {
            self.commit_scene(slot);
        }
    }

    pub(super) fn manual_mix_edit(&mut self) {
        self.performance.active = None;
        if self.performance.pending.take().is_some() && !self.audio.as_ref().unwrap().cancel_scene()
        {
            // An edit arrived in the frame the callback fired, before we
            // displayed that scene. Keep the mixer the performer edited.
            self.publish_manual_mix();
        }
    }

    fn publish_manual_mix(&self) {
        for controls in self.playing_controls() {
            controls.update(&self.doc.mix, self.doc.master);
            controls.update_automation(&self.doc.mix, None);
        }
    }

    pub(super) fn launch_scene(&mut self, slot: usize) {
        if self.doc.scenes.slots[slot].is_none() {
            return;
        }
        let repeat = self.performance.pending.is_some_and(|(i, _)| i == slot);
        self.settle_scene(true);
        if repeat {
            return;
        }
        let scene = self.doc.scenes.slots[slot].as_ref().unwrap();
        if !self
            .score
            .tracks
            .iter()
            .any(|t| scene.tracks.contains_key(&t.name))
        {
            self.message = format!("No tracks match scene {}", slot + 1);
            return;
        }
        if self.running {
            let launch = self.audio.as_ref().unwrap().queue_scene(
                self.doc.scenes.launch,
                scene,
                &self.doc.mix,
                self.doc.master,
                self.playing_controls(),
            );
            self.performance.pending = Some((slot, launch));
        } else {
            self.commit_scene(slot);
            self.publish_manual_mix();
        }
    }

    pub(super) fn scene_keys(&mut self, ctx: &egui::Context) {
        let mut slot = None;
        ctx.input_mut(|input| {
            input.events.retain(|event| {
                if let egui::Event::Key {
                    key,
                    pressed: true,
                    repeat,
                    modifiers,
                    ..
                } = event
                    && modifiers.matches_exact(Modifiers::CTRL)
                    && let Some(i) = KEYS.iter().position(|k| k == key)
                {
                    if !repeat {
                        slot = Some(i);
                    }
                    return false;
                }
                true
            })
        });
        if let Some(i) = slot {
            self.launch_scene(i);
        }
    }

    pub(super) fn scene_status(&self, p: &Palette) -> Option<(&str, Color32)> {
        let (i, color) = if let Some((i, _)) = self.performance.pending {
            (i, p.warning)
        } else {
            (self.performance.active?, p.accent)
        };
        Some((&self.doc.scenes.slots[i].as_ref()?.name, color))
    }

    pub(super) fn scene_strip(&mut self, ui: &mut Ui) {
        let p = palette(ui.visuals().dark_mode);
        ui.horizontal_centered(|ui| {
            ui.spacing_mut().item_spacing.x = 5.;
            ui.spacing_mut().interact_size.y = 28.;
            ui.label("Launch");
            let when = &mut self.doc.scenes.launch;
            let old = *when;
            let label = match old {
                Quantize::Now => "Now",
                Quantize::Beat => "Beat",
                Quantize::Cycle => "Cycle",
            };
            egui::ComboBox::from_id_salt("scene-launch")
                .width(80.)
                .selected_text(label)
                .show_ui(ui, |ui| {
                    ui.selectable_value(when, Quantize::Now, "Now");
                    ui.selectable_value(when, Quantize::Beat, "Beat");
                    ui.selectable_value(when, Quantize::Cycle, "Cycle");
                })
                .response
                .on_hover_text("Switch immediately, on the next beat or on the next cycle");
            if *when != old {
                self.settle_scene(true);
                self.project_changed();
            }
            ui.separator();
            let width = (ui.available_width() + 5.) / SLOTS as f32 - 5.;
            for i in 0..SLOTS {
                let scene = self.doc.scenes.slots[i].as_ref();
                let queued = self.performance.pending.is_some_and(|(j, _)| i == j);
                let active = self.performance.active == Some(i);
                let number = i + 1;
                let label = match scene {
                    Some(scene) => format!("{number}  {}", scene.name),
                    None => format!("+  {number}"),
                };
                let ink = if queued { p.warning } else { p.accent };
                let button = if queued || active {
                    Button::new(RichText::new(label).strong().color(ink)).fill(if queued {
                        ink.gamma_multiply(0.15)
                    } else {
                        p.selection
                    })
                } else if scene.is_some() {
                    Button::new(label)
                } else {
                    Button::new(RichText::new(label).color(p.muted))
                        .stroke(egui::Stroke::new(1., p.subtle))
                };
                let r = ui
                    .add_sized([width, 28.], button.truncate())
                    .on_hover_ui(|ui| {
                        if let Some(scene) = scene {
                            ui.strong(&scene.name);
                            ui.label(format!(
                                "Ctrl+{number} · {} · Right-click to edit",
                                if queued {
                                    "Cancel queued launch"
                                } else {
                                    "Launch"
                                }
                            ));
                        } else {
                            ui.label("Capture the current mix");
                        }
                    });
                if queued || active {
                    ui.painter().hline(
                        r.rect.x_range(),
                        r.rect.bottom() - 1.,
                        egui::Stroke::new(2., ink),
                    );
                }
                if r.hovered() || r.has_focus() {
                    self.hint = Some(if queued {
                        "Queued · Click again to cancel"
                    } else if scene.is_some() {
                        "Ctrl+1–8 to launch · Right-click to rename, replace or clear"
                    } else {
                        "Capture a scene from the current mix"
                    });
                }
                if r.secondary_clicked() || (scene.is_none() && r.clicked()) {
                    self.performance.editor = Some(Editor {
                        slot: i,
                        name: scene.map_or_else(String::new, |s| s.name.clone()),
                        focus: true,
                        clearing: false,
                    });
                } else if r.clicked() {
                    self.launch_scene(i);
                }
            }
        });
    }

    pub(super) fn scene_dialog(&mut self, ctx: &egui::Context) {
        let edit = self.performance.editor.as_mut().unwrap();
        let slot = edit.slot;
        let current = self.doc.scenes.slots[slot].as_ref();
        enum Action {
            Close,
            Capture,
            Rename,
            Clear,
        }
        let mut action = None;
        modal(ctx, "scene-editor", |ui| {
            let p = palette(ui.visuals().dark_mode);
            ui.set_width(420.);
            ui.heading(format!("Performance scene {}", slot + 1));
            if edit.clearing {
                ui.label("Remove this snapshot? The current mixer settings will stay in place.");
                footer(ui, |ui| {
                    if ui.button("Remove scene").clicked() {
                        action = Some(Action::Clear);
                    }
                    if ui.button("Back").clicked() {
                        edit.clearing = false;
                    }
                });
                return;
            }
            let name = ui.add(
                TextEdit::singleline(&mut edit.name)
                    .hint_text("Scene name")
                    .desired_width(f32::INFINITY),
            );
            if edit.focus {
                if ui.is_sizing_pass() || ui.input(|i| i.pointer.any_click()) {
                    ctx.request_repaint();
                } else {
                    name.request_focus();
                    edit.focus = false;
                }
            }
            let valid = Region::valid_name(edit.name.trim());
            let can_capture = valid && !self.score.tracks.is_empty();
            ui.label("Capture track levels, mute, solo and FX. Master level and automation stay independent.");
            if self.score.tracks.is_empty() {
                ui.colored_label(p.warning, "Apply a score with tracks to capture a scene.");
            }
            footer(ui, |ui| {
                if ui
                    .add_enabled(
                        can_capture,
                        primary(
                            p,
                            if current.is_some() {
                                "Replace mix"
                            } else {
                                "Capture"
                            },
                        ),
                    )
                    .clicked()
                    || (current.is_none()
                        && can_capture
                        && name.lost_focus()
                        && ui.input(|i| i.key_pressed(Key::Enter)))
                {
                    action = Some(Action::Capture);
                }
                if let Some(scene) = current {
                    if ui
                        .add_enabled(
                            valid && edit.name.trim() != scene.name,
                            Button::new("Rename"),
                        )
                        .clicked()
                    {
                        action = Some(Action::Rename);
                    }
                    if ui.button("Clear…").clicked() {
                        edit.clearing = true;
                    }
                }
                if ui.button("Cancel").clicked() {
                    action = Some(Action::Close);
                }
            });
        });
        let Some(action) = action else { return };
        let edit = self.performance.editor.take().unwrap();
        if matches!(action, Action::Close) {
            return;
        }
        if self.performance.pending.is_some_and(|(i, _)| i == slot) {
            self.settle_scene(true);
        }
        let name = edit.name.trim().to_owned();
        let target = &mut self.doc.scenes.slots[slot];
        match action {
            Action::Capture => {
                *target = Some(Scene::capture(name, &self.score.tracks, &self.doc.mix));
                self.performance.active = Some(slot);
            }
            Action::Rename => target.as_mut().unwrap().name = name,
            Action::Clear => {
                *target = None;
                if self.performance.active == Some(slot) {
                    self.performance.active = None;
                }
            }
            Action::Close => unreachable!(),
        }
        self.project_changed();
    }
}

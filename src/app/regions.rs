use super::*;
use tidebox::project::Region;

#[derive(Default)]
pub(super) struct Editor {
    editing: Option<usize>,
    name: String,
    use_selection: bool,
    focused: bool,
}

pub(super) fn cycle_label(range: &Range<usize>) -> String {
    if range.len() == 1 {
        format!("Cycle {:02}", range.end)
    } else {
        format!("Cycles {:02}–{:02}", range.start + 1, range.end)
    }
}

impl Studio {
    fn region_available(&self, region: &Region) -> bool {
        !self.score.tracks.is_empty() && region.cycles.end <= self.score.cycles as usize
    }

    // Pack by start time so nested regions remain clickable. Keep project order
    // (and thus marker colors) independent of the current arrangement length.
    pub(super) fn layout_regions(&mut self) {
        self.reveal_region = None;
        self.region_lanes.clear();
        let regions = &self.doc.regions;
        let mut order: Vec<_> = (0..regions.len())
            .filter(|&i| self.region_available(&regions[i]))
            .collect();
        order.sort_unstable_by_key(|&i| (regions[i].cycles.start, i));
        for i in order {
            let start = regions[i].cycles.start;
            if let Some(lane) = self
                .region_lanes
                .iter_mut()
                .find(|lane| regions[*lane.last().unwrap()].cycles.end <= start)
            {
                lane.push(i);
            } else {
                self.region_lanes.push(vec![i]);
            }
        }
    }

    pub(super) fn recall_region(&mut self, i: usize) {
        self.selection = Some(self.doc.regions[i].cycles.clone());
        self.drag_origin = None;
        self.publish_loop();
    }

    pub(super) fn show_regions(&mut self, ctx: &egui::Context) {
        let mut editor = self.region_dialog.take().unwrap();
        let mut recall = None;
        let mut save = false;
        let mut remove = false;
        let mut cancel = false;
        let regions = &self.doc.regions;
        let editing = editor.editing;
        let original = editing.map(|i| &regions[i]);
        modal(ctx, "regions", |ui| {
            let p = palette(ui.visuals().dark_mode);
            ui.set_width(480.);
            ui.heading(if original.is_some() {
                "Edit region"
            } else {
                "Arrangement regions"
            });
            if let Some(region) = original {
                ui.label(cycle_label(&region.cycles));
                if let Some(range) = self.selection.as_ref().filter(|r| **r != region.cycles) {
                    ui.checkbox(
                        &mut editor.use_selection,
                        format!("Use selection · {}", cycle_label(range)),
                    );
                }
            } else if let Some(range) = &self.selection {
                ui.colored_label(p.accent, format!("Selection · {}", cycle_label(range)));
            } else {
                ui.weak("Drag the arrangement ruler to select cycles for a new region.");
            }
            if original.is_some() || self.selection.is_some() {
                let field = ui.add(
                    egui::TextEdit::singleline(&mut editor.name)
                        .id_salt(("region-name", editing))
                        .hint_text("Region name")
                        .desired_width(f32::INFINITY),
                );
                if !editor.focused {
                    // Let the opening click and the modal's sizing pass finish first.
                    if ui.is_sizing_pass() || ui.input(|i| i.pointer.any_click()) {
                        ctx.request_repaint();
                    } else {
                        field.request_focus();
                        editor.focused = true;
                    }
                }
                let name = editor.name.trim();
                let duplicate = regions
                    .iter()
                    .enumerate()
                    .any(|(i, r)| Some(i) != editing && r.name == name);
                let valid = Region::valid_name(name) && !duplicate;
                ui.horizontal(|ui| {
                    let label = if original.is_some() {
                        "Save changes"
                    } else {
                        "Add region"
                    };
                    let submit = ui.add_enabled(valid, primary(p, label));
                    save = submit.clicked()
                        || valid && field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
                    if duplicate {
                        ui.colored_label(p.danger, "That name is already in use.");
                    } else if !name.is_empty() && !valid {
                        ui.colored_label(p.danger, "Use a single line of text.");
                    }
                });
            }
            if editing.is_none() && !regions.is_empty() {
                ui.separator();
                ui.weak("Select a region to recall its cycles for Loop or Export.");
                egui::ScrollArea::vertical()
                    .max_height(224.)
                    .show(ui, |ui| {
                        for (i, region) in regions.iter().enumerate() {
                            let available = self.region_available(region);
                            ui.horizontal(|ui| {
                                let name = egui::RichText::new(&region.name).color(p.track(i));
                                let response = ui
                                    .add_enabled_ui(available, |ui| {
                                        ui.add_sized(
                                            [238., 28.],
                                            egui::Button::new(name).truncate(),
                                        )
                                    })
                                    .inner
                                    .on_hover_text(&region.name);
                                if response.clicked() {
                                    recall = Some(i);
                                }
                                ui.label(cycle_label(&region.cycles));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.button("Edit…").clicked() {
                                            editor = Editor {
                                                editing: Some(i),
                                                name: region.name.clone(),
                                                ..Default::default()
                                            };
                                        }
                                    },
                                );
                            });
                            if !available {
                                ui.colored_label(
                                    p.warning,
                                    "Outside this arrangement · Edit to use a new selection.",
                                );
                            }
                        }
                    });
            }
            footer(ui, |ui| {
                cancel = ui
                    .button(if editing.is_some() { "Cancel" } else { "Close" })
                    .clicked();
                if editing.is_some() {
                    remove = ui
                        .button(egui::RichText::new("Remove region").color(p.danger))
                        .clicked();
                }
            });
        });
        if let Some(i) = recall {
            self.recall_region(i);
            self.reveal_region = Some(i);
        } else if remove {
            self.doc.regions.remove(editing.unwrap());
            self.layout_regions();
            self.project_changed();
        } else if save {
            let cycles = match original {
                Some(region) if !editor.use_selection || self.selection.is_none() => {
                    region.cycles.clone()
                }
                _ => self.selection.clone().unwrap(),
            };
            let region = Region {
                name: editor.name.trim().to_owned(),
                cycles,
            };
            if original == Some(&region) {
                return;
            }
            let i = editing.unwrap_or(regions.len());
            if editing.is_some() {
                self.doc.regions[i] = region;
            } else {
                self.doc.regions.push(region);
            }
            self.layout_regions();
            self.reveal_region = Some(i);
            self.project_changed();
        } else if !cancel {
            self.region_dialog = Some(editor);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{
        Harness,
        kittest::{NodeT, Queryable},
    };

    #[test]
    fn named_selection_survives_reopen_and_marker_recall_preserves_loop() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("regions.tide");
        let mut app = Studio::new(&egui::Context::default());
        app.selection = Some(2..6);
        let rev = app.draft;
        let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        h.get_by_label("Regions").click();
        h.run();
        h.event(egui::Event::Text("  Verse  ".into()));
        h.run();
        h.get_by_label("Add region").click();
        h.run();
        assert!(h.state().dirty);
        assert_eq!(h.state().draft, rev);
        h.state().doc.save(&file).unwrap();
        h.state_mut()
            .load_document(Project::open(&file).unwrap(), Some(file));
        h.run();
        assert!(h.state().selection.is_none());
        h.get_by_label("Verse").click();
        h.run();
        assert_eq!(h.state().selection, Some(2..6));
        assert!(!h.state().loop_enabled && !h.state().running);
        h.get_by_label("Loop").click();
        h.run();
        h.state_mut().selection = Some(0..1);
        h.get_by_label("Verse").click();
        h.run();
        assert!(h.state().loop_enabled);
        assert_eq!(h.state().selection, Some(2..6));
        assert!(!h.state().dirty && h.state().audio.is_none());
        h.get_by_label("Regions").click();
        h.run();
        h.event(egui::Event::Text("Verse".into()));
        h.run();
        h.get_by_label("That name is already in use.");
        assert!(h.get_by_label("Add region").accesskit_node().is_disabled());
        h.key_press(Key::Escape);
        h.run();
        h.get_by_label("Clear").click();
        h.run();
        assert!(h.state().selection.is_none());
        h.get_by_label("Verse");
    }

    #[test]
    fn overlapping_markers_are_independently_selectable() {
        let mut app = Studio::new(&egui::Context::default());
        for (name, cycles) in [("Hook", 2..4), ("Verse", 0..6), ("Tag", 6..8)] {
            app.doc.regions.push(Region {
                name: name.into(),
                cycles,
            });
        }
        app.layout_regions();
        let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        for (name, cycles) in [("Hook", 2..4), ("Verse", 0..6), ("Tag", 6..8)] {
            h.get_by_label(name).click();
            h.run();
            assert_eq!(h.state().selection, Some(cycles));
        }
        assert!(!h.state().dirty);
    }

    #[test]
    fn shortened_arrangement_preserves_unavailable_region_for_repair() {
        let mut app = Studio::new(&egui::Context::default());
        let mut doc = Project::new(r#"length(4);track("Lead",note("c4"));"#);
        doc.regions.push(Region {
            name: "Outro".into(),
            cycles: 3..8,
        });
        app.load_document(doc, None);
        app.selection = Some(2..4);
        let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        h.get_by_label("Regions").click();
        h.run();
        assert!(h.get_by_label("Outro").accesskit_node().is_disabled());
        h.get_by_label("Edit…").click();
        h.run();
        h.get_by_label("Use selection · Cycles 03–04").click();
        h.run();
        h.get_by_label("Save changes").click();
        h.run();
        assert_eq!(h.state().doc.regions[0].cycles, 2..4);
        assert!(h.state().dirty);
        h.get_by_label("Outro");
        h.get_by_label("Regions").click();
        h.run();
        h.get_by_label("Edit…").click();
        h.run();
        h.get_by_label("Remove region").click();
        h.run();
        assert!(h.state().doc.regions.is_empty());
        assert_eq!(h.state().selection, Some(2..4));
    }
}

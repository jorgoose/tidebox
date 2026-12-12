mod commands;
mod search;
use super::*;
use commands::Command;
use egui::{
    Event,
    text::{CCursor, CCursorRange},
    text_edit::TextEditState,
};
use std::ops::Range;

pub(super) fn draft_id() -> egui::Id {
    egui::Id::unique("draft")
}
fn byte(s: &str, index: usize) -> usize {
    s.char_indices().nth(index).map_or(s.len(), |(i, _)| i)
}
fn cursor(a: usize, b: usize) -> CCursorRange {
    CCursorRange::two(CCursor::new(a), CCursor::new(b))
}

pub(super) struct CachedLayout {
    pub(super) galley: Arc<egui::Galley>,
    pub(super) font: egui::FontId,
    pub(super) scale: f32,
    pub(super) style: Arc<egui::Style>,
}

pub(super) struct EditorState {
    pub(super) last: Option<CCursorRange>,
    pub(super) reveal: bool,
    pub(super) focus: bool,
    pub(super) reset: bool,
    pub(super) font: f32,
    pub(super) line_starts: Vec<usize>,
    pub(super) layout: Option<CachedLayout>,
    search: Option<search::Search>,
}
impl Default for EditorState {
    fn default() -> Self {
        Self {
            last: None,
            reveal: false,
            focus: false,
            reset: true,
            font: 15.,
            line_starts: Vec::new(),
            layout: None,
            search: None,
        }
    }
}
impl EditorState {
    pub(super) fn index(&mut self, source: &str) {
        self.line_starts.clear();
        self.line_starts.push(0);
        self.line_starts.extend(
            source
                .chars()
                .enumerate()
                .filter_map(|(i, c)| (c == '\n').then_some(i + 1)),
        );
        if self
            .layout
            .as_ref()
            .is_some_and(|l| l.galley.text() != source)
        {
            self.layout = None;
        }
    }
    pub(super) fn position(&self) -> (usize, usize) {
        let pos = self.last.map_or(0, |r| usize::from(r.primary.index));
        let row = self.line_starts.partition_point(|&i| i <= pos);
        (row, pos - self.line_starts[row - 1] + 1)
    }
}
impl Studio {
    fn selection(&self) -> CCursorRange {
        let n = self.doc.source.chars().count();
        let mut range = self.editor_state.last.unwrap_or_else(|| cursor(n, n));
        range.primary.index = range.primary.index.min(n.into());
        range.secondary.index = range.secondary.index.min(n.into());
        range
    }
    pub(super) fn select(&mut self, ctx: &egui::Context, range: CCursorRange, focus: bool) {
        if focus && !self.workspace.editor() {
            self.workspace = Workspace::Split;
        }
        let id = draft_id();
        let mut state = TextEditState::load(ctx, id).unwrap_or_default();
        state.cursor.set_char_range(Some(range));
        state.store(ctx, id);
        self.editor_state.last = Some(range);
        self.editor_state.reveal = true;
        self.editor_state.focus = focus;
        ctx.request_repaint();
    }
    fn edit_range(
        &mut self,
        ctx: &egui::Context,
        range: Range<usize>,
        text: &str,
        after: CCursorRange,
    ) {
        let id = draft_id();
        let s = &self.doc.source;
        let bytes = byte(s, range.start)..byte(s, range.end);
        if &s[bytes.clone()] != text {
            let mut state = TextEditState::load(ctx, id).unwrap_or_default();
            let mut undo = state.undoer();
            undo.add_undo(&(self.selection(), s.clone()));
            self.doc.source.replace_range(bytes, text);
            let next = (after, self.doc.source.clone());
            undo.feed_state(ctx.input(|i| i.time), &next);
            undo.add_undo(&next);
            state.set_undoer(undo);
            state.store(ctx, id);
            self.source_changed();
        }
        self.select(ctx, after, !self.search_focused(ctx));
    }
    pub(super) fn replace_selection(&mut self, ctx: &egui::Context, text: &str) {
        let r = self.selection().as_sorted_char_range();
        let range = usize::from(r.start)..usize::from(r.end);
        let end = range.start + text.chars().count();
        self.edit_range(ctx, range, text, cursor(end, end));
    }
    pub(super) fn restore_played(&mut self, ctx: &egui::Context) {
        if let Some(source) = self.last_played.take() {
            self.edit_range(
                ctx,
                0..self.doc.source.chars().count(),
                &source,
                cursor(0, 0),
            );
            self.last_played = Some(source);
        }
    }
    fn zoom_text(&mut self, delta: i8) {
        self.editor_state.font = if delta == 0 {
            15.
        } else {
            (self.editor_state.font + delta as f32).clamp(10., 28.)
        };
    }
    pub(super) fn edit_menu(&mut self, ui: &mut Ui) {
        ui.menu_button("Edit", |ui| {
            for (label, shortcut, cmd) in [
                ("Toggle comment", "Ctrl+/", Command::Comment),
                ("Duplicate", "Ctrl+D", Command::Duplicate),
                ("Move up", "Alt+Up", Command::Up),
                ("Move down", "Alt+Down", Command::Down),
            ] {
                if ui
                    .add(egui::Button::new(label).shortcut_text(shortcut))
                    .clicked()
                {
                    self.command(ui.ctx(), cmd);
                    ui.close();
                }
            }
            ui.separator();
            for (label, shortcut, replace) in
                [("Find", "Ctrl+F", false), ("Replace", "Ctrl+H", true)]
            {
                if ui
                    .add(egui::Button::new(label).shortcut_text(shortcut))
                    .clicked()
                {
                    self.open_search(ui.ctx(), replace);
                    ui.close();
                }
            }
            ui.separator();
            for (label, shortcut, delta) in [
                ("Larger", "Ctrl++", 1),
                ("Smaller", "Ctrl+-", -1),
                ("Reset size", "Ctrl+0", 0),
            ] {
                if ui
                    .add(egui::Button::new(label).shortcut_text(shortcut))
                    .clicked()
                {
                    self.zoom_text(delta);
                    ui.close();
                }
            }
            ui.weak("Track: Alt+M mute · Alt+S solo");
        });
    }
    pub(super) fn edit_keys(&mut self, ctx: &egui::Context) {
        let focused = ctx.memory(|m| m.has_focus(draft_id()));
        if self.workspace.editor() && self.editor_state.search.is_some() {
            self.search_keys(ctx);
        }
        if self.search_focused(ctx) {
            return;
        }
        for (key, solo) in [(Key::M, false), (Key::S, true)] {
            if take_key(ctx, Modifiers::ALT, key)
                && let Some(name) = &self.selected_track
                && let Some(f) = self.doc.mix.get_mut(name)
            {
                let value = if solo { &mut f.solo } else { &mut f.mute };
                *value = !*value;
                self.mix_changed();
            }
        }
        if !focused {
            return;
        }
        for (key, replace) in [(Key::F, false), (Key::H, true)] {
            if take_key(ctx, Modifiers::CTRL, key) {
                self.open_search(ctx, replace);
                return;
            }
        }
        for (key, delta) in [
            (Key::Plus, 1),
            (Key::Equals, 1),
            (Key::Minus, -1),
            (Key::Num0, 0),
        ] {
            if take_key(ctx, Modifiers::CTRL, key)
                || (delta == 1 && take_key(ctx, Modifiers::CTRL | Modifiers::SHIFT, key))
            {
                self.zoom_text(delta);
            }
        }
        for (mods, key, cmd) in [
            (Modifiers::CTRL, Key::Slash, Command::Comment),
            (Modifiers::CTRL, Key::D, Command::Duplicate),
            (Modifiers::ALT, Key::ArrowUp, Command::Up),
            (Modifiers::ALT, Key::ArrowDown, Command::Down),
        ] {
            if take_key(ctx, mods, key) {
                self.command(ctx, cmd);
            }
        }
        // Preserve egui's event order. Never move a pair operation ahead of pending
        // clipboard, cursor, IME or normal text input in a batched native frame.
        loop {
            let next = ctx.input(|i| {
                for (index, event) in i.events.iter().enumerate() {
                    let cmd = match event {
                        Event::Key {
                            key: Key::Enter,
                            pressed: true,
                            modifiers,
                            ..
                        } if modifiers.is_none() => Command::Enter,
                        Event::Key {
                            key: Key::Backspace,
                            pressed: true,
                            modifiers,
                            ..
                        } if modifiers.is_none() => Command::Backspace,
                        Event::Text(text) if text.len() == 1 && "()[]{}\"".contains(text) => {
                            Command::Pair(text.chars().next().unwrap())
                        }
                        Event::Text(_) | Event::Paste(_) | Event::Ime(_) | Event::Cut => {
                            return None;
                        }
                        Event::Key {
                            pressed: true, key, ..
                        } if matches!(
                            key,
                            Key::ArrowLeft
                                | Key::ArrowRight
                                | Key::ArrowUp
                                | Key::ArrowDown
                                | Key::Home
                                | Key::End
                                | Key::Delete
                        ) =>
                        {
                            return None;
                        }
                        _ => continue,
                    };
                    return Some((index, cmd));
                }
                None
            });
            let Some((index, cmd)) = next else { break };
            if !self.command(ctx, cmd) {
                break;
            }
            ctx.input_mut(|i| {
                i.events.remove(index);
            });
        }
    }
}
pub(super) fn take_key(ctx: &egui::Context, mods: Modifiers, key: Key) -> bool {
    ctx.input_mut(|i| {
        let old=i.events.len();i.events.retain(|event|!matches!(event,Event::Key{key:k,pressed:true,modifiers,..} if *k==key && modifiers.matches_exact(mods)));
        old!=i.events.len()
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::Harness;
    #[test]
    fn focused_commands_and_restore() {
        let mut app = Studio::new(&egui::Context::default());
        app.load_document(Project::new("λ"), None);
        let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        let ctx = h.ctx.clone();
        h.state_mut().select(&ctx, cursor(0, 1), true);
        h.run();
        h.event(Event::Text("(".into()));
        h.run();
        assert_eq!(h.state().doc.source, "(λ)");
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(h.state().doc.source, "λ");
        h.key_press_modifiers(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z);
        h.run();
        assert_eq!(h.state().doc.source, "(λ)");
        h.state_mut().last_played = Some("setcpm(36);".into());
        h.state_mut().restore_played(&ctx);
        h.run();
        assert_eq!(h.state().doc.source, "setcpm(36);");
        h.key_press_modifiers(Modifiers::COMMAND, Key::Z);
        h.run();
        assert_eq!(h.state().doc.source, "(λ)");
        h.event(Event::Paste("{\"a\"}".into()));
        h.run();
        assert_eq!(h.state().doc.source, "({\"a\"})");
        for (d, want) in [(-1, 10.), (1, 28.), (0, 15.)] {
            for _ in 0..20 {
                h.state_mut().zoom_text(d);
            }
            assert_eq!(h.state().editor_state.font, want);
        }
    }
    #[test]
    fn track_keys_respect_modal() {
        let app = Studio::new(&egui::Context::default());
        let mut h = Harness::new_ui_state(|ui, app: &mut Studio| app.draw(ui), app);
        h.run();
        for key in [Key::M, Key::S] {
            h.key_press_modifiers(Modifiers::ALT, key);
            h.run();
        }
        let f = &h.state().doc.mix["Glass"];
        assert!(f.mute && f.solo);
        h.state_mut().confirm = Some(Replace::New);
        h.run();
        h.key_press_modifiers(Modifiers::ALT, Key::M);
        h.run();
        assert!(h.state().doc.mix["Glass"].mute);
    }
}

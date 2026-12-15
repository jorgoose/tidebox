//! Find and replace for the score editor.
//!
//! Search works on character indices, so every range handled here can be
//! converted to a byte range only at the moment it is applied to the text.

use super::*;

#[derive(Debug, Default)]
pub(super) struct Search {
    query: String,
    replacement: String,
    replace: bool,
    /// Ask the strip to give the query field keyboard focus on the next draw.
    focus: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    None,
    Jump(bool),
    Replace,
    ReplaceAll,
    Close,
}

impl Studio {
    pub(in crate::app) fn search_strip(&mut self, ui: &mut Ui) {
        let p = palette(ui.visuals().dark_mode);
        let Some(mut search) = self.editor_state.search.take() else {
            return;
        };
        let ctx = ui.ctx().clone();
        let mut focus_query = false;
        if search.focus {
            ctx.memory_mut(|m| m.request_focus(query_id()));
            search.focus = false;
        }
        let selection = char_range(self.selection());
        let mut action = Action::None;
        let narrow = ui.available_width() < 740.;
        let mut has_matches = false;
        let replace_row =
            |ui: &mut Ui, search: &mut Search, has_matches: bool, action: &mut Action| {
                ui.add(
                    egui::TextEdit::singleline(&mut search.replacement)
                        .id(replace_id())
                        .hint_text("Replace with")
                        .desired_width(108.),
                );
                let selected =
                    selection_matches(&self.doc.source, selection.clone(), &search.query);
                if ui
                    .add_enabled(selected, egui::Button::new("Replace"))
                    .clicked()
                {
                    *action = Action::Replace;
                }
                if ui
                    .add_enabled(has_matches, egui::Button::new("Replace all"))
                    .clicked()
                {
                    *action = Action::ReplaceAll;
                }
            };
        let strip = egui::Frame::NONE
            .fill(p.surface)
            .inner_margin(egui::Margin::symmetric(8, 3))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.visuals_mut().widgets.inactive.bg_stroke = egui::Stroke::new(1., p.line);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 4.;
                    ui.add(
                        egui::TextEdit::singleline(&mut search.query)
                            .id(query_id())
                            .hint_text("Find")
                            .desired_width(if narrow { 150. } else { 108. }),
                    );
                    let count = if search.query.is_empty() {
                        0
                    } else {
                        self.doc.source.matches(&search.query).count()
                    };
                    has_matches = count != 0;
                    let total = match count {
                        0 if search.query.is_empty() => String::new(),
                        0 => "No matches".into(),
                        1 => "1 match".into(),
                        n => format!("{n} matches"),
                    };
                    ui.add_sized(
                        [96., 28.],
                        egui::Label::new(egui::RichText::new(total).color(p.muted)).truncate(),
                    );
                    if ui
                        .add_enabled(has_matches, egui::Button::new("Prev"))
                        .on_hover_text("Previous match (Shift+F3 / Shift+Enter)")
                        .clicked()
                    {
                        action = Action::Jump(false);
                    }
                    if ui
                        .add_enabled(has_matches, egui::Button::new("Next"))
                        .on_hover_text("Next match (F3 / Enter)")
                        .clicked()
                    {
                        action = Action::Jump(true);
                    }
                    if search.replace && !narrow {
                        replace_row(ui, &mut search, has_matches, &mut action);
                    }
                    if ui
                        .button("Close")
                        .on_hover_text("Close find (Esc)")
                        .clicked()
                    {
                        action = Action::Close;
                    }
                });
                if narrow && search.replace {
                    ui.horizontal(|ui| replace_row(ui, &mut search, has_matches, &mut action));
                }
            })
            .response
            .rect;
        ui.painter().hline(
            strip.x_range(),
            strip.bottom() - 0.5,
            egui::Stroke::new(1., p.line),
        );
        match action {
            Action::None => {}
            Action::Close => {
                self.close_search(&ctx);
                return;
            }
            Action::Jump(forward) => {
                self.jump_to(&ctx, &search.query, forward);
                focus_query = true;
            }
            Action::Replace => {
                self.replace_current(&ctx, &search.query, &search.replacement);
                focus_query = true;
            }
            Action::ReplaceAll => {
                self.replace_all_current(&ctx, &search.query, &search.replacement);
                focus_query = true;
            }
        }
        self.editor_state.search = Some(search);
        if focus_query {
            self.request_query_focus(&ctx);
        }
    }

    pub(in crate::app) fn open_search(&mut self, ctx: &egui::Context, replace: bool) {
        let selected = self.single_line_selection();
        let search = self.editor_state.search.get_or_insert_default();
        if let Some(query) = selected {
            search.query = query;
        }
        search.replace = replace;
        search.focus = true;
        ctx.memory_mut(|m| m.request_focus(query_id()));
    }

    pub(super) fn search_keys(&mut self, ctx: &egui::Context) {
        if self.editor_state.search.is_none() {
            return;
        }
        if take_key(ctx, Modifiers::NONE, Key::Escape) {
            self.close_search(ctx);
            return;
        }
        if take_key(ctx, Modifiers::SHIFT, Key::F3) {
            self.jump_search(ctx, false);
        } else if take_key(ctx, Modifiers::NONE, Key::F3) {
            self.jump_search(ctx, true);
        } else if self.search_focused(ctx) {
            if take_key(ctx, Modifiers::SHIFT, Key::Enter) {
                self.jump_search(ctx, false);
            } else if take_key(ctx, Modifiers::NONE, Key::Enter) {
                self.jump_search(ctx, true);
            }
        }
    }

    pub(in crate::app) fn search_focused(&self, ctx: &egui::Context) -> bool {
        let Some(search) = &self.editor_state.search else {
            return false;
        };
        ctx.memory(|m| m.has_focus(query_id()) || (search.replace && m.has_focus(replace_id())))
    }

    fn close_search(&mut self, ctx: &egui::Context) {
        self.editor_state.search = None;
        self.editor_state.focus = true;
        ctx.request_repaint();
    }

    fn request_query_focus(&mut self, ctx: &egui::Context) {
        self.editor_state.focus = false;
        if let Some(search) = &mut self.editor_state.search {
            search.focus = true;
        }
        ctx.memory_mut(|m| m.request_focus(query_id()));
    }

    fn single_line_selection(&self) -> Option<String> {
        let range = char_range(self.selection());
        if range.start >= range.end {
            return None;
        }
        let text = &self.doc.source;
        let selected = &text[byte(text, range.start)..byte(text, range.end)];
        (!selected.contains('\n') && !selected.contains('\r')).then(|| selected.to_string())
    }

    fn jump_search(&mut self, ctx: &egui::Context, forward: bool) -> bool {
        let Some(query) = self
            .editor_state
            .search
            .as_ref()
            .map(|search| search.query.clone())
        else {
            return false;
        };
        self.jump_to(ctx, &query, forward);
        self.request_query_focus(ctx);
        true
    }

    fn jump_to(&mut self, ctx: &egui::Context, query: &str, forward: bool) -> bool {
        let matches = find_matches(&self.doc.source, query);
        let selection = char_range(self.selection());
        let Some(index) = jump(&matches, selection, forward) else {
            return false;
        };
        let target = matches[index].clone();
        self.select(ctx, cursor(target.start, target.end), false);
        true
    }

    fn replace_current(&mut self, ctx: &egui::Context, query: &str, replacement: &str) -> bool {
        let selection = char_range(self.selection());
        if !selection_matches(&self.doc.source, selection.clone(), query) {
            return false;
        }
        let matches = find_matches(&self.doc.source, query);
        let caret = selection.start + replacement.chars().count();
        let after = matches
            .iter()
            .find(|m| m.start >= selection.end)
            .map(|m| {
                cursor(
                    caret + (m.start - selection.end),
                    caret + (m.end - selection.end),
                )
            })
            .or_else(|| {
                matches
                    .first()
                    .filter(|m| m.end <= selection.start)
                    .map(|m| cursor(m.start, m.end))
            })
            .unwrap_or_else(|| cursor(caret, caret));
        self.edit_range(ctx, selection, replacement, after);
        true
    }

    fn replace_all_current(&mut self, ctx: &egui::Context, query: &str, replacement: &str) -> bool {
        if query.is_empty() {
            return false;
        }
        let matches = find_matches(&self.doc.source, query);
        let Some((new_text, caret)) = replace_matches(&self.doc.source, &matches, replacement)
        else {
            return false;
        };
        let end = self.doc.source.chars().count();
        self.edit_range(ctx, 0..end, &new_text, cursor(caret, caret));
        true
    }
}

fn query_id() -> egui::Id {
    draft_id().with("search-query")
}

fn replace_id() -> egui::Id {
    draft_id().with("search-replace")
}

/// Character range of a selection, normalised to ascending order.
fn char_range(range: CCursorRange) -> Range<usize> {
    let range = range.as_sorted_char_range();
    usize::from(range.start)..usize::from(range.end)
}

/// Literal, case-sensitive, non-overlapping matches as character ranges.
fn find_matches(text: &str, query: &str) -> Vec<Range<usize>> {
    let mut matches = Vec::new();
    if query.is_empty() {
        return matches;
    }
    let width = query.chars().count();
    let mut from = 0;
    let mut chars = 0;
    while let Some(offset) = text[from..].find(query) {
        let start = from + offset;
        chars += text[from..start].chars().count();
        matches.push(chars..chars + width);
        from = start + query.len();
        chars += width;
    }
    matches
}

/// Whether `selection` contains exactly `query`.
fn selection_matches(text: &str, selection: Range<usize>, query: &str) -> bool {
    if query.is_empty() || selection.start >= selection.end {
        return false;
    }
    let start = byte(text, selection.start);
    let end = byte(text, selection.end);
    text.get(start..end) == Some(query)
}

/// Pick the next match in `matches`.
///
/// An exact selection steps from its match (wrapping at either end); any other
/// selection starts at its trailing edge when moving forward and at its leading
/// edge when moving backward. Character ranges with no match wrap around.
fn jump(matches: &[Range<usize>], selection: Range<usize>, forward: bool) -> Option<usize> {
    if matches.is_empty() {
        return None;
    }
    if selection.start < selection.end
        && let Some(index) = matches
            .iter()
            .position(|m| m.start == selection.start && m.end == selection.end)
    {
        return Some(if forward {
            (index + 1) % matches.len()
        } else {
            (index + matches.len() - 1) % matches.len()
        });
    }
    if forward {
        matches
            .iter()
            .position(|m| m.start >= selection.end)
            .or(Some(0))
    } else {
        matches
            .iter()
            .rposition(|m| m.end <= selection.start)
            .or(Some(matches.len() - 1))
    }
}

/// Replace the given character ranges with `replacement` in one pass.
///
/// Returns the new text and the character offset just past the last inserted
/// replacement, or `None` when there is nothing to replace.
fn replace_matches(
    text: &str,
    matches: &[Range<usize>],
    replacement: &str,
) -> Option<(String, usize)> {
    if matches.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(text.len());
    let mut from = 0;
    let mut caret = 0;
    let mut consumed = 0;
    for range in matches {
        let start = from + byte(&text[from..], range.start - consumed);
        let end = start + byte(&text[start..], range.len());
        consumed = range.end;
        let before = &text[from..start];
        out.push_str(before);
        caret += before.chars().count();
        out.push_str(replacement);
        caret += replacement.chars().count();
        from = end;
    }
    out.push_str(&text[from..]);
    Some((out, caret))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unicode_matches_are_character_ranges() {
        assert_eq!(find_matches("héllo 世界 héllo", "héllo"), vec![0..5, 9..14]);
        assert_eq!(find_matches("héllo 世界 héllo", "世界"), vec![6..8]);
        assert!(find_matches("héllo", "HÉLLO").is_empty());
        // Matches never overlap each other.
        assert_eq!(find_matches("aaaa", "aa"), vec![0..2, 2..4]);
        assert!(find_matches("anything", "").is_empty());
        assert!(find_matches("anything", "missing").is_empty());
    }

    #[test]
    fn jump_wraps_in_both_directions() {
        let matches = vec![0..2, 5..7, 10..12];
        assert_eq!(jump(&matches, 11..11, true), Some(0));
        assert_eq!(jump(&matches, 11..11, false), Some(1));
        assert_eq!(jump(&matches, 0..0, true), Some(0));
        assert_eq!(jump(&matches, 0..0, false), Some(2));
        assert_eq!(jump(&matches, 7..7, true), Some(2));
        assert_eq!(jump(&matches, 7..7, false), Some(1));
        assert_eq!(jump(&matches, 3..4, true), Some(1));
        assert_eq!(jump(&matches, 3..4, false), Some(0));
        // An exact selection steps to the neighbouring match.
        assert_eq!(jump(&matches, 5..7, true), Some(2));
        assert_eq!(jump(&matches, 5..7, false), Some(0));
        assert_eq!(jump(&[], 0..0, true), None);
    }

    #[test]
    fn selection_must_equal_the_query() {
        assert!(selection_matches("héllo world", 0..5, "héllo"));
        assert!(!selection_matches("héllo world", 0..4, "héllo"));
        assert!(!selection_matches("héllo world", 2..2, ""));
        // A selection is valid even when it is not part of the non-overlapping
        // match list (for example the last two characters of "aaa").
        assert!(selection_matches("aaa", 1..3, "aa"));
    }

    #[test]
    fn replacement_is_literal_and_does_not_rescan_insertions() {
        let text = "a a";
        let matches = find_matches(text, "a");
        let (out, caret) = replace_matches(text, &matches, "aa").unwrap();
        assert_eq!(out, "aa aa");
        assert_eq!(caret, 5);
        assert!(replace_matches(text, &[], "x").is_none());
        assert!(replace_matches("", &find_matches("", ""), "x").is_none());
    }

    #[test]
    fn replace_one_advances_and_replace_all_replaces_everywhere() {
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        app.doc.source = "猫 x 猫 x 猫".into();
        app.select(&ctx, cursor(0, 1), true);
        assert!(app.replace_current(&ctx, "猫", "犬"));
        assert_eq!(app.doc.source, "犬 x 猫 x 猫");
        assert_eq!(char_range(app.selection()), 4..5);

        app.doc.source = "猫 x 猫 x 猫".into();
        assert!(!app.replace_current(&ctx, "", "犬"));
        assert!(!app.replace_current(&ctx, "zz", "犬"));
        assert!(!app.replace_all_current(&ctx, "", "犬"));
        assert!(!app.replace_all_current(&ctx, "zz", "犬"));
        assert_eq!(app.doc.source, "猫 x 猫 x 猫");

        assert!(app.replace_all_current(&ctx, "猫", "犬"));
        assert_eq!(app.doc.source, "犬 x 犬 x 犬");
    }
}

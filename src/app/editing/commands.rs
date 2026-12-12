use super::*;

#[derive(Copy, Clone)]
pub(super) enum Command {
    Comment,
    Duplicate,
    Up,
    Down,
    Enter,
    Backspace,
    Pair(char),
}

fn chars(s: &str) -> usize {
    s.chars().count()
}

fn newline(s: &str) -> &'static str {
    if s.contains("\r\n") { "\r\n" } else { "\n" }
}

fn close_of(open: char) -> Option<char> {
    Some(match open {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        _ => return None,
    })
}

#[derive(Clone, Copy, Default)]
struct Scan {
    in_string: bool,
    in_comment: bool,
    escaped: bool,
    slash: bool,
}

/// Lexical state immediately before `pos`, on the current line. Pairing is
/// suppressed inside strings/comments and after an escaping backslash.
fn scan_at(s: &str, pos: usize) -> Scan {
    let mut state = Scan::default();
    let mut index = 0;
    for ch in s.chars() {
        if index >= pos {
            break;
        }
        index += 1;
        if ch == '\n' {
            state = Scan::default();
            continue;
        }
        if state.in_comment {
            continue;
        }
        if state.in_string {
            state.slash = false;
            if state.escaped {
                state.escaped = false;
            } else if ch == '\\' {
                state.escaped = true;
            } else if ch == '"' {
                state.in_string = false;
            }
            continue;
        }
        if state.slash {
            state.slash = false;
            if ch == '/' {
                state.in_comment = true;
                continue;
            }
        }
        if state.escaped {
            state.escaped = false;
        } else if ch == '\\' {
            state.escaped = true;
        } else if ch == '/' {
            state.slash = true;
        } else if ch == '"' {
            state.in_string = true;
        }
    }
    state
}

fn split_end(line: &str) -> (&str, &str) {
    let body = line
        .strip_suffix("\r\n")
        .or_else(|| line.strip_suffix('\n'))
        .unwrap_or(line);
    (body, &line[body.len()..])
}

impl Studio {
    pub(super) fn command(&mut self, ctx: &egui::Context, cmd: Command) -> bool {
        let sel = self.selection();
        let a = usize::from(sel.secondary.index);
        let b = usize::from(sel.primary.index);
        let (lo, hi) = (a.min(b), a.max(b));
        let s = &self.doc.source;
        let (start, end) = (byte(s, lo), byte(s, hi));
        let before = &s[..start];
        let line = before.rsplit('\n').next().unwrap();
        let prev = before.chars().next_back();
        let next = s[end..].chars().next();
        match cmd {
            Command::Enter => {
                let indent = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
                let nl = newline(s);
                let open = prev.and_then(close_of);
                let mut insert = format!("{nl}{indent}");
                if open.is_some() {
                    insert.push_str("    ");
                }
                let caret = lo + chars(&insert);
                if open.is_some() && open == next {
                    insert.push_str(nl);
                    insert.push_str(indent);
                }
                self.edit_range(ctx, lo..hi, &insert, cursor(caret, caret));
            }
            Command::Backspace => {
                if lo != hi
                    || prev.is_none()
                    || next.is_none()
                    || !(prev.and_then(close_of) == next || prev == Some('"') && next == prev)
                {
                    return false;
                }
                self.edit_range(ctx, lo - 1..lo + 1, "", cursor(lo - 1, lo - 1));
            }
            Command::Pair(ch) => {
                let state = scan_at(line, chars(line));
                if state.escaped || state.in_comment {
                    return false;
                }
                if lo == hi
                    && next == Some(ch)
                    && (ch == '"' || !state.in_string && ")]}".contains(ch))
                {
                    self.select(ctx, cursor(lo + 1, lo + 1), true);
                    return true;
                }
                if state.in_string {
                    return false;
                }
                let Some(close) = close_of(ch).or_else(|| (ch == '"').then_some('"')) else {
                    return false;
                };
                let text = format!("{ch}{}{close}", &s[start..end]);
                self.edit_range(ctx, lo..hi, &text, cursor(a + 1, b + 1));
            }
            _ => {
                let left = start - line.len();
                let right = if hi > lo && s[..end].ends_with('\n') {
                    end
                } else {
                    s[end..].find('\n').map_or(s.len(), |i| end + i + 1)
                };
                let block = &s[left..right];
                let first = lo - chars(line);
                let last = first + chars(block);
                let nl = newline(s);
                match cmd {
                    Command::Comment => {
                        if lo == hi && block.trim().is_empty() {
                            let caret = lo + 3;
                            self.edit_range(ctx, lo..lo, "// ", cursor(caret, caret));
                            return true;
                        }
                        let uncomment = block
                            .lines()
                            .filter(|l| !l.trim().is_empty())
                            .all(|l| l.trim_start().starts_with("//"));
                        let mut text = String::with_capacity(block.len());
                        let mut offset = first;
                        let mut mapped = [a, b];
                        for line in block.split_inclusive('\n') {
                            let rest = line.trim_start();
                            let indent = &line[..line.len() - rest.len()];
                            text.push_str(indent);
                            let at = offset + chars(indent);
                            if !rest.is_empty() {
                                let remove = if uncomment {
                                    if rest.starts_with("// ") { 3 } else { 2 }
                                } else {
                                    0
                                };
                                if !uncomment {
                                    text.push_str("// ");
                                }
                                text.push_str(&rest[remove..]);
                                for (p, m) in [a, b].into_iter().zip(&mut mapped) {
                                    if p > at {
                                        if uncomment {
                                            *m -= remove.min(p - at);
                                        } else {
                                            *m += 3;
                                        }
                                    }
                                }
                            }
                            offset += chars(line);
                        }
                        self.edit_range(ctx, first..last, &text, cursor(mapped[0], mapped[1]));
                    }
                    Command::Duplicate => {
                        let prefix = if block.ends_with('\n') { "" } else { nl };
                        let shift = last - first + chars(prefix);
                        self.edit_range(
                            ctx,
                            last..last,
                            &format!("{prefix}{block}"),
                            cursor(a + shift, b + shift),
                        );
                    }
                    Command::Up | Command::Down => {
                        let up = matches!(cmd, Command::Up);
                        if up && (left == 0 || block.is_empty()) || !up && right == s.len() {
                            return true;
                        }
                        let (one, two, range) = if up {
                            let prev = &s[..left - 1];
                            let i = prev.rfind('\n').map_or(0, |i| i + 1);
                            (&s[i..left], block, chars(&s[..i])..last)
                        } else {
                            let next = s[right..].split_inclusive('\n').next().unwrap();
                            (block, next, first..last + chars(next))
                        };
                        let (body1, sep) = split_end(one);
                        let (body2, suffix) = split_end(two);
                        let swapped = format!("{body2}{sep}{body1}{suffix}");
                        let new_start = if up {
                            range.start
                        } else {
                            first + chars(body2) + chars(sep)
                        };
                        let map = |p: usize| (new_start + (p - first)).min(range.end);
                        let after = cursor(map(a), map(b));
                        self.edit_range(ctx, range, &swapped, after);
                    }
                    _ => unreachable!(),
                }
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn studio(source: &str) -> (Studio, egui::Context) {
        let ctx = egui::Context::default();
        let mut app = Studio::new(&ctx);
        app.doc.source = source.into();
        (app, ctx)
    }

    fn at(app: &mut Studio, low: usize, high: usize) {
        app.editor_state.last = Some(cursor(low, high));
    }

    fn range(app: &Studio) -> (usize, usize) {
        let selection = app.selection();
        (
            selection.secondary.index.into(),
            selection.primary.index.into(),
        )
    }

    fn run(source: &str, low: usize, high: usize, command: Command) -> (Studio, egui::Context) {
        let (mut app, ctx) = studio(source);
        at(&mut app, low, high);
        let handled = app.command(&ctx, command);
        assert!(handled);
        (app, ctx)
    }

    #[test]
    fn comment_toggles_indented_unicode_and_skips_blanks() {
        let source = "  α\n\n  β\n";
        let (mut app, ctx) = run(source, 0, chars(source), Command::Comment);
        assert_eq!(app.doc.source, "  // α\n\n  // β\n");
        app.command(&ctx, Command::Comment);
        assert_eq!(app.doc.source, source);
        assert_eq!(range(&app), (0, chars(source)));

        let source = "a\r\n  // b\r\n";
        let (app, _) = run(source, 0, chars(source), Command::Comment);
        assert_eq!(app.doc.source, "// a\r\n  // // b\r\n");
        let (app, _) = run(&app.doc.source, 0, chars(&app.doc.source), Command::Comment);
        assert_eq!(app.doc.source, "a\r\n  // b\r\n");
    }

    #[test]
    fn comment_toggle_is_all_or_nothing() {
        let source = "a\n  // b\n";
        let (app, _) = run(source, 0, chars(source), Command::Comment);
        assert_eq!(app.doc.source, "// a\n  // // b\n");
    }

    #[test]
    fn comment_inserts_on_an_empty_current_line() {
        let (app, _) = run("", 0, 0, Command::Comment);
        assert_eq!(app.doc.source, "// ");
        assert_eq!(range(&app), (3, 3));
    }

    #[test]
    fn duplicate_line_and_block_place_selection_on_copy() {
        let (app, _) = run("a\nb", 0, 0, Command::Duplicate);
        assert_eq!(app.doc.source, "a\na\nb");
        assert_eq!(range(&app), (2, 2));

        let (app, _) = run("a\nb", 0, 2, Command::Duplicate);
        assert_eq!(app.doc.source, "a\na\nb");
        assert_eq!(range(&app), (2, 4));

        let (app, _) = run("α\nβ\nγ", 0, 2, Command::Duplicate);
        assert_eq!(app.doc.source, "α\nα\nβ\nγ");
        assert_eq!(range(&app), (2, 4));

        let (app, _) = run("a\r\nb", 0, 0, Command::Duplicate);
        assert_eq!(app.doc.source, "a\r\na\r\nb");
        assert_eq!(range(&app), (3, 3));

        let (app, _) = run("", 0, 0, Command::Duplicate);
        assert_eq!(app.doc.source, "\n");
        assert_eq!(range(&app), (1, 1));
    }

    #[test]
    fn duplicate_last_line_without_final_newline() {
        let (app, _) = run("a\nb", 3, 3, Command::Duplicate);
        assert_eq!(app.doc.source, "a\nb\nb");
        assert_eq!(range(&app), (5, 5));
    }

    #[test]
    fn move_block_swaps_with_one_neighbor() {
        let source = "  α\n  β\n  γ\n";
        let start = 4;
        let (app, _) = run(source, start + 1, start + 1, Command::Up);
        assert_eq!(app.doc.source, "  β\n  α\n  γ\n");
        assert_eq!(range(&app), (1, 1));

        let (app, _) = run("  α\n  β\n  γ\n", start + 1, start + 1, Command::Down);
        assert_eq!(app.doc.source, "  α\n  γ\n  β\n");
        assert_eq!(range(&app), (9, 9));
    }

    #[test]
    fn move_stops_at_first_and_last_line() {
        let source = "a\nb\n";
        let (app, _) = run(source, 0, 0, Command::Up);
        assert_eq!(app.doc.source, source);
        assert_eq!(range(&app), (0, 0));

        let (app, _) = run("a\nb\n", 2, 2, Command::Down);
        assert_eq!(app.doc.source, "a\nb\n");
    }

    #[test]
    fn move_preserves_crlf() {
        let (app, _) = run("a\r\nb\r\n", 0, 0, Command::Down);
        assert_eq!(app.doc.source, "b\r\na\r\n");
        assert_eq!(range(&app), (3, 3));
    }

    #[test]
    fn enter_splits_pair_and_indents() {
        let (app, _) = run("{}", 1, 1, Command::Enter);
        assert_eq!(app.doc.source, "{\n    \n}");
        assert_eq!(range(&app), (6, 6));

        let (app, _) = run("  {}", 3, 3, Command::Enter);
        assert_eq!(app.doc.source, "  {\n      \n  }");
        assert_eq!(range(&app), (10, 10));
    }

    #[test]
    fn enter_indents_after_opener_and_plain_lines() {
        let (app, _) = run("{", 1, 1, Command::Enter);
        assert_eq!(app.doc.source, "{\n    ");
        assert_eq!(range(&app), (6, 6));

        let (app, _) = run("  x", 3, 3, Command::Enter);
        assert_eq!(app.doc.source, "  x\n  ");
        assert_eq!(range(&app), (6, 6));
    }

    #[test]
    fn enter_uses_crlf_and_replaces_selection() {
        let (app, _) = run("  a\r\n  b", 3, 3, Command::Enter);
        assert_eq!(app.doc.source, "  a\r\n  \r\n  b");
        assert_eq!(range(&app), (7, 7));

        let (app, _) = run("ab", 0, 2, Command::Enter);
        assert_eq!(app.doc.source, "\n");
        assert_eq!(range(&app), (1, 1));
    }

    #[test]
    fn auto_pair_wraps_and_skips() {
        let (app, _) = run("λ", 0, 1, Command::Pair('('));
        assert_eq!(app.doc.source, "(λ)");
        assert_eq!(range(&app), (1, 2));

        let (mut app, ctx) = studio("()");
        at(&mut app, 1, 1);
        assert!(app.command(&ctx, Command::Pair(')')));
        assert_eq!(app.doc.source, "()");
        assert_eq!(range(&app), (2, 2));

        let (app, _) = run("ab", 0, 2, Command::Pair('"'));
        assert_eq!(app.doc.source, "\"ab\"");
        assert_eq!(range(&app), (1, 3));
    }

    #[test]
    fn auto_pair_suppresses_in_strings_comments_and_escapes() {
        let (mut app, ctx) = studio("\"a\"");
        at(&mut app, 1, 1);
        assert!(!app.command(&ctx, Command::Pair('(')));
        assert_eq!(app.doc.source, "\"a\"");

        let (mut app, ctx) = studio("// x");
        at(&mut app, 4, 4);
        assert!(!app.command(&ctx, Command::Pair('[')));
        assert_eq!(app.doc.source, "// x");

        let (mut app, ctx) = studio("\"a\\\"");
        at(&mut app, 3, 3);
        assert!(!app.command(&ctx, Command::Pair('{')));
        assert_eq!(app.doc.source, "\"a\\\"");
    }

    #[test]
    fn auto_pair_quotes() {
        let (app, _) = run("", 0, 0, Command::Pair('"'));
        assert_eq!(app.doc.source, "\"\"");
        assert_eq!(range(&app), (1, 1));

        let (mut app, ctx) = studio("\"\"");
        at(&mut app, 0, 0);
        assert!(app.command(&ctx, Command::Pair('"')));
        assert_eq!(app.doc.source, "\"\"");
        assert_eq!(range(&app), (1, 1));

        let (mut app, ctx) = studio("\"ab\"");
        at(&mut app, 3, 3);
        assert!(app.command(&ctx, Command::Pair('"')));
        assert_eq!(app.doc.source, "\"ab\"");
        assert_eq!(range(&app), (4, 4));

        let (mut app, ctx) = studio("x");
        at(&mut app, 0, 0);
        assert!(!app.command(&ctx, Command::Pair('x')));
    }

    #[test]
    fn backspace_deletes_only_empty_pairs() {
        let (app, _) = run("()", 1, 1, Command::Backspace);
        assert_eq!(app.doc.source, "");
        assert_eq!(range(&app), (0, 0));

        let (app, _) = run("\"\"", 1, 1, Command::Backspace);
        assert_eq!(app.doc.source, "");
        assert_eq!(range(&app), (0, 0));

        let (mut app, ctx) = studio("a");
        at(&mut app, 1, 1);
        assert!(!app.command(&ctx, Command::Backspace));
        assert_eq!(app.doc.source, "a");

        let (mut app, ctx) = studio("()");
        at(&mut app, 0, 2);
        assert!(!app.command(&ctx, Command::Backspace));
        assert_eq!(app.doc.source, "()");
    }
}

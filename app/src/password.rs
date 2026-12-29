//! Native single-line secret editor. Only the paint path can opt into plaintext.
use super::*;
use gpui::{
    Bounds, ElementInputHandler, EntityInputHandler, MouseButton, Pixels, Point, Role, TextRun,
    UTF16Selection, canvas, fill, point, size,
};
use hik_gpui::widgets::text_input as keys;
use std::ops::Range;

const SHOW: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="2" stroke-linejoin="round"><path d="M2 12Q12 -3 22 12Q12 27 2 12Z"/><circle cx="12" cy="12" r="3"/></svg>"#;
const HIDE: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="black" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M3 3L21 21M6 8Q4 9 2 12Q8 21 16 18M10 5Q17 4 22 12L19 15M9 10Q7 16 14 15"/></svg>"#;

#[derive(Default)]
struct Geometry {
    scroll: f32,
    // Byte offsets in the original buffer, never a cached copy of the password.
    stops: Vec<(usize, Pixels)>,
}
impl Geometry {
    fn index(&self, x: Pixels) -> usize {
        self.stops
            .iter()
            .min_by_key(|(_, pos)| (x - *pos).abs())
            .map_or(0, |s| s.0)
    }
    fn x(&self, index: usize) -> Pixels {
        self.stops
            .iter()
            .find(|s| s.0 == index)
            .map_or(px(0.), |s| s.1)
    }
}

/// Zero-history single-line secret buffer backed by HIK's grapheme/UTF-16
/// navigation (`TextBuffer`) while performing all text mutations directly so
/// plaintext undo/redo snapshots are never allocated and replaced buffers are
/// volatile-zeroized.
struct SecretBuffer(TextBuffer);

impl Drop for SecretBuffer {
    fn drop(&mut self) {
        self.wipe();
    }
}

impl SecretBuffer {
    fn new(value: &str) -> Self {
        Self(TextBuffer::new(value))
    }

    fn content(&self) -> &str {
        &self.0.content
    }

    fn selected_range(&self) -> &Range<usize> {
        &self.0.selected_range
    }

    fn selection_reversed(&self) -> bool {
        self.0.selection_reversed
    }

    fn marked_range(&self) -> Option<&Range<usize>> {
        self.0.marked_range.as_ref()
    }

    fn wipe(&mut self) {
        // SAFETY: zero bytes are valid UTF-8 and we immediately clear the string.
        unsafe {
            crate::connect::vault::zeroize_bytes(self.0.content.as_bytes_mut());
        }
        self.0.content.clear();
        self.0.selected_range = 0..0;
        self.0.selection_reversed = false;
        self.0.marked_range = None;
    }

    fn clamp_boundary(&self, offset: usize) -> usize {
        let mut clamped = offset.min(self.0.content.len());
        while clamped > 0 && !self.0.content.is_char_boundary(clamped) {
            clamped -= 1;
        }
        clamped
    }

    fn align_committed_caret(&mut self) {
        if !self.0.selected_range.is_empty() {
            return;
        }
        let pos = self.0.cursor_offset();
        if pos > 0 && pos < self.0.content.len() {
            let prev = self.0.previous_boundary(pos);
            let next = self.0.next_boundary(prev);
            if next > pos {
                self.0.move_to(next);
            }
        }
    }

    fn cursor_offset(&self) -> usize {
        self.0.cursor_offset()
    }

    fn move_to(&mut self, offset: usize) {
        self.0.move_to(offset);
    }

    fn select_to(&mut self, offset: usize) {
        self.0.select_to(offset);
    }

    fn select_all(&mut self) {
        self.0.select_all();
    }

    fn left(&mut self) {
        self.0.left();
    }

    fn right(&mut self) {
        self.0.right();
    }

    fn select_left(&mut self) {
        self.0.select_left();
    }

    fn select_right(&mut self) {
        self.0.select_right();
    }

    fn backspace(&mut self) {
        let range = if self.0.selected_range.is_empty() {
            let caret = self.0.cursor_offset();
            self.0.previous_boundary(caret)..caret
        } else {
            self.0.selected_range.clone()
        };
        if !range.is_empty() {
            self.replace_utf8_range(Some(range), "");
        }
    }

    fn delete(&mut self) {
        let range = if self.0.selected_range.is_empty() {
            let caret = self.0.cursor_offset();
            caret..self.0.next_boundary(caret)
        } else {
            self.0.selected_range.clone()
        };
        if !range.is_empty() {
            self.replace_utf8_range(Some(range), "");
        }
    }

    fn insert_without_history(
        &mut self,
        range: Option<Range<usize>>,
        new_text: &str,
    ) -> Range<usize> {
        let raw = range
            .or_else(|| self.0.marked_range.clone())
            .unwrap_or_else(|| self.0.selected_range.clone());
        let start = self.clamp_boundary(raw.start.min(raw.end));
        let end = self.clamp_boundary(raw.start.max(raw.end));
        let mut clean = if new_text.contains(['\r', '\n']) {
            new_text.replace(['\r', '\n'], " ")
        } else {
            new_text.to_owned()
        };
        let inserted_len = clean.len();
        let mut next = String::with_capacity(self.0.content.len() - (end - start) + inserted_len);
        next.push_str(&self.0.content[..start]);
        next.push_str(&clean);
        next.push_str(&self.0.content[end..]);
        // SAFETY: zero bytes are valid UTF-8 and both buffers are dropped/replaced immediately.
        unsafe {
            crate::connect::vault::zeroize_bytes(clean.as_bytes_mut());
            crate::connect::vault::zeroize_bytes(self.0.content.as_bytes_mut());
        }
        self.0.content = next;
        let inserted = start..(start + inserted_len);
        self.0.move_to(inserted.end);
        self.0.marked_range = None;
        inserted
    }

    fn replace_utf8_range(&mut self, range: Option<Range<usize>>, new_text: &str) {
        self.insert_without_history(range, new_text);
        self.align_committed_caret();
    }

    fn unmark(&mut self) {
        if self.0.marked_range.take().is_some() {
            self.align_committed_caret();
        }
    }

    fn select_utf16(&mut self, range_utf16: Range<usize>) {
        self.0.selected_range = self.0.range_from_utf16(&range_utf16);
        self.0.selection_reversed =
            range_utf16.start > range_utf16.end && !self.0.selected_range.is_empty();
    }

    fn replace_and_mark_utf16(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_utf16: Option<Range<usize>>,
    ) {
        let range = range_utf16.as_ref().map(|r| self.0.range_from_utf16(r));
        let inserted = self.insert_without_history(range, new_text);
        if !inserted.is_empty() {
            if let Some(sel) = new_selected_utf16 {
                let start = self.0.offset_to_utf16(inserted.start);
                let inserted_utf16 = self.0.content[inserted.clone()].encode_utf16().count();
                let sel_start = start + sel.start.min(inserted_utf16);
                let sel_end = start + sel.end.min(inserted_utf16);
                self.select_utf16(sel_start..sel_end);
            }
            self.0.marked_range = Some(inserted);
        } else {
            self.align_committed_caret();
        }
    }

    fn offset_to_utf16(&self, offset: usize) -> usize {
        self.0.offset_to_utf16(offset)
    }

    fn range_to_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.0.range_to_utf16(range)
    }

    fn range_from_utf16(&self, range: &Range<usize>) -> Range<usize> {
        self.0.range_from_utf16(range)
    }
}

pub(crate) struct PasswordField {
    id: &'static str,
    focus: FocusHandle,
    pub(crate) eye: FocusHandle,
    buffer: SecretBuffer,
    revealed: bool,
    geometry: Geometry,
    observing: bool,
}

impl Focusable for PasswordField {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl PasswordField {
    pub fn new(id: &'static str, cx: &mut Context<Self>) -> Self {
        Self {
            id,
            focus: cx.focus_handle().tab_stop(true),
            eye: cx.focus_handle().tab_stop(true),
            buffer: SecretBuffer::new(""),
            revealed: false,
            geometry: Default::default(),
            observing: false,
        }
    }
    pub fn text(&self) -> &str {
        self.buffer.content()
    }
    pub fn set_text(&mut self, value: &str, cx: &mut Context<Self>) {
        self.buffer.wipe();
        self.buffer = SecretBuffer::new(value);
        self.revealed = false;
        self.geometry = Geometry::default();
        cx.notify();
    }
    fn changed(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.text().is_empty() && self.buffer.marked_range().is_none() {
            self.set_text("", cx);
        }
        w.notify_text_input_changed(&self.focus);
        cx.notify();
    }
    fn toggle(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.revealed = !self.revealed;
        w.focus(&self.focus, cx);
        cx.notify();
    }
    fn display(&self) -> String {
        if self.revealed {
            self.text().to_owned()
        } else {
            "•".repeat(self.text().chars().count())
        }
    }
    fn paint(&mut self, bounds: Bounds<Pixels>, w: &mut Window, cx: &mut App) {
        let t = HikUiState::snapshot(cx).theme;
        let empty = self.text().is_empty();
        let display = if empty {
            "Password".to_string()
        } else {
            self.display()
        };
        let run = TextRun {
            len: display.len(),
            font: w.text_style().font(),
            color: if empty { t.text_muted } else { t.text_primary },
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = w
            .text_system()
            .shape_line(display.into(), px(13.), &[run], None);
        let text = self.buffer.content();
        let geo = &mut self.geometry;
        let offset = |i| {
            if self.revealed {
                i
            } else {
                text[..i].chars().count() * '•'.len_utf8()
            }
        };
        let caret = line.x_for_index(offset(self.buffer.cursor_offset()));
        geo.scroll = compute_horizontal_scroll(
            geo.scroll,
            caret.into(),
            line.width.into(),
            bounds.size.width.into(),
        );
        let origin = bounds.origin - point(px(geo.scroll), px(0.));
        geo.stops.clear();
        for (n, i) in text
            .char_indices()
            .map(|(i, _)| i)
            .chain([text.len()])
            .enumerate()
        {
            geo.stops.push((
                i,
                origin.x
                    + line.x_for_index(if self.revealed {
                        i
                    } else {
                        n * '•'.len_utf8()
                    }),
            ));
        }
        let selection = self.buffer.selected_range();
        if self.focus.is_focused(w) {
            let x = geo.x(selection.start);
            let width = (geo.x(selection.end) - x).max(px(1.));
            let color = if selection.is_empty() {
                t.text_primary
            } else {
                hik_gpui::tokens::with_alpha(t.slider_accent, 0.35)
            };
            w.paint_quad(fill(
                Bounds::new(
                    point(x, origin.y + px(2.)),
                    size(width, bounds.size.height - px(4.)),
                ),
                color,
            ));
        }
        let _ = line.paint(
            origin,
            bounds.size.height,
            gpui::TextAlign::Left,
            None,
            w,
            cx,
        );
    }
}

impl EntityInputHandler for PasswordField {
    fn text_input_configuration(
        &mut self,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> gpui::TextInputConfiguration {
        gpui::TextInputConfiguration {
            autocorrect: false,
            suggestions: false,
            ..Default::default()
        }
    }
    fn text_for_range(
        &mut self,
        r: Range<usize>,
        actual: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.buffer.range_from_utf16(&r);
        let units = self.buffer.range_to_utf16(&range);
        // Platform offsets count UTF-16 units, including both halves of a surrogate pair.
        let mask = "•".repeat(units.len());
        *actual = Some(units);
        Some(mask)
    }
    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.buffer.range_to_utf16(self.buffer.selected_range()),
            reversed: self.buffer.selection_reversed(),
        })
    }
    fn set_selected_text_range(&mut self, r: Range<usize>, w: &mut Window, cx: &mut Context<Self>) {
        self.buffer.select_utf16(r);
        w.notify_text_selection_changed(&self.focus);
        cx.notify();
    }
    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.text().encode_utf16().count())
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buffer
            .marked_range()
            .map(|r| self.buffer.range_to_utf16(r))
    }
    fn unmark_text(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.buffer.unmark();
        self.changed(w, cx);
    }
    fn replace_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = r.map(|r| self.buffer.range_from_utf16(&r));
        self.buffer.replace_utf8_range(range, text);
        self.changed(w, cx);
    }
    fn replace_and_mark_text_in_range(
        &mut self,
        r: Option<Range<usize>>,
        text: &str,
        sel: Option<Range<usize>>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buffer.replace_and_mark_utf16(r, text, sel);
        self.changed(w, cx);
    }
    fn bounds_for_range(
        &mut self,
        r: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let range = self.buffer.range_from_utf16(&r);
        let g = &self.geometry;
        if g.stops.is_empty() {
            return Some(bounds);
        }
        let x = g.x(range.start);
        Some(Bounds::new(
            point(x, bounds.origin.y),
            size((g.x(range.end) - x).max(px(1.)), bounds.size.height),
        ))
    }
    fn character_index_for_point(
        &mut self,
        p: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        Some(
            self.buffer
                .offset_to_utf16(self.geometry.index(p.x).min(self.buffer.content().len())),
        )
    }
}

impl Render for PasswordField {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.observing {
            self.observing = true;
            cx.observe_window_activation(w, |s, w, cx| {
                if !w.is_window_active() {
                    s.revealed = false;
                    cx.notify();
                }
            })
            .detach();
            for focus in [&self.focus, &self.eye] {
                cx.on_focus_out(focus, w, |s, _, w, cx| {
                    if !s.focus.is_focused(w) && !s.eye.is_focused(w) {
                        s.revealed = false;
                        cx.notify();
                    }
                })
                .detach();
            }
        }
        let t = HikUiState::snapshot(cx).theme;
        let focused = self.focus.is_focused(w);
        let field = cx.entity();
        let (label, icon) = if self.revealed {
            ("Hide password", HIDE)
        } else {
            ("Show password", SHOW)
        };
        macro_rules! edit {
            ($action:ident,$op:expr) => {
                cx.listener(|s, _: &keys::$action, w, cx| {
                    let b = &mut s.buffer;
                    ($op)(b);
                    s.changed(w, cx);
                })
            };
        }
        let input = div()
            .id(self.id)
            .debug_selector(|| self.id.to_owned())
            .accessibility_id(self.id)
            .role(Role::PasswordInput)
            .aria_label("Password")
            .aria_value("•".repeat(self.text().chars().count()))
            .track_focus(&self.focus)
            .tab_stop(true)
            .key_context("HikTextInput")
            .flex_1()
            .min_w_0()
            .h(px(22.))
            .overflow_hidden()
            .cursor(gpui::CursorStyle::IBeam)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|s, e: &gpui::MouseDownEvent, w, cx| {
                    w.focus(&s.focus, cx);
                    let i = s.geometry.index(e.position.x);
                    if e.click_count > 1 {
                        s.buffer.select_all()
                    } else if e.modifiers.shift {
                        s.buffer.select_to(i)
                    } else {
                        s.buffer.move_to(i)
                    }
                    w.notify_text_selection_changed(&s.focus);
                    cx.notify();
                }),
            )
            .on_mouse_move(cx.listener(|s, e: &gpui::MouseMoveEvent, w, cx| {
                if e.dragging() && s.focus.is_focused(w) {
                    let i = s.geometry.index(e.position.x);
                    s.buffer.select_to(i);
                    w.notify_text_selection_changed(&s.focus);
                    cx.notify();
                }
            }))
            .on_action(edit!(Backspace, SecretBuffer::backspace))
            .on_action(edit!(Delete, SecretBuffer::delete))
            .on_action(edit!(Left, SecretBuffer::left))
            .on_action(edit!(Right, SecretBuffer::right))
            .on_action(edit!(SelectLeft, SecretBuffer::select_left))
            .on_action(edit!(SelectRight, SecretBuffer::select_right))
            .on_action(edit!(SelectAll, SecretBuffer::select_all))
            .on_action(edit!(Home, |b: &mut SecretBuffer| b.move_to(0)))
            .on_action(edit!(End, |b: &mut SecretBuffer| b.move_to(b.content().len())))
            .on_action(edit!(SelectHome, |b: &mut SecretBuffer| b.select_to(0)))
            .on_action(edit!(SelectEnd, |b: &mut SecretBuffer| b
                .select_to(b.content().len())))
            .on_action(|_: &keys::Undo, _, cx| cx.stop_propagation())
            .on_action(|_: &keys::Redo, _, cx| cx.stop_propagation())
            .on_action(|_: &keys::Copy, _, cx| cx.stop_propagation())
            .on_action(|_: &keys::Cut, _, cx| cx.stop_propagation())
            .on_action(cx.listener(|s, _: &keys::Paste, w, cx| {
                if let Some(text) = cx.read_from_clipboard().and_then(|i| i.text()) {
                    s.replace_text_in_range(None, &text, w, cx);
                }
            }))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, cx| {
                        w.handle_input(
                            &field.focus_handle(cx),
                            ElementInputHandler::new(bounds, field.clone()),
                            cx,
                        );
                        field.update(cx, |s, cx| s.paint(bounds, w, cx));
                    },
                )
                .size_full(),
            );
        div()
            .w_full()
            .h(px(32.))
            .flex_none()
            .flex()
            .items_center()
            .gap(px(4.))
            .pl(px(10.))
            .pr(px(2.))
            .bg(t.bg_inset)
            .rounded(px(if t.id.is_glass() { 10. } else { 8. }))
            .border_1()
            .border_color(if focused { t.slider_accent } else { t.border })
            .child(input)
            .child(
                HikButton::new(format!("{}-visibility", self.id), label)
                    .small(true)
                    .icon(icon)
                    .track_focus(&self.eye)
                    .tooltip(HikTooltip::new(label))
                    .aria_label(label)
                    .on_click(cx.listener(|s, _, w, cx| s.toggle(w, cx))),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[gpui::test]
    fn password_mask_reveal_clipboard_and_clear(cx: &mut gpui::TestAppContext) {
        let (session, cx) = crate::tests::setup(cx);
        let field = cx.update(|w, app| {
            let field = session.read(app).form.password.clone();
            w.focus(&field.focus_handle(app), app);
            field
        });
        let secret = "a🔐é9";
        cx.simulate_input(secret);
        for reveal in [false, true, false] {
            cx.update(|w, app| {
                w.draw(app).clear(app);
                let tree = w.debug_a11y_tree_json().unwrap();
                assert!(!tree.contains(secret));
                assert!(tree.contains(if reveal {
                    "Hide password"
                } else {
                    "Show password"
                }));
                field.update(app, |f, cx| {
                    assert_eq!(f.text(), secret);
                    assert_eq!(f.display(), if reveal { secret } else { "••••" });
                    assert_eq!(f.text_for_range(0..5, &mut None, w, cx).unwrap(), "•••••");
                });
                app.write_to_clipboard(gpui::ClipboardItem::new_string("safe".into()));
            });
            cx.simulate_keystrokes(if cfg!(target_os = "macos") {
                "cmd-a cmd-c cmd-x"
            } else {
                "ctrl-a ctrl-c ctrl-x"
            });
            cx.update(|_, app| {
                assert_eq!(app.read_from_clipboard().unwrap().text().unwrap(), "safe");
                assert_eq!(field.read(app).text(), secret);
            });
            let at = cx.debug_bounds("password-visibility").unwrap().center();
            cx.simulate_click(at, Default::default());
        }
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-a cmd-v"
        } else {
            "ctrl-a ctrl-v"
        });
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-z"
        } else {
            "ctrl-z"
        });
        cx.update(|_, app| {
            assert_eq!(field.read(app).text(), "safe");
        });
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-shift-z"
        } else {
            "ctrl-y"
        });
        cx.update(|_, app| {
            field.update(app, |f, cx| {
                assert_eq!(f.text(), "safe");
                assert!(!f.buffer.0.undo());
                f.set_text("", cx);
                assert!(!f.revealed && f.text().is_empty());
            })
        });
    }

    #[test]
    fn secret_buffer_grapheme_editing_utf16_ranges_and_reversed_ime_selection() {
        // Combining acute accent (e + U+0301) is a single grapheme cluster.
        let mut buf = SecretBuffer::new("ae\u{0301}b");
        buf.left();
        buf.left();
        assert_eq!(buf.cursor_offset(), 1);
        buf.right();
        assert_eq!(buf.cursor_offset(), "ae\u{0301}".len());
        buf.backspace();
        assert_eq!(buf.content(), "ab");
        assert!(!buf.0.undo());

        // Surrogate pair and ZWJ family emoji delete/navigate as whole graphemes.
        let mut emoji = SecretBuffer::new("a🔐👨‍👩‍👧‍👦z");
        emoji.left();
        emoji.backspace();
        assert_eq!(emoji.content(), "a🔐z");
        emoji.backspace();
        assert_eq!(emoji.content(), "az");
        assert!(!emoji.0.undo());

        // Reversed UTF-16 ranges normalize cleanly instead of collapsing to the end.
        let mut ascii = SecretBuffer::new("abc");
        let rev_range = Range { start: 2, end: 1 };
        assert_eq!(ascii.range_from_utf16(&rev_range), 1..2);
        ascii.select_utf16(rev_range);
        assert_eq!(ascii.selected_range(), &(1..2));
        assert!(ascii.selection_reversed());
        assert_eq!(ascii.cursor_offset(), 1);

        // Reversed marked-text IME selection retains selection_reversed and zero history.
        let mut ime = SecretBuffer::new("x");
        ime.replace_and_mark_utf16(None, "🔐ab", Some(Range { start: 3, end: 2 }));
        assert_eq!(ime.content(), "x🔐ab");
        assert_eq!(ime.marked_range(), Some(&(1.."x🔐ab".len())));
        assert_eq!(ime.range_to_utf16(ime.selected_range()), 3..4);
        assert!(ime.selection_reversed());
        assert!(!ime.0.undo());

        // Relative IME selection endpoints beyond the inserted span clamp within the marked span.
        let mut clamped = SecretBuffer::new("abc");
        clamped.replace_and_mark_utf16(Some(1..1), "X", Some(2..2));
        assert_eq!(clamped.content(), "aXbc");
        assert_eq!(clamped.marked_range(), Some(&(1..2)));
        assert_eq!(clamped.selected_range(), &(2..2));
        assert!(!clamped.selection_reversed());
    }
}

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

pub(crate) struct PasswordField {
    id: &'static str,
    focus: FocusHandle,
    pub(crate) eye: FocusHandle,
    buffer: TextBuffer,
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
            buffer: TextBuffer::new(""),
            revealed: false,
            geometry: Default::default(),
            observing: false,
        }
    }
    pub fn text(&self) -> &str {
        &self.buffer.content
    }
    pub fn set_text(&mut self, value: &str, cx: &mut Context<Self>) {
        self.wipe_buffer();
        self.buffer = TextBuffer::new(value);
        self.revealed = false;
        self.geometry = Geometry::default();
        cx.notify();
    }
    fn wipe_buffer(&mut self) {
        // SAFETY: zero bytes are valid UTF-8 and we immediately clear the string.
        unsafe {
            crate::connect::vault::zeroize_bytes(self.buffer.content.as_bytes_mut());
        }
        self.buffer.content.clear();
    }
    fn clear_history(&mut self) {
        let selection = self.buffer.selected_range.clone();
        let reversed = self.buffer.selection_reversed;
        let marked = self.buffer.marked_range.clone();
        let content = std::mem::take(&mut self.buffer.content);
        let mut fresh = TextBuffer::new(content);
        fresh.selected_range = selection;
        fresh.selection_reversed = reversed;
        fresh.marked_range = marked;
        self.buffer = fresh;
    }
    fn changed(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.text().is_empty() && self.buffer.marked_range.is_none() {
            self.set_text("", cx);
        } else {
            self.clear_history();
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
        let text = &self.buffer.content;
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
            .chain([self.buffer.content.len()])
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
        let selection = &self.buffer.selected_range;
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

impl Drop for PasswordField {
    fn drop(&mut self) {
        self.wipe_buffer();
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
            range: self.buffer.range_to_utf16(&self.buffer.selected_range),
            reversed: self.buffer.selection_reversed,
        })
    }
    fn set_selected_text_range(&mut self, r: Range<usize>, w: &mut Window, cx: &mut Context<Self>) {
        let range = self.buffer.range_from_utf16(&r);
        self.buffer.move_to(range.start);
        self.buffer.select_to(range.end);
        w.notify_text_selection_changed(&self.focus);
        cx.notify();
    }
    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.text().encode_utf16().count())
    }
    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buffer
            .marked_range
            .as_ref()
            .map(|r| self.buffer.range_to_utf16(r))
    }
    fn unmark_text(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.buffer.marked_range = None;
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
                .offset_to_utf16(self.geometry.index(p.x).min(self.buffer.content.len())),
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
            .on_action(edit!(Backspace, TextBuffer::backspace))
            .on_action(edit!(Delete, TextBuffer::delete))
            .on_action(edit!(Left, TextBuffer::left))
            .on_action(edit!(Right, TextBuffer::right))
            .on_action(edit!(SelectLeft, TextBuffer::select_left))
            .on_action(edit!(SelectRight, TextBuffer::select_right))
            .on_action(edit!(SelectAll, TextBuffer::select_all))
            .on_action(edit!(Home, |b: &mut TextBuffer| b.move_to(0)))
            .on_action(edit!(End, |b: &mut TextBuffer| b.move_to(b.content.len())))
            .on_action(edit!(SelectHome, |b: &mut TextBuffer| b.select_to(0)))
            .on_action(edit!(SelectEnd, |b: &mut TextBuffer| b.select_to(b.content.len())))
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
            "cmd-z cmd-shift-z"
        } else {
            "ctrl-z ctrl-y"
        });
        cx.update(|_, app| {
            field.update(app, |f, cx| {
                assert_eq!(f.text(), "safe");
                f.set_text("", cx);
                assert!(!f.revealed && !f.buffer.undo());
            })
        });
    }
}

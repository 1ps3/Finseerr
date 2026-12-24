//! A local tournament over the current Discovery result set.
use super::*;
use bracket::{Bracket, ShowdownScope};
use gpui::{Div, KeyDownEvent, ScrollHandle};

const UNDO: &[u8] = include_bytes!("../../../artwork/phosphor/arrow-counter-clockwise.svg");
const NEW: &[u8] = include_bytes!("../../../artwork/phosphor/arrow-clockwise.svg");
const BACK: &[u8] = include_bytes!("../../../artwork/phosphor/arrow-left.svg");

pub(super) struct Showdown {
    bracket: Option<Bracket>,
    scope: ShowdownScope,
    previous: Option<Position>,
    pub(super) scroll: ScrollHandle,
}

impl Showdown {
    pub(super) fn visible(&self) -> Vec<Position> {
        let Some(game) = &self.bracket else {
            return Vec::new();
        };
        match game.pair() {
            Some(pair) => pair.to_vec(),
            None => game.winner().into_iter().collect(),
        }
    }
}

impl Session {
    pub(super) fn start_showdown(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page != PageId::Discovery
            || self.discovery.search_note.is_some()
            || !self.discovery.loading.is_empty()
        {
            return;
        }
        self.close_filter_menu(w, cx);
        self.discovery.deck.hovered = None;
        self.discovery.hovering = false;
        let previous = self.discovery.focused;
        self.discovery.showdown = Some(Showdown {
            bracket: None,
            scope: ShowdownScope::All,
            previous,
            scroll: ScrollHandle::new(),
        });
        self.deal_showdown(ShowdownScope::All, w, cx);
    }

    fn deal_showdown(&mut self, scope: ShowdownScope, w: &mut Window, cx: &mut Context<Self>) {
        let d = &mut self.discovery;
        let Some(game) = &mut d.showdown else { return };
        game.scope = scope;
        game.bracket = Bracket::new(
            bracket::pool_for_scope(&d.rows, &d.applied, scope, &self.watchlist),
            8,
        );
        self.refresh_match(w, cx);
    }

    fn refresh_match(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(game) = &self.discovery.showdown else {
            return;
        };
        game.scroll.set_offset(Default::default());
        self.discovery.focused = game.visible().first().copied().or(game.previous);
        w.focus(&self.shell.focus_handle(cx), cx);
        self.discovery_art(cx);
        cx.notify();
    }

    pub(super) fn preview_contender(&mut self, pos: Position, cx: &mut Context<Self>) {
        if self
            .discovery
            .showdown
            .as_ref()
            .is_some_and(|g| g.visible().contains(&pos))
        {
            self.discovery.focused = Some(pos);
            cx.notify();
        }
    }

    pub(crate) fn leave_showdown(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(game) = self.discovery.showdown.take() {
            self.discovery.focused = game.previous;
            w.focus(&self.shell.focus_handle(cx), cx);
            self.discovery_art(cx);
            cx.notify();
        }
    }

    fn undo_choice(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(game) = self
            .discovery
            .showdown
            .as_mut()
            .and_then(|s| s.bracket.as_mut())
            && game.can_undo()
        {
            game.undo();
            self.refresh_match(w, cx);
        }
    }

    pub(super) fn select_discovery_card(
        &mut self,
        pos: Position,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(game) = &mut self.discovery.showdown {
            let Some(bracket) = &mut game.bracket else {
                return;
            };
            if bracket.winner() != Some(pos) {
                if bracket.pair().is_some_and(|pair| pair.contains(&pos)) {
                    bracket.pick(pos);
                    self.refresh_match(w, cx);
                }
                return;
            }
        }
        if !self.discovery.grid() && pos.0 == self.discovery.deck.current {
            let (columns, _) = self.discovery.card_layout();
            if let Some(row) = self.discovery.rows.get(pos.0) {
                let start = row.start.min(row.entries.len().saturating_sub(columns));
                if pos.1 < start {
                    self.roll_shelf(pos.0, -1, w, cx);
                    return;
                }
                if pos.1 >= start + columns {
                    self.roll_shelf(pos.0, 1, w, cx);
                    return;
                }
            }
        }
        self.open_discovery_entry(pos, false, w, cx);
    }

    pub(super) fn activity_keys(
        &mut self,
        e: &KeyDownEvent,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if e.is_held
            || self.shell.overlays().top(cx).is_some()
            || w.context_stack()
                .iter()
                .any(|ctx| ctx.contains("HikTextInput"))
        {
            return;
        }
        let key = &e.keystroke;
        if key.key == "escape" {
            if self.reel.active() {
                self.reel.clear(cx);
                w.focus(&self.shell.focus_handle(cx), cx);
                cx.notify();
            } else {
                self.leave_showdown(w, cx);
            }
        } else if let Some(game) = self
            .discovery
            .showdown
            .as_ref()
            .and_then(|s| s.bracket.as_ref())
        {
            match key.key.as_str() {
                "z" if key.modifiers.secondary(cx) && key.modifiers.number_of_modifiers() == 1 => {
                    self.undo_choice(w, cx)
                }
                "1" | "2" if !key.modifiers.modified() => {
                    let Some(pair) = game.pair() else {
                        return;
                    };
                    self.select_discovery_card(pair[usize::from(key.key == "2")], w, cx);
                }
                _ => return,
            }
        } else {
            return;
        }
        cx.stop_propagation();
    }

    pub(super) fn showdown_toolbar(&self, game: &Showdown, cx: &Context<Self>) -> Div {
        let left = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                ui::icon("leave-showdown", "Back to Discovery", BACK)
                    .on_click(cx.listener(|v, _, w, cx| v.leave_showdown(w, cx))),
            )
            .child(
                div()
                    .text_size(px(16.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Movie Showdown"),
            );
        let mut right = div().flex().items_center().gap(px(8.));
        for (scope, id, label) in [
            (ShowdownScope::All, "showdown-all", "All matches"),
            (ShowdownScope::Library, "showdown-owned", "In library"),
            (ShowdownScope::Watchlist, "showdown-watchlist", "Watchlist"),
        ] {
            right = right.child(
                HikButton::new(id, label)
                    .small(true)
                    .when(game.scope == scope, |b| b.variant(ButtonVariant::Active))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        if v.discovery
                            .showdown
                            .as_ref()
                            .is_some_and(|g| g.scope != scope)
                        {
                            v.deal_showdown(scope, w, cx);
                        }
                    })),
            );
        }
        right = right
            .child(
                ui::icon("showdown-undo", "Undo choice", UNDO)
                    .disabled(!game.bracket.as_ref().is_some_and(Bracket::can_undo))
                    .on_click(cx.listener(|v, _, w, cx| v.undo_choice(w, cx))),
            )
            .child(
                ui::icon("showdown-new", "New matchup", NEW)
                    .disabled(game.bracket.is_none())
                    .on_click(cx.listener(|v, _, w, cx| {
                        if let Some(game) = &v.discovery.showdown {
                            v.deal_showdown(game.scope, w, cx);
                        }
                    })),
            );
        div()
            .flex()
            .w_full()
            .gap(px(9.))
            .when(self.discovery.width < 555., |d| d.flex_col())
            .when(self.discovery.width >= 555., |d| {
                d.items_center().justify_between()
            })
            .child(left)
            .child(right)
    }

    pub(super) fn showdown_body(&self, game: &Showdown, t: &HikTheme, cx: &Context<Self>) -> Div {
        let d = &self.discovery;
        let body = div()
            .flex()
            .flex_col()
            .items_center()
            .w_full()
            .gap(px(14.))
            .text_color(t.text_primary);
        let Some(bracket) = &game.bracket else {
            let hint = match game.scope {
                ShowdownScope::Library => "Try All matches or adjust your Discovery filters.",
                ShowdownScope::Watchlist => {
                    "Save at least two movies from Discovery to your Watchlist, or try All matches."
                }
                ShowdownScope::All => {
                    "Go back to Discovery and load more movies or change your filters."
                }
            };
            return body
                .child(HikEmptyState::new("showdown-empty", "Two movies needed").description(hint))
                .child(
                    HikButton::new("showdown-return", "Back to Discovery")
                        .on_click(cx.listener(|v, _, w, cx| v.leave_showdown(w, cx))),
                );
        };
        let winner = bracket.winner();
        let left = bracket.remaining() + 1;
        let title = if winner.is_some() {
            "Your winner"
        } else if left == 2 {
            "Final showdown"
        } else {
            "Which would you watch?"
        };
        let progress = if winner.is_some() {
            format!("Chosen from {} movies", bracket.total() + 1)
        } else {
            format!("{} of {} movies remaining", left, bracket.total() + 1)
        };
        let width = ((d.width - 110.) / 2.)
            .min((d.height - 267.) / 1.5)
            .clamp(112., 285.)
            .floor();
        let mut pair = div().flex().items_center().gap(px(14.));
        for (i, pos) in game.visible().into_iter().enumerate() {
            let Some(entry) = d.entry(pos) else {
                continue;
            };
            if i == 1 {
                pair = pair.child(
                    div()
                        .text_size(px(13.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(t.slider_accent)
                        .child("VS"),
                );
            }
            let label = if winner.is_some() {
                "View details"
            } else if i == 0 {
                "Choose 1"
            } else {
                "Choose 2"
            };
            let id = if winner.is_some() {
                "showdown-details"
            } else if i == 0 {
                "showdown-first"
            } else {
                "showdown-second"
            };
            pair = pair.child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(px(10.))
                    .w(px(width))
                    .child(self.discovery_card(pos, entry, width, t, cx))
                    .child(
                        HikButton::new(id, label)
                            .variant(ButtonVariant::PrimaryCta)
                            .aria_label(format!("{label} · {}", entry.item.credit.title))
                            .on_click(
                                cx.listener(move |v, _, w, cx| v.select_discovery_card(pos, w, cx)),
                            ),
                    ),
            );
        }
        body.child(
            div()
                .text_size(px(21.))
                .font_weight(FontWeight::BOLD)
                .child(title),
        )
        .child(
            div()
                .id("showdown-progress")
                .role(gpui::Role::Status)
                .text_color(t.text_secondary)
                .text_size(px(13.))
                .child(progress),
        )
        .child(pair)
    }
}

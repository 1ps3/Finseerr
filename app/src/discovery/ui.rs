use super::*;
use gpui::Div;
pub(super) const PREV: &[u8] = include_bytes!("../../../artwork/phosphor/caret-left.svg");
pub(super) const NEXT: &[u8] = include_bytes!("../../../artwork/phosphor/caret-right.svg");
const SPIN: &[u8] = include_bytes!("../../../artwork/phosphor/dice-five.svg");
const SHOWDOWN: &[u8] = include_bytes!("../../../artwork/phosphor/sword.svg");
const GRID: &[u8] = include_bytes!("../../../artwork/phosphor/squares-four.svg");
const TIME: &[u8] = include_bytes!("../../../artwork/phosphor/clock.svg");
const FILTER: &[u8] = include_bytes!("../../../artwork/phosphor/sliders-horizontal.svg");
pub(super) const PAUSE: &[u8] = include_bytes!("../../../artwork/phosphor/pause-fill.svg");
pub(super) const PLAY: &[u8] = include_bytes!("../../../artwork/phosphor/play-fill.svg");
const DOWNLOAD: &[u8] = include_bytes!("../../../artwork/phosphor/download-simple.svg");
const TV_ICON: &[u8] = include_bytes!("../../../artwork/phosphor/television.svg");

pub(super) const CARD_FOOTER_HEIGHT: f32 = 52.;

pub(super) fn card_height(width: f32) -> f32 {
    (width * 1.5).round() + CARD_FOOTER_HEIGHT
}

pub(super) fn icon(
    id: impl Into<gpui::SharedString>,
    label: &'static str,
    data: &'static [u8],
) -> HikButton {
    HikButton::new(id, label)
        .icon(data)
        .tooltip(HikTooltip::new(label))
}
pub(super) fn meta_with(view: &Session, rotten_tomatoes: bool, e: &Entry) -> (String, usize) {
    let c = &e.item.credit;
    let mut parts = vec![if c.tv {
        "TV".to_string()
    } else {
        "Movie".to_string()
    }];
    if let Some(year) = c.date.get(..4) {
        parts.push(year.into())
    }
    let score = view.rating_badge_with(
        rotten_tomatoes,
        (!c.tv).then_some(c.tmdb),
        e.owned.as_ref().map(|(_, m)| m.as_ref()),
        c.score,
    );
    let len = score.as_ref().map_or(0, String::len);
    parts.extend(score);
    (parts.join("  ·  "), len)
}
pub(super) fn meta(view: &Session, e: &Entry) -> (String, usize) {
    meta_with(view, view.preferences.snapshot().rotten_tomatoes, e)
}
fn badge(e: &Entry) -> Option<String> {
    if e.item
        .status
        .as_deref()
        .is_some_and(|s| s.starts_with("Partial"))
    {
        e.item.status.clone()
    } else if e.owned.is_some() {
        Some("In library".into())
    } else if !e.checked {
        Some("Unverified".into())
    } else {
        e.item.status.clone()
    }
}

impl Session {
    pub(crate) fn browse_status(&self) -> Option<&'static str> {
        if self.displayed_page() == PageId::Library {
            self.library.search_status()
        } else {
            self.discovery.search_note
        }
    }

    pub(crate) fn browse_toolbar(&self, t: &HikTheme, w: &Window, cx: &Context<Self>) -> Div {
        let d = &self.discovery;
        let library = self.displayed_page() == PageId::Library;
        if !library && let Some(game) = &d.showdown {
            return self.showdown_toolbar(game, cx);
        }
        let multiple = !library && self.catalog.connections.len() > 1;
        let width = d.width;
        let stack = width
            < if library {
                730.
            } else if multiple {
                830.
            } else {
                710.
            };
        let narrow = width < 805.;
        let filters = if library {
            &d.local_filters
        } else {
            &d.applied
        };
        let open = if library { d.local_editing } else { d.editing };
        let mut left = div().flex().items_center().gap(px(9.)).min_w_0();
        let selector = if library {
            self.library.selector.clone()
        } else {
            d.jelly.clone()
        };
        let server_width = if narrow { 146. } else { 183. };
        left = left.child(div().w(px(server_width)).min_w(px(104.)).child(selector));
        if multiple {
            left = left.child(
                div()
                    .w(px(server_width))
                    .min_w(px(94.))
                    .child(d.seerr.clone()),
            );
        }
        let mut right = div().flex().items_center().gap(px(8.)).min_w_0();
        if !library {
            right = right
                .child(
                    icon(
                        "discovery-grid",
                        if d.grid() {
                            "Show Discovery"
                        } else {
                            "Show Grid"
                        },
                        GRID,
                    )
                    .when(d.grid(), |b| b.variant(ButtonVariant::Active))
                    .aria_toggled(if d.grid() {
                        gpui::Toggled::True
                    } else {
                        gpui::Toggled::False
                    })
                    .on_click(cx.listener(|v, _, w, cx| v.toggle_discovery_grid(w, cx))),
                )
                .child(
                    icon("movie-showdown", "Movie Showdown", SHOWDOWN)
                        .disabled(self.busy || !d.loading.is_empty() || d.search_note.is_some())
                        .on_click(cx.listener(|v, _, w, cx| v.start_showdown(w, cx))),
                )
                .child(
                    icon("time-machine", "Time Machine", TIME)
                        .when(d.machine.active(), |b| b.variant(ButtonVariant::Active))
                        .on_click(cx.listener(|v, _, w, cx| v.toggle_machine(w, cx))),
                );
            right = right.child(
                icon("surprise", "Surprise Me", SPIN)
                    .disabled(
                        self.busy
                            || (!d.loading.is_empty() && !d.editing)
                            || d.search_note.is_some(),
                    )
                    .on_click(cx.listener(|v, _, w, cx| {
                        if v.discovery.editing {
                            v.apply_filters(true, w, cx)
                        } else {
                            v.spin(w, cx)
                        }
                    })),
            );
        }
        let mut trigger = icon(
            if library {
                "library-filters"
            } else {
                "discovery-filters"
            },
            "Genres and filters",
            FILTER,
        )
        .on_click(cx.listener(|v, _, w, cx| v.open_filter_modal(w, cx)));
        if filters.active() || open {
            trigger = trigger.variant(ButtonVariant::Active);
        }
        if filters.active() {
            trigger = trigger.tooltip(HikTooltip::new(filters.summary()));
        }
        let search = if library {
            self.library.search.clone()
        } else {
            d.search.clone()
        };
        if library {
            right = right.child(
                div()
                    .flex_none()
                    .debug_selector(|| "library-kind-bar".into())
                    .child(self.library.kind_filter.clone()),
            );
        }
        let applied_chips = filters.chips();
        let search_area = if applied_chips.is_empty() {
            div()
                .min_w_0()
                .w(px(if narrow { 170. } else { 222. }))
                .debug_selector(|| "browse-search-container".into())
                .when(stack, |el| el.flex_1())
                .child(search)
        } else {
            let max_visible = if stack || narrow {
                1
            } else if library {
                if width >= 1040. { 2 } else { 1 }
            } else if multiple {
                if width >= 1120. { 2 } else { 1 }
            } else if width >= 1020. {
                3
            } else {
                2
            };
            let overflow = applied_chips.len().saturating_sub(max_visible);
            let light = t.id.is_light();
            let base = if light { t.bg_card } else { t.bg_panel };
            let mut strip = div()
                .id("applied-filter-strip")
                .debug_selector(|| "applied-filter-strip".into())
                .flex()
                .items_center()
                .gap(px(4.))
                .flex_none();

            for (idx, chip) in applied_chips.iter().take(max_visible).enumerate() {
                let (bg, border, fg, prefix) = match chip.role {
                    genre::Choice::Must => {
                        let accent = t.accent_warn;
                        (
                            hik_gpui::tokens::mix_srgb(
                                accent,
                                base,
                                if light { 0.14 } else { 0.20 },
                            ),
                            hik_gpui::tokens::with_alpha(accent, 0.50),
                            t.text_primary,
                            Some("★"),
                        )
                    }
                    genre::Choice::Can => {
                        let accent = hik_gpui::tokens::mix_srgb(t.glow_teal, t.glow_cyan, 0.5);
                        (
                            hik_gpui::tokens::mix_srgb(
                                accent,
                                base,
                                if light { 0.14 } else { 0.18 },
                            ),
                            hik_gpui::tokens::with_alpha(accent, 0.48),
                            t.text_primary,
                            Some("✓"),
                        )
                    }
                    genre::Choice::Exclude => {
                        let accent = if light { t.accent_danger } else { t.glow_red };
                        (
                            hik_gpui::tokens::mix_srgb(
                                t.accent_danger,
                                base,
                                if light { 0.13 } else { 0.22 },
                            ),
                            hik_gpui::tokens::with_alpha(accent, 0.48),
                            t.text_primary,
                            Some("×"),
                        )
                    }
                    genre::Choice::Off => (t.ctrl_bg, t.border, t.text_primary, None),
                };
                let kind = chip.kind.clone();
                let label = chip.label.clone();
                let tip = format!("Remove {label}");
                strip = strip.child(
                    HikTooltip::new(tip.clone()).attach(
                        div()
                            .id(("applied-chip", idx))
                            .debug_selector(move || format!("applied-chip-{idx}"))
                            .role(gpui::Role::Button)
                            .aria_label(tip)
                            .cursor_pointer()
                            .h(px(26.))
                            .px(px(8.))
                            .rounded_full()
                            .bg(bg)
                            .border_1()
                            .border_color(border)
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(fg)
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .hover(move |s| s.border_color(t.border_strong))
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.remove_applied_filter_chip(library, kind.clone(), w, cx);
                            }))
                            .when_some(prefix, |el, sym| el.child(sym))
                            .child(label)
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(fg.opacity(0.65))
                                    .child("×"),
                            ),
                    ),
                );
            }

            if overflow > 0 {
                let full_summary = filters.summary();
                strip = strip.child(
                    HikTooltip::new(full_summary).attach(
                        div()
                            .id("applied-filters-more")
                            .debug_selector(|| "applied-filters-more".into())
                            .role(gpui::Role::Button)
                            .aria_label(format!("{overflow} more active filters"))
                            .cursor_pointer()
                            .h(px(26.))
                            .px(px(8.))
                            .rounded_full()
                            .bg(t.ctrl_bg)
                            .border_1()
                            .border_color(t.border)
                            .text_size(px(11.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.text_secondary)
                            .flex()
                            .items_center()
                            .hover(move |s| {
                                s.border_color(t.border_strong).text_color(t.text_primary)
                            })
                            .on_click(cx.listener(|v, _, w, cx| v.open_filter_modal(w, cx)))
                            .child(format!("+{overflow}")),
                    ),
                );
            }

            if applied_chips.len() >= 2 {
                strip = strip.child(
                    HikTooltip::new("Clear all filters").attach(
                        div()
                            .id("applied-filters-clear")
                            .debug_selector(|| "applied-filters-clear".into())
                            .role(gpui::Role::Button)
                            .aria_label("Clear all filters")
                            .cursor_pointer()
                            .h(px(26.))
                            .px(px(7.))
                            .rounded_full()
                            .text_size(px(11.5))
                            .text_color(t.text_secondary)
                            .flex()
                            .items_center()
                            .hover(move |s| s.bg(t.bg_hover).text_color(t.text_primary))
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.clear_applied_filters(library, w, cx);
                            }))
                            .child("Clear"),
                    ),
                );
            }

            div()
                .min_w_0()
                .debug_selector(|| "browse-search-container".into())
                .flex()
                .items_center()
                .gap(px(6.))
                .when(stack, |el| el.flex_1())
                .child(strip)
                .child(
                    div()
                        .min_w_0()
                        .w(px(if narrow { 154. } else { 196. }))
                        .when(stack, |el| el.flex_1())
                        .child(search),
                )
        };
        right = right
            .child(self.filter_trigger(trigger, t, w, cx))
            .child(search_area);
        let bar = div()
            .w_full()
            .flex()
            .gap(px(9.))
            .when(stack, |el| el.flex_col())
            .when(!stack, |el| el.items_center().justify_between())
            .child(
                left.occlude()
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation()),
            )
            .child(
                right
                    .occlude()
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation()),
            );
        if !library && d.machine.active() {
            div()
                .flex()
                .flex_col()
                .gap(px(10.))
                .w_full()
                .child(bar)
                .child(
                    self.machine_toolbar(t, cx)
                        .occlude()
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                )
        } else {
            bar
        }
    }
    pub(super) fn discovery_action(
        &self,
        pos: Position,
        e: &Entry,
        id: &'static str,
        cx: &Context<Self>,
    ) -> HikButton {
        let play = e.owned.is_some() && !e.item.credit.tv;
        let request = e.checked && e.owned.is_none() && e.item.status.is_none();
        let label = if play && e.owned.as_ref().is_some_and(|(_, m)| m.resume > 0.) {
            "Resume"
        } else if play {
            "Play now"
        } else if request {
            "Review & request"
        } else if e.item.credit.tv && e.owned.is_some() {
            "View series"
        } else {
            "View details"
        };
        let btn = HikButton::new(id, label)
            .variant(ButtonVariant::PrimaryCta)
            .disabled(self.busy)
            .on_click(cx.listener(move |v, _, w, cx| v.discovery_play(pos, w, cx)));
        if id == "discovery-action" {
            let symbol = if play {
                PLAY
            } else if request {
                DOWNLOAD
            } else if e.item.credit.tv {
                TV_ICON
            } else {
                DOWNLOAD
            };
            btn.icon(symbol).tooltip(HikTooltip::new(label))
        } else {
            btn
        }
    }
    pub(super) fn discovery_card(
        &self,
        pos: Position,
        e: &Entry,
        width: f32,
        choices: &preferences::Choices,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> Div {
        let d = &self.discovery;
        let c = &e.item.credit;
        let poster_h = (width * 1.5).round();
        let media_layout =
            CardMediaLayout::new(width / poster_h).footer_space(px(CARD_FOOTER_HEIGHT));
        let id = format!("discover-{}-{}", pos.0, pos.1);
        let poster = d.artwork(e.poster());
        let caption =
            artwork::caption_colors(choices, (!e.item.person).then_some(poster).flatten(), t);
        let media = match poster {
            Some(p) if e.item.person => p.cast_media(),
            Some(p) => p.media(choices),
            None => CardMedia::element(
                div()
                    .size_full()
                    .rounded_t(px(10.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(t.bg_well)
                    .child(logo::mark(42.)),
            )
            .blend_strength(0.),
        };
        let (metadata, _) = meta_with(self, choices.rotten_tomatoes, e);
        let subtitle_left = if e.item.person {
            c.role.clone()
        } else {
            c.date.get(..4).unwrap_or("").to_owned()
        };
        let score = (!e.item.person)
            .then(|| {
                self.rating_badge_with(
                    choices.rotten_tomatoes,
                    (!c.tv).then_some(c.tmdb),
                    e.owned.as_ref().map(|(_, m)| m.as_ref()),
                    c.score,
                )
            })
            .flatten();
        let tag = if e.item.person {
            "ACTOR"
        } else if c.tv {
            "TV"
        } else {
            "MOVIE"
        };
        let footer = div()
            .w_full()
            .pb(px(6.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .truncate()
                    .text_color(caption.title)
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(c.title.clone()),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .text_size(px(11.))
                    .line_height(px(16.))
                    .text_color(caption.meta)
                    .child(div().min_w_0().truncate().child(subtitle_left))
                    .children(score.map(|score| {
                        div()
                            .flex_none()
                            .child(ratings::score_text(score, caption.light_surface))
                    })),
            );
        let card = HikInteractiveCard::new(id.clone(), px(width))
            .media_with_layout(media, media_layout)
            .top_right_badge(crate::library::rail::media_tag(tag))
            .footer(footer)
            .on_click(cx.listener(move |v, _, w, cx| v.select_discovery_card(pos, w, cx)));
        let label = format!(
            "{} · {} · {}",
            c.title,
            metadata,
            badge(e).unwrap_or_default()
        );
        let mut card = if e.item.person {
            artwork::finish_actor_card(card, label, t)
        } else {
            artwork::finish_card(
                choices,
                card,
                poster,
                &id,
                label,
                e.owned
                    .as_ref()
                    .and_then(|(i, m)| self.library.watch_progress(*i, m)),
            )
        };
        if let Some(accent) = self.showdown_card_accent(pos, t) {
            card = card.glow_accent(accent);
        }
        if let Some((focus, _)) = d.focus.get(&pos) {
            card = card.track_focus(focus);
        }
        if !e.item.person
            && let Some(label) = badge(e)
        {
            card = card.top_left_badge(crate::availability::badge(&label));
        }
        div().child(
            div()
                .id(format!("hover-{id}"))
                .debug_selector(move || format!("poster-{}-{}", pos.0, pos.1))
                .on_hover(cx.listener(move |v, hovered: &bool, _w, cx| {
                    if v.discovery.showdown.is_some() {
                        v.hover_contender(pos, *hovered, cx);
                    } else {
                        v.hover_discovery(pos, *hovered, cx);
                    }
                }))
                .child(card),
        )
    }

    pub(super) fn discovery_header(
        &self,
        index: usize,
        row: &Shelf,
        title_opacity: f32,
        cx: &Context<Self>,
    ) -> Div {
        let d = &self.discovery;
        let count = row.entries.len();
        let (columns, _) = d.card_layout();
        let start = row.start.min(count.saturating_sub(columns));
        let mut title = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(9.))
            .child(self.shelf_arrows(index, cx))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .opacity(title_opacity)
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(19.))
                    .line_height(px(26.))
                    .child(row.name.clone()),
            );
        if count > columns {
            let mut arrows = div().flex().gap(px(6.));
            for (direction, label, asset, next, disabled) in [
                (
                    "previous",
                    "Previous titles",
                    PREV,
                    start.saturating_sub(columns),
                    start == 0,
                ),
                (
                    "next",
                    "Next titles",
                    NEXT,
                    (start + columns).min(count - columns),
                    start + columns >= count,
                ),
            ] {
                arrows = arrows.child(
                    icon(format!("row-{index}-{direction}"), label, asset)
                        .small(true)
                        .disabled(disabled)
                        .on_click(cx.listener(move |v, _, w, cx| {
                            v.roll_shelf_to(index, next, true, w, cx);
                        })),
                );
            }
            title = title.child(arrows);
        }
        title
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn discovery_strip(
        &self,
        index: usize,
        row: &Shelf,
        visual_pos: f32,
        h_nudge: f32,
        show_edge_fades: bool,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> Div {
        let d = &self.discovery;
        let inset = d.deck_inset();
        let count = row.entries.len();
        if d.loading.contains(&index) {
            return div().w_full().px(px(inset)).child(browse::loading_bar(
                format!("fetch-row-{index}"),
                "Loading titles",
                t,
            ));
        }
        if count == 0 {
            if let Some(note) = &row.note {
                return div()
                    .w_full()
                    .px(px(inset))
                    .text_color(t.text_secondary)
                    .text_size(px(13.))
                    .child(note.clone());
            }
            return div()
                .w_full()
                .px(px(inset))
                .text_size(px(13.))
                .text_color(t.text_secondary)
                .child("No titles available.");
        }
        let (columns, width) = d.card_layout();
        let stride = width + deck::CARD_GAP;
        let card_h = card_height(width);
        let max_start = count.saturating_sub(columns);
        let pos = visual_pos.clamp(0., max_start as f32);
        let origin_x = d.shelf_strip_origin(pos, count, row.more) + h_nudge;

        // Mount only cards overlapping the viewport plus 1 neighbor on each side
        // so peeking edges are always present and roll smoothly across the canvas.
        let lo = ((-origin_x / stride).floor() as isize - 1).clamp(0, count as isize - 1) as usize;
        let hi = (((d.width - origin_x) / stride).ceil() as isize + 1)
            .clamp(lo as isize, count as isize - 1) as usize;
        let slice_left = origin_x + lo as f32 * stride;

        let choices = self.preferences.snapshot();
        let cards = div()
            .absolute()
            .top_0()
            .left(px(slice_left))
            .flex()
            .gap(px(deck::CARD_GAP))
            .children(row.entries[lo..=hi].iter().enumerate().map(|(offset, e)| {
                self.discovery_card((index, lo + offset), e, width, &choices, t, cx)
            }));

        let mut track = div().relative().w_full().h(px(card_h)).child(cards);
        if show_edge_fades && count > columns {
            let fade_w = (d.deck_peek() + 18.).max(26.);
            if pos > 0.01 {
                track = track.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(px(fade_w))
                        .bg(gpui::linear_gradient(
                            90.,
                            gpui::linear_color_stop(gpui::black().opacity(0.62), 0.0),
                            gpui::linear_color_stop(gpui::black().opacity(0.0), 1.0),
                        )),
                );
            }
            if pos < max_start as f32 - 0.01 {
                track = track.child(
                    div()
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .right_0()
                        .w(px(fade_w))
                        .bg(gpui::linear_gradient(
                            270.,
                            gpui::linear_color_stop(gpui::black().opacity(0.62), 0.0),
                            gpui::linear_color_stop(gpui::black().opacity(0.0), 1.0),
                        )),
                );
            }
        }
        if let Some(note) = &row.note {
            return div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(
                    div()
                        .w_full()
                        .px(px(inset))
                        .text_color(t.text_secondary)
                        .text_size(px(13.))
                        .child(note.clone()),
                )
                .child(track);
        }
        track
    }
    pub fn discovery_body(&self, t: &HikTheme, w: &Window, cx: &Context<Self>) -> Div {
        let d = &self.discovery;
        let mut body = div()
            .flex()
            .flex_col()
            .w_full()
            .gap(px(14.))
            .text_color(t.text_primary);
        if self.catalog.current().is_none() {
            return body.child(HikEmptyState::new("discovery-setup","Connect Seerr for Discovery")
                .description("Choose a Seerr account in Settings to explore movies and shows beyond your library."))
                .child(Page::row().child(HikButton::new("connect-discovery","Open Settings")
                    .variant(ButtonVariant::PrimaryCta).on_click(cx.listener(|v,_,w,cx|{
                        v.connection_settings(w,cx);
                    }))));
        }
        if self.reel.active() {
            return self.reel_panel(t, w, cx);
        }
        if let Some(game) = &d.showdown {
            return self.browse_frame(self.showdown_body(game, t, w, cx), None, t, w, cx);
        }
        if d.grid() {
            body = body.children(self.warning(cx));
            let row_index = d.active_grid_row();
            if let Some(row) = d.rows.get(row_index) {
                body = body.child(self.discovery_results(row_index, row, t, cx));
            }
            self.browse_frame(body, Some(&d.scroll), t, w, cx)
        } else {
            self.browse_frame(self.discovery_deck(t, w, cx), None, t, w, cx)
        }
    }

    pub fn discovery_screen(
        &self,
        t: &HikTheme,
        w: &Window,
        cx: &Context<Self>,
    ) -> ShellContent<'static> {
        let content = ShellContent::new(self.discovery_body(t, w, cx));
        content.sidebar(self.discovery_sidebar(t, cx))
    }
    pub(crate) fn discovery_sidebar(&self, t: &HikTheme, cx: &Context<Self>) -> Div {
        let d = &self.discovery;
        let Some((pos, e)) = d.focused.and_then(|p| d.entry(p).map(|e| (p, e))) else {
            return self.sidebar(t, cx).track_focus(&self.rail_presence);
        };
        let c = &e.item.credit;
        let movie = e.owned.as_ref().map(|(_, m)| m.as_ref());
        let layout = hik_gpui::layout::ShellLayout::for_theme(t.id);
        let width = (layout.sidebar - if layout.glass { 24. } else { 19. }).max(140.);
        let preview = crate::library::rail::Preview {
            poster: d.sidebar_artwork(e),
            title: &c.title,
            date: if e.item.person { "" } else { &c.date },
            runtime: if e.item.person {
                c.role.as_str()
            } else {
                movie.map_or("", |m| m.runtime.as_str())
            },
            media_tag: Some(if e.item.person {
                "ACTOR"
            } else if c.tv {
                "TV"
            } else {
                "MOVIE"
            }),
            score: (!e.item.person)
                .then(|| self.rating_badge(d.rating_id(), movie, c.score))
                .flatten(),
            status: (!e.item.person).then(|| badge(e)).flatten(),
            action: self.discovery_action(pos, e, "discovery-action", cx),
            synopsis: &c.overview,
            width,
        }
        .render(t);
        let rail = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .track_focus(&self.rail_presence)
            .child(preview);
        self.with_continuing(rail, t, cx)
    }
}

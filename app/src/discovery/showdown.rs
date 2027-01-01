//! A local tournament over the current Discovery result set.
//! Full-frame experience combining:
//! 1. Cinema Trophy dealer-fan contender intro (non-overlapping posters, skippable)
//! 2. Poster-lit Matchup stage with per-poster average-color glow and subtle Editorial VS
//! 3. Editorial Gallery winner stage (randomly placed hanging gold crown, full-frame
//!    gold-foil confetti, receding monochrome defeated stacks, click-through poster)
use super::*;
use bracket::{Bracket, ShowdownScope};
use gpui::{
    BoxShadow, Div, Hsla, KeyDownEvent, ObjectFit, canvas, linear_color_stop, linear_gradient,
    point,
};
use std::time::Instant;

mod fx;

const UNDO: &[u8] = include_bytes!("../../../artwork/phosphor/arrow-counter-clockwise.svg");
const NEW: &[u8] = include_bytes!("../../../artwork/phosphor/arrow-clockwise.svg");
const BACK: &[u8] = include_bytes!("../../../artwork/phosphor/arrow-left.svg");

#[derive(Clone, Copy)]
struct IntroAnim {
    started_at: Instant,
}

#[derive(Clone)]
struct Celebration {
    crown: fx::CrownPose,
    pieces: Arc<Vec<fx::FoilPiece>>,
    started_at: Instant,
}

pub(super) struct Showdown {
    bracket: Option<Bracket>,
    scope: ShowdownScope,
    previous: Option<Position>,
    intro: Option<IntroAnim>,
    hovered_side: Option<usize>,
    celebration: Option<Celebration>,
    monochrome: HashMap<Art, Arc<gpui::RenderImage>>,
    monochrome_pending: HashSet<Art>,
    monochrome_gen: u64,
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

    /// All bracket positions whose poster should stay decoded during the Showdown,
    /// with active matchup/winner prioritized first so they appear instantly.
    pub(super) fn artwork_positions(&self) -> Vec<Position> {
        let Some(game) = &self.bracket else {
            return Vec::new();
        };
        let mut out = self.visible();
        for &pos in game.contenders() {
            if !out.contains(&pos) {
                out.push(pos);
            }
        }
        out
    }

    pub(super) fn intro_active(&self, reduced_motion: bool) -> bool {
        !reduced_motion
            && self
                .intro
                .is_some_and(|i| i.started_at.elapsed().as_secs_f32() < fx::INTRO_DURATION)
    }

    pub(super) fn bracket_side(&self, pos: Position) -> Option<usize> {
        let [left, right] = self.bracket.as_ref()?.pair()?;
        if pos == left {
            Some(0)
        } else if pos == right {
            Some(1)
        } else {
            None
        }
    }

    pub(super) fn is_winner(&self, pos: Position) -> bool {
        self.bracket
            .as_ref()
            .and_then(Bracket::winner)
            .is_some_and(|w| w == pos)
    }

    #[cfg(test)]
    pub(super) fn crown_t(&self) -> Option<f32> {
        self.celebration.as_ref().map(|c| c.crown.t)
    }

    #[cfg(test)]
    pub(super) fn defeated_count(&self) -> usize {
        self.bracket.as_ref().map_or(0, |b| b.defeated().len())
    }

    pub(super) fn release_cache(&mut self, cx: &mut App) {
        for (_, img) in self.monochrome.drain() {
            cx.drop_image(img, None);
        }
        self.monochrome_pending.clear();
        self.monochrome_gen = self.monochrome_gen.wrapping_add(1);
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
        if let Some(mut old) = self.discovery.showdown.take() {
            old.release_cache(cx);
        }
        let previous = self.discovery.focused;
        self.discovery.showdown = Some(Showdown {
            bracket: None,
            scope: ShowdownScope::All,
            previous,
            intro: None,
            hovered_side: None,
            celebration: None,
            monochrome: HashMap::new(),
            monochrome_pending: HashSet::new(),
            monochrome_gen: 0,
        });
        self.deal_showdown(ShowdownScope::All, w, cx);
    }

    fn deal_showdown(&mut self, scope: ShowdownScope, w: &mut Window, cx: &mut Context<Self>) {
        let reduced = HikUiState::snapshot(cx).reduced_motion;
        let pool = {
            let d = &self.discovery;
            bracket::pool_for_scope(&d.rows, &d.applied, scope, &self.watchlist)
        };
        let Some(game) = &mut self.discovery.showdown else {
            return;
        };
        game.release_cache(cx);
        game.scope = scope;
        game.hovered_side = None;
        game.celebration = None;
        game.bracket = Bracket::new(pool, 8);
        game.intro = (game.bracket.is_some() && !reduced).then(|| IntroAnim {
            started_at: Instant::now(),
        });
        self.refresh_match(w, cx);
    }

    fn skip_showdown_intro(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(game) = &mut self.discovery.showdown
            && game.intro.take().is_some()
        {
            w.focus(&self.shell.focus_handle(cx), cx);
            cx.notify();
        }
    }

    fn finish_elapsed_showdown_intro(&mut self) {
        if let Some(game) = &mut self.discovery.showdown
            && game
                .intro
                .is_some_and(|i| i.started_at.elapsed().as_secs_f32() >= fx::INTRO_DURATION)
        {
            game.intro = None;
        }
    }

    fn refresh_match(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(game) = &mut self.discovery.showdown else {
            return;
        };
        game.hovered_side = None;
        let has_winner = game.bracket.as_ref().and_then(Bracket::winner).is_some();
        if has_winner {
            if game.celebration.is_none() {
                game.celebration = Some(Celebration {
                    crown: fx::crown_pose(fx::roll_crown_t()),
                    pieces: Arc::new(fx::build_confetti_pieces(fx::roll_confetti_seed())),
                    started_at: Instant::now(),
                });
            }
        } else {
            game.celebration = None;
        }
        let focused = game.visible().first().copied().or(game.previous);
        self.discovery.focused = focused;
        w.focus(&self.shell.focus_handle(cx), cx);
        self.discovery_art(cx);
        if has_winner {
            self.ensure_defeated_monochrome(cx);
        }
        cx.notify();
    }

    pub(super) fn ensure_defeated_monochrome(&mut self, cx: &mut Context<Self>) {
        let Some(game) = &mut self.discovery.showdown else {
            return;
        };
        let Some(bracket) = &game.bracket else {
            return;
        };
        if bracket.winner().is_none() {
            return;
        }
        let defeated: Vec<Position> = bracket.defeated().iter().rev().take(6).copied().collect();
        let generation = game.monochrome_gen;
        let mut to_convert: Vec<(Art, artwork::Artwork)> = Vec::new();
        for pos in defeated {
            let Some(art) = self.discovery.entry(pos).and_then(Entry::poster) else {
                continue;
            };
            let Some(decoded) = self.discovery.images.get(&art).cloned() else {
                continue;
            };
            let Some(game) = &mut self.discovery.showdown else {
                return;
            };
            if !game.monochrome.contains_key(&art) && game.monochrome_pending.insert(art.clone()) {
                to_convert.push((art, decoded));
            }
        }
        if to_convert.is_empty() {
            return;
        }
        let executor = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let converted: Vec<(Art, Arc<gpui::RenderImage>)> = executor
                .spawn(async move {
                    to_convert
                        .into_iter()
                        .filter_map(|(art, decoded)| decoded.monochrome().map(|img| (art, img)))
                        .collect()
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                if let Some(game) = &mut v.discovery.showdown
                    && game.monochrome_gen == generation
                {
                    let mut inserted = false;
                    for (art, img) in converted {
                        game.monochrome_pending.remove(&art);
                        if let Some(old) = game.monochrome.insert(art, img) {
                            cx.drop_image(old, None);
                        }
                        inserted = true;
                    }
                    if inserted {
                        cx.notify();
                    }
                } else {
                    for (_, img) in converted {
                        cx.drop_image(img, None);
                    }
                }
            });
        })
        .detach();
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

    pub(super) fn hover_contender(&mut self, pos: Position, hovered: bool, cx: &mut Context<Self>) {
        let Some(game) = &mut self.discovery.showdown else {
            return;
        };
        let side = game.bracket_side(pos);
        if hovered {
            if let Some(s) = side {
                game.hovered_side = Some(s);
            }
            if game.visible().contains(&pos) {
                self.discovery.focused = Some(pos);
            }
            cx.notify();
        } else if side.is_some() && game.hovered_side == side {
            game.hovered_side = None;
            cx.notify();
        }
    }

    pub(crate) fn leave_showdown(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(mut game) = self.discovery.showdown.take() {
            game.release_cache(cx);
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
            game.intro = None;
            if bracket.winner() != Some(pos) {
                if bracket.pair().is_some_and(|pair| pair.contains(&pos)) {
                    bracket.pick(pos);
                    self.refresh_match(w, cx);
                }
                return;
            }
            self.open_discovery_entry(pos, false, w, cx);
            return;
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
        let reduced = HikUiState::snapshot(cx).reduced_motion;
        if !self.reel.active()
            && self
                .discovery
                .showdown
                .as_ref()
                .is_some_and(|g| g.intro_active(reduced))
        {
            if matches!(key.key.as_str(), "escape" | "space" | "enter" | "1" | "2")
                && !key.modifiers.modified()
            {
                self.skip_showdown_intro(w, cx);
                cx.stop_propagation();
            }
            return;
        }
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
                "enter" | "space" if !key.modifiers.modified() => {
                    let Some(winner) = game.winner() else {
                        return;
                    };
                    self.select_discovery_card(winner, w, cx);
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

    fn showdown_frame_metrics(&self, t: &HikTheme) -> (f32, f32, f32, f32) {
        let d = &self.discovery;
        let layout = hik_gpui::layout::ShellLayout::for_theme(t.id);
        let compact = self.shell.is_compact();
        let covered = if layout.glass && !compact {
            layout.toolbar
        } else {
            0.
        };
        let toolbar_h = (if d.width < 555. { 81. } else { 36. }) + if compact { 10. } else { 29. };
        let top_pad = covered + toolbar_h + 6.;
        let avail_h = (d.height - toolbar_h - 24.).max(260.);
        let radius = artwork::canvas_inner_radius(t, compact);
        (top_pad, avail_h, d.width.max(320.), radius)
    }

    pub(super) fn showdown_body(
        &self,
        game: &Showdown,
        t: &HikTheme,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let (top_pad, avail_h, stage_w, radius) = self.showdown_frame_metrics(t);
        let root = div()
            .absolute()
            .inset_0()
            .debug_selector(|| "showdown-stage".into())
            .overflow_hidden()
            .rounded(px(radius))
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
            return root.child(
                div()
                    .size_full()
                    .pt(px(top_pad))
                    .pb(px(24.))
                    .px(px(24.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(14.))
                    .child(
                        HikEmptyState::new("showdown-empty", "Two movies needed").description(hint),
                    )
                    .child(
                        HikButton::new("showdown-return", "Back to Discovery")
                            .on_click(cx.listener(|v, _, w, cx| v.leave_showdown(w, cx))),
                    ),
            );
        };

        let reduced = HikUiState::snapshot(cx).reduced_motion;
        if !reduced && let Some(intro) = game.intro {
            let elapsed = intro.started_at.elapsed().as_secs_f32();
            if elapsed < fx::INTRO_DURATION {
                let owner = cx.weak_entity();
                w.on_next_frame(move |_, cx| {
                    let _ = owner.update(cx, |v, cx| {
                        v.finish_elapsed_showdown_intro();
                        cx.notify();
                    });
                });
                return self.render_showdown_intro(
                    root, bracket, elapsed, stage_w, avail_h, top_pad, t, cx,
                );
            }
            let owner = cx.weak_entity();
            w.on_next_frame(move |_, cx| {
                let _ = owner.update(cx, |v, _| v.finish_elapsed_showdown_intro());
            });
        }

        if let Some(winner) = bracket.winner() {
            self.render_showdown_winner(
                root, game, bracket, winner, stage_w, avail_h, top_pad, reduced, t, cx,
            )
        } else {
            self.render_showdown_matchup(root, game, bracket, stage_w, avail_h, top_pad, t, cx)
        }
    }

    /// Stage 1: Full-frame Cinema Trophy dealer-fan contender lineup with non-overlapping 2:3 posters.
    #[allow(clippy::too_many_arguments)]
    fn render_showdown_intro(
        &self,
        root: Div,
        bracket: &Bracket,
        elapsed: f32,
        stage_w: f32,
        avail_h: f32,
        top_pad: f32,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> Div {
        let d = &self.discovery;
        let light = t.id.is_light();
        let contenders = bracket.contenders();
        let count = contenders.len();
        let phase2 = elapsed > fx::INTRO_PHASE1_END;

        let pad_x = if stage_w < 610. { 16. } else { 32. };
        let track_w = (stage_w - 2. * pad_x).max(280.);
        let gap = if track_w < 540. { 6. } else { 12. };
        let footer_h = 24.;
        let max_w_fit = ((track_w - gap * count.saturating_sub(1) as f32) / count as f32).floor();
        let max_w_h = ((avail_h - 155. - footer_h) / 1.5).floor();
        let card_w = max_w_fit.min(max_w_h).clamp(44., 138.).floor();
        let base_h = (card_w * 1.5).round() + footer_h;
        let track_h = (base_h * 1.14 + 34.).max(170.);

        let first_title = contenders
            .first()
            .and_then(|&p| d.entry(p))
            .map_or("Contender 1", |e| e.item.credit.title.as_str());
        let second_title = contenders
            .get(1)
            .and_then(|&p| d.entry(p))
            .map_or("Contender 2", |e| e.item.credit.title.as_str());

        let heading = if phase2 {
            "Round 1 ready"
        } else {
            "Dealing tonight's bracket"
        };
        let subtitle = if phase2 {
            format!("{first_title} vs {second_title}")
        } else {
            format!("{count} contenders entering the showdown")
        };

        let mut indexed: Vec<(usize, fx::IntroCardPose)> = (0..count)
            .map(|i| {
                (
                    i,
                    fx::intro_card_pose(i, count, elapsed, track_w, track_h, card_w, footer_h, gap),
                )
            })
            .collect();
        indexed.sort_by_key(|&(i, pose)| (pose.z_rank, i));

        let mut track = div().relative().w(px(track_w)).h(px(track_h));
        for (i, pose) in indexed {
            let Some(entry) = d.entry(contenders[i]) else {
                continue;
            };
            let artwork = d.artwork(entry.poster());
            let poster = artwork.map(|a| a.image.clone());
            let poster_accent = artwork.and_then(|a| a.accent);
            let is_opening = i < 2;
            let glow_alpha = if is_opening {
                if light { 0.24 } else { 0.30 }
            } else if light {
                0.10
            } else {
                0.14
            };
            let mut shadows = vec![BoxShadow {
                color: gpui::black().opacity(if light { 0.18 } else { 0.46 }),
                offset: point(px(0.), px(10.)),
                blur_radius: px(20.),
                spread_radius: px(0.),
                inset: false,
            }];
            if let Some(accent) = poster_accent {
                shadows.push(BoxShadow {
                    color: accent.opacity(glow_alpha),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(if is_opening { 22. } else { 14. }),
                    spread_radius: px(0.),
                    inset: false,
                });
            }
            let poster_box = div()
                .relative()
                .w(px(pose.width))
                .h(px(pose.poster_h))
                .rounded(px(9.))
                .overflow_hidden()
                .bg(t.bg_well)
                .shadow(shadows)
                .child(match poster {
                    Some(image) => div().size_full().child(
                        img(image)
                            .size_full()
                            .rounded(px(9.))
                            .object_fit(ObjectFit::Cover),
                    ),
                    None => div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(logo::mark(26.)),
                })
                .child(
                    div()
                        .absolute()
                        .top(px(6.))
                        .left(px(6.))
                        .px(px(5.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(gpui::rgba(0x0a0b10c8))
                        .border_1()
                        .border_color(gpui::white().opacity(0.16))
                        .text_size(px(9.))
                        .font_weight(FontWeight::BOLD)
                        .text_color(gpui::white().opacity(0.92))
                        .child(format!("#{}", i + 1)),
                );

            let card = div()
                .debug_selector(move || format!("showdown-intro-card-{i}"))
                .absolute()
                .left(px(pose.left))
                .top(px(pose.top))
                .w(px(pose.width))
                .h(px(pose.height))
                .opacity(pose.opacity)
                .flex()
                .flex_col()
                .child(poster_box)
                .child(
                    div()
                        .w_full()
                        .pt(px(5.))
                        .px(px(2.))
                        .text_size(px(10.5))
                        .line_height(px(14.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary.opacity(0.88))
                        .truncate()
                        .child(entry.item.credit.title.clone()),
                );
            track = track.child(card);
        }

        root.child(
            canvas(
                |_, _, _| (),
                move |bounds, _, w, _| {
                    fx::paint_cinema_backdrop(bounds, light, w);
                },
            )
            .absolute()
            .inset_0(),
        )
        .child(
            div()
                .id("showdown-intro")
                .debug_selector(|| "showdown-intro".into())
                .relative()
                .size_full()
                .pt(px(top_pad))
                .pb(px(20.))
                .px(px(pad_x))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(16.))
                .cursor_pointer()
                .on_click(cx.listener(|v, _, w, cx| v.skip_showdown_intro(w, cx)))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(3.))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(t.accent_warn)
                                .child(format!("{count} CONTENDERS ENTER THE BRACKET")),
                        )
                        .child(
                            div()
                                .text_size(px(22.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(t.text_primary)
                                .child(heading),
                        )
                        .child(
                            div()
                                .id("showdown-progress")
                                .role(gpui::Role::Status)
                                .text_size(px(12.5))
                                .text_color(t.text_secondary)
                                .child(subtitle),
                        ),
                )
                .child(track)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .text_size(px(11.5))
                        .text_color(t.text_secondary)
                        .child(div().size(px(6.)).rounded_full().bg(t.accent_warn))
                        .child("Click anywhere or press Space to skip"),
                ),
        )
    }

    /// Stage 2: Full-frame matchup with per-poster average-color ambient glow,
    /// subtle Editorial VS divider, and direct poster click selection (no Choose buttons).
    #[allow(clippy::too_many_arguments)]
    fn render_showdown_matchup(
        &self,
        root: Div,
        game: &Showdown,
        bracket: &Bracket,
        stage_w: f32,
        avail_h: f32,
        top_pad: f32,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> Div {
        let d = &self.discovery;
        let light = t.id.is_light();
        let hovered_side = game.hovered_side;
        let left_count = bracket.remaining() + 1;
        let completed = bracket.completed();
        let total = bracket.total();
        let eyebrow = format!(
            "{}  ·  MATCH {} OF {}",
            bracket.round_label(),
            (completed + 1).min(total),
            total
        );
        let title = if left_count == 2 {
            "Final showdown"
        } else {
            "Which would you watch?"
        };
        let progress_label = format!(
            "Match {} of {} · {} of {} movies remaining",
            (completed + 1).min(total),
            total,
            left_count,
            total + 1
        );

        let mut pips = div()
            .id("showdown-progress")
            .role(gpui::Role::Status)
            .aria_label(progress_label)
            .flex()
            .items_center()
            .gap(px(5.))
            .pt(px(2.));
        for idx in 0..total {
            let (pip_w, pip_bg) = if idx < completed {
                (
                    18.,
                    t.text_secondary.opacity(if light { 0.50 } else { 0.55 }),
                )
            } else if idx == completed {
                (26., t.accent_warn)
            } else {
                (
                    18.,
                    t.border_strong.opacity(if light { 0.34 } else { 0.36 }),
                )
            };
            pips = pips.child(div().w(px(pip_w)).h(px(4.)).rounded_full().bg(pip_bg));
        }

        let pad_x = if stage_w < 540. { 16. } else { 32. };
        let vs_w = if stage_w < 540. { 50. } else { 72. };
        let pair_gap = if stage_w < 540. { 12. } else { 28. };
        let max_w_by_width = ((stage_w - 2. * pad_x - vs_w - 2. * pair_gap) / 2.).floor();
        let max_w_by_height = ((avail_h - 150. - ui::CARD_FOOTER_HEIGHT) / 1.5).floor();
        let width = max_w_by_width
            .min(max_w_by_height)
            .clamp(112., 268.)
            .floor();
        let card_h = ui::card_height(width);

        let ring_bg = if light {
            t.bg_card
        } else {
            hik_gpui::tokens::mix_srgb(t.bg_panel, t.bg_canvas, 0.35)
        };
        let ring_border = if light {
            gpui::black().opacity(0.18)
        } else {
            gpui::white().opacity(0.22)
        };
        let ring_ink = t.text_primary.opacity(0.88);

        let mut pair = div()
            .flex()
            .items_center()
            .justify_center()
            .gap(px(pair_gap));
        let visible = game.visible();
        let choices = self.preferences.snapshot();
        for (i, pos) in visible.into_iter().enumerate() {
            let Some(entry) = d.entry(pos) else {
                continue;
            };
            if i == 1 {
                pair = pair.child(
                    div()
                        .w(px(vs_w))
                        .h(px(card_h))
                        .pb(px(ui::CARD_FOOTER_HEIGHT))
                        .flex_none()
                        .child(
                            canvas(
                                |_, _, _| (),
                                move |bounds, _, w, cx| {
                                    fx::paint_editorial_vs(
                                        bounds,
                                        ring_bg,
                                        ring_border,
                                        ring_ink,
                                        light,
                                        w,
                                        cx,
                                    );
                                },
                            )
                            .size_full(),
                        ),
                );
            }

            let is_left = i == 0;
            let dimmed = hovered_side.is_some_and(|side| side != i);
            let highlighted = hovered_side == Some(i);
            let selector = if is_left {
                "showdown-first"
            } else {
                "showdown-second"
            };
            let poster_accent = d
                .artwork(entry.poster())
                .and_then(|a| a.accent)
                .unwrap_or(t.slider_accent);
            let glow_alpha = if highlighted {
                if light { 0.24 } else { 0.34 }
            } else if dimmed {
                if light { 0.08 } else { 0.11 }
            } else if light {
                0.15
            } else {
                0.23
            };
            let glow_spread = 54.0_f32;

            pair = pair.child(
                div()
                    .relative()
                    .w(px(width))
                    .debug_selector(move || selector.to_string())
                    .opacity(if dimmed { 0.74 } else { 1.0 })
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, w, _| {
                                let bw = f32::from(bounds.size.width);
                                let bh = f32::from(bounds.size.height);
                                if bw <= 1. || bh <= 1. {
                                    return;
                                }
                                fx::paint_radial_glow(
                                    w,
                                    bounds.center(),
                                    bw * 0.50,
                                    bh * 0.50,
                                    poster_accent,
                                    glow_alpha,
                                    8,
                                );
                            },
                        )
                        .absolute()
                        .left(px(-glow_spread))
                        .right(px(-glow_spread))
                        .top(px(-glow_spread))
                        .bottom(px(-glow_spread)),
                    )
                    .child(
                        div()
                            .relative()
                            .w(px(width))
                            .child(self.discovery_card(pos, entry, width, &choices, t, cx)),
                    ),
            );
        }

        root.child(
            div()
                .relative()
                .size_full()
                .pt(px(top_pad))
                .pb(px(18.))
                .px(px(pad_x))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(16.))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(3.))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .font_weight(FontWeight::BOLD)
                                .text_color(t.accent_warn)
                                .child(eyebrow),
                        )
                        .child(
                            div()
                                .text_size(px(22.))
                                .font_weight(FontWeight::BOLD)
                                .text_color(t.text_primary)
                                .child(title),
                        )
                        .child(pips)
                        .child(
                            div()
                                .pt(px(1.))
                                .text_size(px(11.5))
                                .text_color(t.text_secondary)
                                .child(format!("{left_count} of {} movies remaining", total + 1)),
                        ),
                )
                .child(pair)
                .child(
                    div()
                        .text_size(px(11.5))
                        .text_color(t.text_secondary.opacity(0.75))
                        .child("Click a poster or press 1 / 2 to choose"),
                ),
        )
    }

    /// Stage 3: Full-frame Editorial Gallery winner celebration with monochrome defeated stacks,
    /// randomly placed hanging crown, full-frame gold-foil confetti, and click-through poster.
    #[allow(clippy::too_many_arguments)]
    fn render_showdown_winner(
        &self,
        root: Div,
        game: &Showdown,
        bracket: &Bracket,
        winner_pos: Position,
        stage_w: f32,
        avail_h: f32,
        top_pad: f32,
        reduced: bool,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> Div {
        let d = &self.discovery;
        let light = t.id.is_light();
        let Some(winner_entry) = d.entry(winner_pos) else {
            return root;
        };
        let winner_accent = d.artwork(winner_entry.poster()).and_then(|a| a.accent);
        let beaten_total = bracket.total();
        let noun = if beaten_total == 1 { "movie" } else { "movies" };
        let sub = format!("Defeated {beaten_total} {noun} · Click the poster to open details");

        let pad_x = if stage_w < 540. { 16. } else { 28. };
        let gallery_w = (stage_w - 2. * pad_x).max(288.);
        let champ_w = ((gallery_w * 0.40).min((avail_h - 148. - ui::CARD_FOOTER_HEIGHT) / 1.5))
            .clamp(138., 246.)
            .floor();
        let champ_h = ui::card_height(champ_w);
        let crown_headroom = 46.;
        let card_left = ((gallery_w - champ_w) * 0.5).floor();
        let card_top = crown_headroom;
        let gallery_h = crown_headroom + champ_h + 26.;

        // Split up to 6 most-recently-beaten contenders across left and right stacks (inner -> outer).
        let mut left_stack: Vec<Position> = Vec::with_capacity(3);
        let mut right_stack: Vec<Position> = Vec::with_capacity(3);
        for (idx, &pos) in bracket.defeated().iter().rev().take(6).enumerate() {
            if idx % 2 == 0 {
                left_stack.push(pos);
            } else {
                right_stack.push(pos);
            }
        }

        const SCALES: [f32; 3] = [0.84, 0.72, 0.61];
        const OPACITIES_DARK: [f32; 3] = [0.46, 0.28, 0.15];
        const OPACITIES_LIGHT: [f32; 3] = [0.44, 0.27, 0.15];
        const BASE_DX_MULT: [f32; 3] = [0.60, 0.96, 1.28];
        const Y_DROPS: [f32; 3] = [10., 20., 28.];

        let opacities = if light {
            OPACITIES_LIGHT
        } else {
            OPACITIES_DARK
        };
        let outer_half = (champ_w * SCALES[2]) * 0.5;
        let avail_half = (gallery_w * 0.5 - outer_half - 6.).max(champ_w * 0.38);
        let spread = (avail_half / (champ_w * BASE_DX_MULT[2])).clamp(0.46, 1.0);

        let mut gallery = div().relative().w(px(gallery_w)).h(px(gallery_h));

        for tier in (0..3).rev() {
            let d_w = (champ_w * SCALES[tier]).round();
            let d_h = (champ_h * SCALES[tier]).round();
            let dx = (champ_w * BASE_DX_MULT[tier] * spread).round();
            let top = (card_top + (champ_h - d_h) * 0.5 + Y_DROPS[tier]).min(gallery_h - d_h - 4.);
            let opacity = opacities[tier];

            for (side_idx, stack) in [(&left_stack, -1.0_f32), (&right_stack, 1.0_f32)] {
                let Some(&pos) = side_idx.get(tier) else {
                    continue;
                };
                let Some(entry) = d.entry(pos) else {
                    continue;
                };
                let side_name = if stack < 0. { "left" } else { "right" };
                let left = (gallery_w * 0.5 + stack * dx - d_w * 0.5).round();
                let art_key = entry.poster();
                let mono_image = art_key
                    .as_ref()
                    .and_then(|k| game.monochrome.get(k).cloned())
                    .or_else(|| d.image(art_key));

                let art_el = match mono_image {
                    Some(image) => div().absolute().inset_0().child(
                        img(image)
                            .size_full()
                            .rounded(px(10.))
                            .object_fit(ObjectFit::Cover),
                    ),
                    None => div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .bg(t.bg_well)
                        .child(logo::mark(28.)),
                };

                // Purely decorative, non-interactive defeated card.
                let defeated_card = div()
                    .debug_selector(move || format!("showdown-defeated-{side_name}-{tier}"))
                    .absolute()
                    .left(px(left))
                    .top(px(top))
                    .w(px(d_w))
                    .h(px(d_h))
                    .rounded(px(10.))
                    .overflow_hidden()
                    .opacity(opacity)
                    .bg(t.bg_well)
                    .border_1()
                    .border_color(if light {
                        gpui::black().opacity(0.14)
                    } else {
                        gpui::white().opacity(0.14)
                    })
                    .shadow(vec![BoxShadow {
                        color: gpui::black().opacity(if light { 0.16 } else { 0.44 }),
                        offset: point(px(0.), px(12.)),
                        blur_radius: px(24.),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                    .child(art_el)
                    .child(
                        div()
                            .absolute()
                            .left_0()
                            .right_0()
                            .bottom_0()
                            .pt(px(20.))
                            .pb(px(6.))
                            .px(px(8.))
                            .bg(linear_gradient(
                                180.,
                                linear_color_stop(gpui::black().opacity(0.0), 0.0),
                                linear_color_stop(gpui::rgba(0x08090de8), 0.60),
                            ))
                            .text_size(px(9.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(gpui::white().opacity(0.86))
                            .when(stack > 0., |el| el.text_right())
                            .truncate()
                            .child(entry.item.credit.title.clone()),
                    );
                gallery = gallery.child(defeated_card);
            }
        }

        // Front-and-center full-color champion card (clicks directly through to Details).
        let glow_color = winner_accent.unwrap_or(t.accent_warn);
        let champion_glow = div()
            .debug_selector(|| "showdown-winner".into())
            .absolute()
            .left(px(card_left))
            .top(px(card_top))
            .w(px(champ_w))
            .rounded(px(12.))
            .shadow(vec![
                BoxShadow {
                    color: gpui::black().opacity(if light { 0.24 } else { 0.62 }),
                    offset: point(px(0.), px(20.)),
                    blur_radius: px(42.),
                    spread_radius: px(0.),
                    inset: false,
                },
                BoxShadow {
                    color: glow_color.opacity(if light { 0.22 } else { 0.26 }),
                    offset: point(px(0.), px(0.)),
                    blur_radius: px(32.),
                    spread_radius: px(1.),
                    inset: false,
                },
            ])
            .child({
                let choices = self.preferences.snapshot();
                self.discovery_card(winner_pos, winner_entry, champ_w, &choices, t, cx)
            });
        gallery = gallery.child(champion_glow);

        // Hanging gold crown overlay painted on top of the champion card's top edge (click-through).
        if let Some(cel) = &game.celebration {
            let pose = cel.crown;
            let started_at = cel.started_at;
            let crown_scale = (champ_w / 184.).clamp(0.82, 1.24);
            gallery = gallery.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, cx| {
                        let elapsed = started_at.elapsed().as_secs_f32();
                        let pivot = bounds.origin
                            + point(px(card_left + pose.t * champ_w), px(card_top + 2.0));
                        fx::paint_editorial_crown(pivot, crown_scale, pose, elapsed, reduced, w);
                        if !reduced
                            && elapsed < fx::CROWN_DROP_SECS
                            && w.is_visible()
                            && !hik_gpui::backend::system::resident(cx)
                        {
                            w.request_animation_frame();
                        }
                    },
                )
                .absolute()
                .inset_0(),
            );
        }

        let mut frame = root
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, _| {
                        fx::paint_editorial_backdrop(bounds, winner_accent, light, w);
                    },
                )
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .relative()
                    .size_full()
                    .pt(px(top_pad))
                    .pb(px(18.))
                    .px(px(pad_x))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(px(3.))
                            .max_w_full()
                            .child(
                                div()
                                    .text_size(px(10.5))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(t.accent_warn)
                                    .child("SHOWDOWN WINNER"),
                            )
                            .child(
                                div()
                                    .text_size(px(22.))
                                    .font_weight(FontWeight::BOLD)
                                    .text_color(t.text_primary)
                                    .truncate()
                                    .child(winner_entry.item.credit.title.clone()),
                            )
                            .child(
                                div()
                                    .id("showdown-progress")
                                    .role(gpui::Role::Status)
                                    .text_size(px(12.5))
                                    .text_color(t.text_secondary)
                                    .child(sub),
                            ),
                    )
                    .child(gallery),
            );

        // Full-frame editorial gold-foil confetti burst overlay (click-through, auto-stops cleanly).
        if !reduced && let Some(cel) = &game.celebration {
            let pieces = cel.pieces.clone();
            let started_at = cel.started_at;
            frame = frame.child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, cx| {
                        let elapsed = started_at.elapsed().as_secs_f32();
                        let card_top_in_frame =
                            (f32::from(bounds.size.height) * 0.56 - champ_h * 0.50).max(top_pad);
                        let alive = fx::paint_editorial_confetti(
                            bounds,
                            card_top_in_frame,
                            champ_w,
                            champ_h,
                            &pieces,
                            elapsed,
                            light,
                            w,
                        );
                        if alive && w.is_visible() && !hik_gpui::backend::system::resident(cx) {
                            w.request_animation_frame();
                        }
                    },
                )
                .absolute()
                .inset_0(),
            );
        }

        frame
    }

    pub(super) fn showdown_card_accent(&self, pos: Position, t: &HikTheme) -> Option<Hsla> {
        let game = self.discovery.showdown.as_ref()?;
        game.is_winner(pos).then_some(t.accent_warn)
    }
}

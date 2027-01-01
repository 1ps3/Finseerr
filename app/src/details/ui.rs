use super::*;
use gpui::{Div, linear_color_stop, linear_gradient, rgba, white};
use hik_gpui::{layout::ShellLayout, tokens::with_alpha};

const BACK: &[u8] = include_bytes!("../../../artwork/phosphor/arrow-left.svg");
const CLOSE: &[u8] = include_bytes!("../../../artwork/phosphor/x.svg");
const SPIN: &[u8] = include_bytes!("../../../artwork/phosphor/dice-five.svg");
const TRAILER: &[u8] = include_bytes!("../../../artwork/phosphor/video-camera.svg");
const WATCHLIST_ADD: &[u8] = include_bytes!("../../../artwork/phosphor/plus.svg");
const WATCHLIST_SAVED: &[u8] = include_bytes!("../../../artwork/phosphor/check-circle.svg");
const FILTER: &[u8] = include_bytes!("../../../artwork/phosphor/sliders-horizontal.svg");

fn icon_button(
    id: impl Into<gpui::SharedString>,
    label: &'static str,
    data: &'static [u8],
) -> HikButton {
    HikButton::new(id, label)
        .icon(data)
        .tooltip(HikTooltip::new(label))
}

fn heading(title: impl Into<gpui::SharedString>, t: &HikTheme) -> Div {
    div()
        .flex()
        .items_center()
        .gap(px(10.))
        .child(
            div()
                .flex_none()
                .w(px(3.))
                .h(px(17.))
                .rounded_full()
                .bg(with_alpha(
                    t.slider_accent,
                    if t.id.is_light() { 0.80 } else { 0.88 },
                )),
        )
        .child(
            div()
                .text_size(px(21.))
                .line_height(px(28.))
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.into()),
        )
}

fn section_rule(t: &HikTheme) -> Div {
    div().flex_none().w_full().h(px(1.)).bg(linear_gradient(
        90.,
        linear_color_stop(
            with_alpha(t.slider_accent, if t.id.is_light() { 0.30 } else { 0.38 }),
            0.,
        ),
        linear_color_stop(t.border_subtle, 0.34),
    ))
}

fn status_tone(text: &str) -> StatusTone {
    if text.starts_with("In your") || text.starts_with("Available") {
        StatusTone::Ok
    } else if text.starts_with("Partially") || text.starts_with("Couldn") {
        StatusTone::Warn
    } else if text.starts_with("Blocked") || text.starts_with("Declined") {
        StatusTone::Danger
    } else if text.contains("requested")
        || text.starts_with("Requested")
        || text.starts_with("Processing")
        || text.starts_with("Pending")
    {
        StatusTone::Accent
    } else {
        StatusTone::Neutral
    }
}

/// The hero backdrop stays dark in every theme, so its status is always filled.
fn status_pill(id: &'static str, text: String) -> HikStatusPill {
    let tone = status_tone(&text);
    HikStatusPill::new(id, text).tone(tone).prominent(true)
}

/// Seerr states that the Requests page can explain further.
fn is_request_status(text: &str) -> bool {
    text.starts_with("Requested") || text.starts_with("Processing") || text.starts_with("Pending")
}

fn cover_fit(
    bounds: gpui::Bounds<gpui::Pixels>,
    image_width: i32,
    image_height: i32,
    anchor: f32,
) -> Option<gpui::Bounds<gpui::Pixels>> {
    if image_width <= 0 || image_height <= 0 {
        return None;
    }
    let ratio = image_width as f32 / image_height as f32;
    let (width, height) = if bounds.size.width >= bounds.size.height * ratio {
        (bounds.size.width, bounds.size.width / ratio)
    } else {
        (bounds.size.height * ratio, bounds.size.height)
    };
    let origin = bounds.origin
        + gpui::point(
            (bounds.size.width - width) * 0.5,
            (bounds.size.height - height) * anchor,
        );
    Some(gpui::Bounds::new(origin, gpui::size(width, height)))
}

fn profile_portrait(photo: &artwork::Artwork, width: f32, height: f32, t: &HikTheme) -> Div {
    let image = photo.image.clone();
    div()
        .debug_selector(|| "profile-portrait".into())
        .flex_none()
        .w(px(width))
        .h(px(height))
        .rounded(px(12.))
        .bg(t.bg_well)
        .border_1()
        .border_color(t.border)
        .shadow(t.card_shadows())
        .child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, _, w, _| {
                    let size = image.size(0);
                    let Some(fitted) = cover_fit(bounds, size.width.0, size.height.0, 0.24) else {
                        return;
                    };
                    let _ = w.paint_image(
                        bounds,
                        fitted,
                        gpui::Corners::all(px(11.)),
                        image.clone(),
                        0,
                        false,
                    );
                },
            )
            .size_full(),
        )
}
fn muted(text: impl Into<gpui::SharedString>, t: &HikTheme) -> Div {
    div()
        .text_size(px(13.))
        .line_height(px(19.))
        .text_color(t.text_secondary)
        .child(text.into())
}
fn initials(label: &str, t: &HikTheme) -> Div {
    let initials: String = label
        .split_whitespace()
        .filter_map(|x| x.chars().next())
        .take(2)
        .collect();
    div()
        .size_full()
        .rounded(px(10.))
        .bg(t.bg_well)
        .flex()
        .items_center()
        .justify_center()
        .text_color(t.text_secondary)
        .font_weight(FontWeight::MEDIUM)
        .text_size(px(22.))
        .child(initials)
}

impl Scene {
    fn image(&self, source: &Option<Art>) -> Option<&artwork::Artwork> {
        source.as_ref().and_then(|id| self.images.get(id))
    }
}

impl Session {
    fn align_canvas<E: Styled>(&self, el: E, _t: &HikTheme, _cx: &Context<Self>) -> E {
        let compact = self.shell.is_compact();
        let inset = layout::detail_inset(compact, self.discovery.width);
        let top_pad = if compact { 4. } else { inset };
        let (top, right, left) = if compact {
            (top_pad - 6., inset - 16., inset - 16.)
        } else {
            (top_pad - 14., inset - 28., inset - 28.)
        };
        el.mt(px(top)).mr(px(right)).ml(px(left))
    }

    fn details_nav_left(&self, cx: &Context<Self>) -> Div {
        let nested = self.details.pages.len() > 1;
        let discovery = self.browsing_discovery(cx);
        let back_label = if nested {
            "Back"
        } else if discovery {
            "Back to Discovery"
        } else {
            "Back to Library"
        };
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                icon_button("details-back", back_label, BACK)
                    .track_focus(&self.details.back)
                    .on_click(cx.listener(|v, _, w, cx| v.detail_back(w, cx))),
            )
            .when(nested, |el| {
                let home_label = if discovery {
                    "Return to Discovery"
                } else {
                    "Return to Library"
                };
                el.child(
                    icon_button("details-home", home_label, CLOSE)
                        .on_click(cx.listener(|v, _, w, cx| v.back_to_library(w, cx))),
                )
            })
    }

    fn spin_again_button(&self, cx: &Context<Self>) -> Option<HikButton> {
        let nested = self.details.pages.len() > 1;
        let discovery = self.browsing_discovery(cx);
        (!nested && discovery && self.discovery.spun.is_some()).then(|| {
            icon_button("spin-again", "Spin again", SPIN)
                .disabled(self.busy || !self.can_spin_again())
                .on_click(cx.listener(|v, _, w, cx| v.spin(w, cx)))
        })
    }

    fn details_navigation(&self, cx: &Context<Self>) -> Option<Div> {
        let compact = self.shell.is_compact();
        let spin = self.spin_again_button(cx);
        if !compact {
            return None;
        }
        Some(
            div()
                .w_full()
                .min_h(px(32.))
                .flex()
                .items_center()
                .justify_between()
                .child(self.details_nav_left(cx))
                .children(spin),
        )
    }

    fn floating_spin_again(&self, inset: f32, cx: &Context<Self>) -> Option<Div> {
        if self.shell.is_compact() {
            return None;
        }
        let spin = self.spin_again_button(cx)?;
        Some(div().absolute().top(px(19. - inset)).right_0().child(spin))
    }

    fn movie_trailer_button(
        &self,
        scene: &Scene,
        view: &View,
        cx: &Context<Self>,
    ) -> Option<HikButton> {
        if matches!(view.action, Action::Profile) {
            return None;
        }
        let is_tv = match &scene.target {
            Target::Film(_, movie) => movie.is_series(),
            Target::Title(_, tv) => *tv,
            _ => true,
        } || matches!(&view.action, Action::Request(req) if req.tv);
        if is_tv {
            return None;
        }
        let tmdb = scene.rating_id().filter(|&id| id > 0)?;
        let year = match &scene.target {
            Target::Film(_, movie) => movie.year.get(..4).and_then(|y| y.parse::<i32>().ok()),
            _ => None,
        }
        .or_else(|| {
            view.subtitle
                .split(|c: char| !c.is_ascii_digit())
                .find(|part| part.len() == 4)
                .and_then(|y| y.parse::<i32>().ok())
        });
        let title = view.title.clone();
        Some(
            HikButton::new("detail-trailer", "Watch trailer")
                .icon(TRAILER)
                .on_click(cx.listener(move |v, _, w, cx| {
                    v.start_movie_trailer(Some(tmdb), title.clone(), year, w, cx);
                })),
        )
    }

    fn watchlist_button(
        &self,
        scene: &Scene,
        view: &View,
        cx: &Context<Self>,
    ) -> Option<HikButton> {
        if matches!(view.action, Action::Profile) {
            return None;
        }
        let entry = match &scene.target {
            Target::Film(_, movie) => crate::watchlist::WatchlistEntry::from_movie(movie),
            Target::Title(id, tv) => {
                let year = view
                    .subtitle
                    .split_whitespace()
                    .next()
                    .and_then(|s| s.parse::<i32>().ok());
                let poster = match &view.photo {
                    Some(Art::Seerr(path, _)) => Some(path.clone()),
                    _ => None,
                };
                crate::watchlist::WatchlistEntry::from_tmdb(*id, *tv, view.title.clone())
                    .with_meta(year, poster)
            }
            _ => return None,
        };
        let saved = self.watchlist.contains_entry(&entry);
        let label = if saved { "In watchlist" } else { "Watchlist" };
        Some(
            HikButton::new("detail-watchlist", label)
                .icon(if saved {
                    WATCHLIST_SAVED
                } else {
                    WATCHLIST_ADD
                })
                .tooltip(HikTooltip::new(label))
                .when(saved, |b| b.variant(ButtonVariant::Active))
                .on_click(cx.listener(move |v, _, _, cx| {
                    v.toggle_watchlist_entry(entry.clone(), cx);
                })),
        )
    }

    /// Whether `title_action` draws a control that tracks the primary focus.
    pub(super) fn has_primary_control(&self, action: &Action) -> bool {
        match action {
            Action::Play(..) | Action::Request(_) => true,
            Action::Status(text) => is_request_status(text) && !self.catalog.connections.is_empty(),
            Action::Profile => false,
        }
    }

    /// Text status that opens the Requests page. An icon would hide its label.
    fn requests_button(
        &self,
        label: String,
        tooltip: String,
        connection: Option<usize>,
        cx: &Context<Self>,
    ) -> HikButton {
        HikButton::new("detail-status", label)
            .track_focus(&self.details.primary)
            .variant(ButtonVariant::Active)
            .min_width(px(122.))
            .tooltip(HikTooltip::new(tooltip))
            .on_click(cx.listener(move |v, _, w, cx| {
                if let Some(i) = connection {
                    v.activate_seerr(i, w, cx);
                }
                v.open_requests(w, cx);
            }))
    }

    fn title_action(&self, scene: &Scene, view: &View, cx: &Context<Self>) -> Div {
        let row = Page::row().mt(px(5.));
        let trailer = self.movie_trailer_button(scene, view, cx);
        let watchlist = self.watchlist_button(scene, view, cx);
        match &view.action {
            Action::Play(i, movie) => {
                let (i, movie, image) = (*i, movie.clone(), scene.image(&view.photo).cloned());
                let can_resume = movie.resume > 0.;
                let restart_movie = movie.clone();
                let restart_image = image.clone();
                row.child(
                    HikButton::new(
                        "detail-play",
                        if can_resume { "Resume" } else { "Play now" },
                    )
                    .track_focus(&self.details.primary)
                    .variant(ButtonVariant::PrimaryCta)
                    .width(px(122.))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.remember_scene(w, cx);
                        v.play_detail(i, (*movie).clone(), image.clone(), w, cx);
                    })),
                )
                .when(can_resume, |el| {
                    el.child(
                        HikButton::new("detail-restart", "Start from beginning").on_click(
                            cx.listener(move |v, _, w, cx| {
                                v.remember_scene(w, cx);
                                v.play_detail_from_start(
                                    i,
                                    (*restart_movie).clone(),
                                    restart_image.clone(),
                                    w,
                                    cx,
                                );
                            }),
                        ),
                    )
                })
                .children(watchlist)
                .children(trailer)
            }
            Action::Request(request) => {
                let requested = match self.catalog.requested_summary(request) {
                    Some(s) if !request.tv && self.catalog.requested_everywhere(request) => {
                        return row
                            .child(self.requests_button(s.label, s.tooltip, s.first_connection, cx))
                            .children(watchlist)
                            .children(trailer);
                    }
                    requested => requested,
                };
                let request = request.clone();
                row.child(
                    HikButton::new(
                        "detail-request",
                        if request.tv {
                            "Choose seasons"
                        } else {
                            "Request"
                        },
                    )
                    .track_focus(&self.details.primary)
                    .variant(ButtonVariant::PrimaryCta)
                    .width(px(if request.tv { 146. } else { 122. }))
                    .on_click(
                        cx.listener(move |v, _, w, cx| v.review_request(request.clone(), w, cx)),
                    ),
                )
                .children(watchlist)
                .children(trailer)
                .children(requested.map(|s| {
                    HikTooltip::new(s.tooltip).attach(
                        div()
                            .id("detail-status-help")
                            .role(gpui::Role::Group)
                            .aria_label("Request destinations")
                            .min_w_0()
                            .max_w_full()
                            .child(status_pill("detail-status", s.label)),
                    )
                }))
            }
            Action::Status(text) if self.has_primary_control(&view.action) => row
                .child(self.requests_button(text.clone(), "Open Seerr requests".into(), None, cx))
                .children(watchlist)
                .children(trailer),
            Action::Status(text) => row
                .child(status_pill("detail-status", text.clone()))
                .children(watchlist)
                .children(trailer),
            Action::Profile => row,
        }
    }

    fn hero(
        &self,
        scene: &Scene,
        view: &View,
        t: &HikTheme,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let profile = matches!(view.action, Action::Profile);
        let narrow = w.viewport_size().width < px(810.);
        let size = match (narrow, profile) {
            (true, _) => 112.,
            (false, true) => 155.,
            _ => 198.,
        };
        let image = scene.image(&view.photo);
        let foreground = if profile { t.text_primary } else { white() };
        let secondary = if profile {
            t.text_secondary
        } else {
            white().opacity(0.84)
        };
        let mut header = div()
            .relative()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(if narrow { 16. } else { 24. }))
            .pb(px(if profile { 10. } else { 32. }));
        let compact = self.shell.is_compact();
        let inset = layout::detail_inset(compact, self.discovery.width);
        if !profile {
            let background = scene.image(&view.background).map(|p| p.image.clone());
            // Align the hero backdrop to the exact shell canvas origin and size
            // so Details matches Discovery's backdrop framing without overscan jumps.
            let layout = ShellLayout::for_theme(t.id);
            let top_pad = if compact { 4. } else { inset };
            let top_bleed = if compact {
                top_pad
            } else if layout.glass {
                layout.toolbar + top_pad
            } else {
                top_pad
            };
            let poster_top = top_bleed
                + if compact {
                    32. + if narrow { 16. } else { 24. }
                } else {
                    0.
                };
            let viewport = w.viewport_size().height.as_f32();
            let canvas_h = if compact || layout.glass {
                viewport
            } else {
                (viewport - layout.toolbar).max(200.)
            };

            header = header.child(
                div()
                    .absolute()
                    .top(px(-top_bleed))
                    .left(px(-inset))
                    .right(px(-inset))
                    .bottom_0()
                    .min_h(px(canvas_h))
                    .child(
                        artwork::Backdrop::new(
                            rgba(0x171920ff),
                            artwork::canvas_inner_radius(t, compact),
                        )
                        .image(background)
                        .detail_fade(poster_top, t)
                        .render(),
                    ),
            );
        }
        let height = size * if profile { 1.32 } else { 1.5 };
        let poster = match (profile, image) {
            (true, Some(photo)) => profile_portrait(photo, size, height, t),
            (true, None) => div()
                .debug_selector(|| "profile-portrait".into())
                .flex_none()
                .w(px(size))
                .h(px(height))
                .rounded(px(12.))
                .overflow_hidden()
                .border_1()
                .border_color(t.border)
                .shadow(t.card_shadows())
                .child(initials(&view.title, t)),
            (false, Some(photo)) => photo.portrait(size, height, true, t),
            (false, None) => div()
                .flex_none()
                .w(px(size))
                .h(px(height))
                .child(initials(&view.title, t)),
        };
        let name_size = if narrow {
            25.
        } else if profile {
            32.
        } else {
            40.
        };
        let rating = self.ratings.details(scene.rating_id(), &view.rating);
        let name_right_pad = if profile && !compact && self.discovery.width >= 640. {
            if self.discovery.width < 805. {
                230.
            } else {
                280.
            }
        } else if !profile && !compact && self.spin_again_button(cx).is_some() {
            44.
        } else {
            0.
        };
        let mut copy = div()
            .flex()
            .flex_col()
            .items_start()
            .min_w_0()
            .flex_1()
            .max_w(px(if profile { 790. } else { 660. }))
            .gap(px(10.))
            .text_size(px(14.))
            .text_color(foreground)
            .child(
                div()
                    .w_full()
                    .when(name_right_pad > 0., |el| el.pr(px(name_right_pad)))
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(name_size))
                    .line_height(px(name_size + 6.))
                    .child(view.title.clone()),
            )
            .when(!view.subtitle.is_empty(), |el| {
                el.child(
                    div()
                        .text_color(secondary)
                        .line_height(px(20.))
                        .child(view.subtitle.clone()),
                )
            })
            .when(!rating.is_empty(), |el| {
                el.child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(15.))
                        .child(ratings::score_text(rating, false)),
                )
            });
        if !view.description.is_empty() {
            let long = view.description.chars().count() > if narrow { 165 } else { 345 }
                || view.description.lines().count() > 4;
            copy = copy
                .child(
                    div()
                        .w_full()
                        .text_size(px(14.))
                        .line_height(px(21.))
                        .when(long && !scene.more_bio, |el| el.line_clamp(4))
                        .child(view.description.clone()),
                )
                .when(long, |el| {
                    el.child(
                        HikButton::new(
                            "more-bio",
                            if scene.more_bio {
                                "Show less"
                            } else {
                                "Read more"
                            },
                        )
                        .small(true)
                        .on_click(cx.listener(|v, _, _, cx| {
                            if let Some(scene) = v.details.pages.last_mut() {
                                scene.more_bio = !scene.more_bio;
                                cx.notify();
                            }
                        })),
                    )
                });
        }
        if !view.byline.is_empty() {
            copy = copy.child(
                div()
                    .text_size(px(13.))
                    .text_color(secondary)
                    .child(view.byline.clone()),
            );
        }
        if !profile {
            copy = copy.child(self.title_action(scene, view, cx));
        }
        header
            .when(!profile, |el| el.children(self.details_navigation(cx)))
            .child(
                div()
                    .relative()
                    .flex_none()
                    .w_full()
                    .flex()
                    .items_start()
                    .gap(px(if narrow { 16. } else { 28. }))
                    .child(poster)
                    .child(copy),
            )
            .when(!profile, |el| {
                el.children(self.floating_spin_again(inset, cx))
            })
    }

    fn card_grid(
        &self,
        scene: &Scene,
        tiles: Vec<(usize, &Tile)>,
        cast: bool,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> Div {
        let mut grid = div().flex().w_full().flex_wrap().gap(px(layout::GAP));
        let profile = scene
            .view
            .as_ref()
            .is_some_and(|v| matches!(v.action, Action::Profile));
        let layout = Grid::new(scene.width, cast, profile);
        let choices = self.preferences.snapshot();
        for (idx, tile) in tiles {
            let role = if profile && scene.filters[0] == "crew" {
                tile.crew.as_deref()
            } else {
                tile.acting.as_deref()
            }
            .unwrap_or("");
            let mut score_len = 0;
            let info = if cast {
                role.to_owned()
            } else {
                let mut fields = Vec::new();
                if let Some(year) = tile.date.get(..4) {
                    fields.push(year.to_owned());
                }
                if tile.tv() {
                    fields.push("TV".into());
                }
                let score = match &tile.to {
                    Target::Film(_, movie) => self.rating_badge_with(
                        choices.rotten_tomatoes,
                        (!movie.series).then(|| movie.tmdb()).flatten(),
                        Some(movie),
                        None,
                    ),
                    Target::Title(id, tv) => self.rating_badge_with(
                        choices.rotten_tomatoes,
                        (!*tv).then_some(*id),
                        None,
                        tile.score,
                    ),
                    _ => None,
                };
                if let Some(score) = score {
                    score_len = score.len();
                    fields.push(score);
                }
                fields.join("  ·  ")
            };
            let id = format!(
                "{}-{}-{idx}",
                if cast { "cast" } else { "credit" },
                self.epoch
            );
            let photo = scene.image(&tile.image);
            let caption = artwork::caption_colors(&choices, (!cast).then_some(photo).flatten(), t);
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
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(13.))
                        .line_height(px(18.))
                        .child(tile.name.clone()),
                )
                .when(profile, |el| {
                    el.child(
                        div()
                            .text_size(px(13.))
                            .line_height(px(19.))
                            .text_color(caption.meta)
                            .truncate()
                            .child(
                                if role.is_empty() {
                                    "Role unavailable"
                                } else {
                                    role
                                }
                                .to_owned(),
                            ),
                    )
                })
                .child(
                    div()
                        .text_size(px(13.))
                        .line_height(px(19.))
                        .text_color(caption.meta)
                        .truncate()
                        .child(ratings::highlighted(
                            info.clone(),
                            score_len,
                            caption.light_surface,
                        )),
                );
            let target = tile.to.clone();
            let mut label = format!("{} {} {}", tile.name, info, if profile { role } else { "" });
            if !cast && tile.owned() {
                label.push_str(" · In library");
            }
            let media = match photo {
                Some(p) if cast => p.cast_media(),
                Some(p) => p.media(&choices),
                None => CardMedia::element(initials(&tile.name, t)).blend_strength(0.),
            };
            let media_layout = CardMediaLayout::new(layout.width / layout.photo)
                .footer_space(px(layout.height - layout.photo));
            let progress = match &target {
                Target::Film(i, m) => self.library.watch_progress(*i, m),
                _ => None,
            };
            let card = HikInteractiveCard::new(id.clone(), px(layout.width))
                .media_with_layout(media, media_layout)
                .footer(footer)
                .on_click(cx.listener(move |v, _, w, cx| v.open_target(target.clone(), w, cx)));
            let card = if cast {
                artwork::finish_actor_card(card, label, t)
            } else {
                artwork::finish_card(&choices, card, photo, &id, label, progress)
            };
            let card = match scene.cards.get(&(cast, idx)) {
                Some(focus) => card.track_focus(focus),
                None => card,
            };
            let card = if !cast && tile.owned() {
                card.top_left_badge(crate::availability::badge("In library"))
            } else {
                card
            };
            grid = grid.child(div().flex_none().child(card));
        }
        grid
    }

    pub(crate) fn credit_status(&self) -> Option<&'static str> {
        self.details.pages.last()?.missed.then_some("No matches")
    }

    pub(crate) fn credit_toolbar(&self, t: &HikTheme, w: &Window, cx: &Context<Self>) -> Div {
        let scene = self.details.pages.last().unwrap();
        let mut button = icon_button("credit-filters", "Filter and sort filmography", FILTER)
            .on_click(cx.listener(|v, _, _, cx| {
                v.discovery.local_editing = !v.discovery.local_editing;
                cx.notify();
            }));
        if self.discovery.local_editing || scene.filters != ["cast", "all", "any", "new"] {
            button = button.variant(ButtonVariant::Active);
        }
        let compact = self.shell.is_compact();
        let stack = self.discovery.width < 390.;
        div()
            .w_full()
            .flex()
            .gap(px(9.))
            .when(stack, |el| el.flex_col())
            .when(!stack && compact, |el| el.items_center().justify_between())
            .when(!stack && !compact, |el| el.items_center().justify_end())
            .when(compact, |el| {
                el.child(
                    self.details_nav_left(cx)
                        .occlude()
                        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation()),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .min_w_0()
                    .occlude()
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .children(self.spin_again_button(cx))
                    .child(self.filter_trigger(button, t, w, cx))
                    .child(
                        div()
                            .min_w_0()
                            .w(px(if self.discovery.width < 805. {
                                170.
                            } else {
                                222.
                            }))
                            .when(stack, |el| el.flex_1())
                            .child(self.details.search.clone()),
                    ),
            )
    }

    pub(crate) fn credit_filters_panel(&self, t: &HikTheme, cx: &Context<Self>) -> Div {
        let labels = ["Credit type", "Media type", "Availability", "Sort credits"];
        let rows = labels
            .into_iter()
            .zip(&self.details.filters)
            .map(|(label, selector)| {
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(muted(label, t))
                    .child(selector.clone())
            });
        div()
            .w_full()
            .flex()
            .flex_col()
            .p(px(16.))
            .gap(px(12.))
            .children(rows)
            .child(
                Page::row()
                    .justify_between()
                    .child(
                        HikButton::new("credit-reset", "Reset").on_click(cx.listener(
                            |v, _, _, cx| {
                                for (selector, value) in
                                    v.details.filters.iter().zip(["cast", "all", "any", "new"])
                                {
                                    selector.update(cx, |s, cx| s.set_by_value(value, cx));
                                }
                                v.filter_credits(cx);
                            },
                        )),
                    )
                    .child(
                        HikButton::new("credit-done", "Done")
                            .variant(ButtonVariant::PrimaryCta)
                            .on_click(cx.listener(|v, _, w, cx| v.close_filter_menu(w, cx))),
                    ),
            )
    }

    fn credits(&self, scene: &Scene, t: &HikTheme, cx: &Context<Self>) -> Div {
        let view = scene.view.as_ref().unwrap();
        let order = scene.ordered();
        let count = order.len();
        let section = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(layout::GAP))
            .child(section_rule(t).mb(px(4.)))
            .child(
                Page::row()
                    .justify_between()
                    .child(
                        heading("Filmography", t).debug_selector(|| "filmography-heading".into()),
                    )
                    .child(HikStatusPill::new(
                        "credit-count",
                        format!("{count} {}", if count == 1 { "title" } else { "titles" }),
                    )),
            );
        if order.is_empty() {
            return section.child(
                HikEmptyState::new("no-credits", "No matching credits")
                    .description("Try a different role, media type or library filter."),
            );
        }
        let range = scene.batch(count);
        let (before, after) = Grid::new(scene.width, false, true).spacers(&range, count);
        let tiles = order[range].iter().map(|&i| (i, &view.tiles[i])).collect();
        section.child(
            div()
                .relative()
                .w_full()
                .flex()
                .flex_col()
                .flex_none()
                .child(self.detail_probe(scene, Some(count), cx))
                .child(div().flex_none().h(px(before)))
                .child(self.card_grid(scene, tiles, false, t, cx).flex_none())
                .child(div().flex_none().h(px(after))),
        )
    }

    pub fn details_screen(
        &self,
        t: &HikTheme,
        w: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        if self.reel.active() {
            return self.reel_panel(t, w, cx).into_any_element();
        }
        let scene = self
            .details
            .pages
            .last()
            .expect("An open detail has a destination");
        let mut body = div()
            .id("details")
            .role(gpui::Role::Group)
            .aria_label("Details")
            .relative()
            .flex()
            .flex_col()
            .gap(px(16.))
            .text_color(t.text_primary);
        let Some(view) = &scene.view else {
            let compact = self.shell.is_compact();
            let inset = layout::detail_inset(compact, self.discovery.width);
            body = self
                .align_canvas(body, t, cx)
                .children(self.details_navigation(cx))
                .children(self.floating_spin_again(inset, cx))
                .children(self.warning(cx));
            if self.busy {
                return body
                    .child(crate::browse::loading_bar(
                        "detail-loading",
                        "Loading details",
                        t,
                    ))
                    .into_any_element();
            }
            return body
                .child(
                    HikButton::new("retry-detail", "Try again")
                        .on_click(cx.listener(|v, _, w, cx| v.reload_detail(w, cx))),
                )
                .into_any_element();
        };
        body = body
            .child(self.hero(scene, view, t, w, cx))
            .children(self.warning(cx));
        if let Some(note) = &view.note {
            let button =
                if self.catalog.current().is_none() && matches!(view.action, Action::Profile) {
                    HikButton::new("connect-credits", "Connection settings")
                        .on_click(cx.listener(|v, _, w, cx| v.connection_settings(w, cx)))
                } else {
                    HikButton::new("refresh-detail", "Refresh")
                        .on_click(cx.listener(|v, _, w, cx| v.reload_detail(w, cx)))
                };
            body = body.child(
                HikBanner::new("detail-note", note.clone())
                    .tone(BannerTone::Info)
                    .action(button.small(true)),
            );
        }
        if matches!(view.action, Action::Profile) {
            let content = div()
                .w_full()
                .child(body.w_full().child(self.credits(scene, t, cx)));
            return self
                .browse_frame(content, Some(&scene.scroll), t, w, cx)
                .into_any_element();
        }
        body = self
            .align_canvas(body, t, cx)
            .child(self.detail_probe(scene, None, cx));
        if !view.cast.is_empty() {
            let header = Page::row()
                .justify_between()
                .child(heading("Cast", t))
                .when(
                    view.cast.len() > Grid::new(scene.width, true, false).columns,
                    |el| {
                        el.child(
                            HikButton::new(
                                "full-cast",
                                if scene.more_cast {
                                    "Show fewer".to_owned()
                                } else {
                                    format!("View all {}", view.cast.len())
                                },
                            )
                            .small(true)
                            .on_click(cx.listener(|v, _, _, cx| {
                                if let Some(s) = v.details.pages.last_mut() {
                                    s.more_cast = !s.more_cast;
                                }
                                v.load_art(cx);
                                cx.notify();
                            })),
                        )
                    },
                );
            body = body.child(header).child(
                self.card_grid(
                    scene,
                    view.cast
                        .iter()
                        .enumerate()
                        .take(scene.cast_limit())
                        .collect(),
                    true,
                    t,
                    cx,
                ),
            );
        }
        if !view.tiles.is_empty() {
            body = body
                .when(!view.cast.is_empty(), |el| {
                    el.child(section_rule(t).mt(px(6.)))
                })
                .child(heading("Related movies", t).when(view.cast.is_empty(), |el| el.mt(px(10.))))
                .child(self.card_grid(
                    scene,
                    view.tiles.iter().enumerate().collect(),
                    false,
                    t,
                    cx,
                ));
        }
        body.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_tone_maps_library_and_seerr_states() {
        assert_eq!(status_tone("In your Jellyfin library"), StatusTone::Ok);
        assert_eq!(status_tone("Available on Seerr"), StatusTone::Ok);
        assert_eq!(status_tone("Requested on Home"), StatusTone::Accent);
        assert_eq!(status_tone("Season 1 requested"), StatusTone::Accent);
        assert_eq!(status_tone("Processing"), StatusTone::Accent);
        assert_eq!(
            status_tone("Partially available on Seerr"),
            StatusTone::Warn
        );
        assert_eq!(
            status_tone("Couldn’t check all libraries"),
            StatusTone::Warn
        );
        assert_eq!(status_tone("Blocked on Seerr"), StatusTone::Danger);
        assert_eq!(status_tone("Unlisted status"), StatusTone::Neutral);
    }

    #[test]
    fn only_open_request_states_link_to_requests() {
        for text in ["Requested", "Requested (4K)", "Processing", "Pending"] {
            assert!(is_request_status(text), "{text}");
        }
        for text in [
            "In your Jellyfin library",
            "Available on Seerr",
            "Partially available on Seerr",
            "Blocked on Seerr",
            "Declined",
            "Couldn’t check all libraries",
        ] {
            assert!(!is_request_status(text), "{text}");
        }
    }

    #[test]
    fn profile_portrait_cover_fit_anchors_face_and_rejects_empty_textures() {
        let bounds = gpui::Bounds::new(
            gpui::point(px(10.), px(20.)),
            gpui::size(px(153.), px(202.6)),
        );
        assert!(cover_fit(bounds, 0, 300, 0.24).is_none());
        assert!(cover_fit(bounds, 200, 0, 0.24).is_none());

        let tall = cover_fit(bounds, 200, 300, 0.24).unwrap();
        assert_eq!(tall.size.width, bounds.size.width);
        assert!((f32::from(tall.size.height) - 229.5).abs() < 0.01);
        assert_eq!(tall.origin.x, bounds.origin.x);
        assert!(tall.origin.y < bounds.origin.y);
        assert!(tall.bottom() > bounds.bottom());

        let wide = cover_fit(bounds, 300, 200, 0.24).unwrap();
        assert!((wide.size.height - bounds.size.height).abs() < px(0.01));
        assert!(wide.size.width > bounds.size.width);
        assert!((wide.origin.y - bounds.origin.y).abs() < px(0.01));
    }
}

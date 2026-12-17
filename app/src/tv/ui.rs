//! Native HIK Series screen: hero backdrop + portrait poster, episode-resume CTA,
//! season dropdown and a featured episode and compact queue.
use super::*;
use gpui::{
    AnyElement, Bounds, Div, Pixels, SharedString, Toggled, black, linear_color_stop,
    linear_gradient, rgba, svg, white,
};
use hik_gpui::{layout::ShellLayout, tokens::with_alpha};

const BACK: &[u8] = include_bytes!("../../../artwork/phosphor/arrow-left.svg");
const TELEVISION: &[u8] = include_bytes!("../../../artwork/phosphor/television.svg");
const LOCK: &[u8] = include_bytes!("../../../artwork/phosphor/lock-simple.svg");

fn icon_button(id: impl Into<SharedString>, label: &'static str, data: &'static [u8]) -> HikButton {
    HikButton::new(id, label)
        .icon(data)
        .tooltip(HikTooltip::new(label))
}

fn heading(title: impl Into<SharedString>, t: &HikTheme) -> Div {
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

fn join_meta(parts: &[&str]) -> String {
    parts
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("   ·   ")
}

fn detail_inset(compact: bool, canvas_width: f32) -> f32 {
    if compact {
        12.
    } else if canvas_width < 610. {
        16.
    } else {
        24.
    }
}

fn cover_fit(
    bounds: Bounds<Pixels>,
    image_width: i32,
    image_height: i32,
) -> Option<Bounds<Pixels>> {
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
            (bounds.size.height - height) * 0.5,
        );
    Some(Bounds::new(origin, gpui::size(width, height)))
}

fn poster_fallback(width: f32, height: f32, t: &HikTheme) -> Div {
    let icon_size = (width * 0.34).clamp(28., 54.);
    div()
        .flex_none()
        .w(px(width))
        .h(px(height))
        .rounded(px(12.))
        .bg(t.bg_well)
        .border_1()
        .border_color(t.border)
        .flex()
        .items_center()
        .justify_center()
        .child(logo::mark(icon_size))
}

#[allow(clippy::too_many_arguments)]
fn episode_thumbnail(
    art: Option<&artwork::Artwork>,
    hidden: bool,
    progress_pct: Option<f64>,
    width: Option<f32>,
    height: f32,
    compact_thumb: bool,
    t: &HikTheme,
) -> Div {
    let mut frame = div()
        .relative()
        .h(px(height))
        .rounded(px(9.))
        .overflow_hidden()
        .bg(t.bg_well)
        .border_1()
        .border_color(t.border_subtle);
    frame = match width {
        Some(w) => frame.flex_none().w(px(w)),
        None => frame.w_full(),
    };

    if hidden {
        frame = frame.child(
            div()
                .size_full()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(px(if compact_thumb { 2. } else { 4. }))
                .px(px(8.))
                .child(
                    svg()
                        .data(LOCK)
                        .size(px(if compact_thumb { 15. } else { 18. }))
                        .text_color(t.text_muted),
                )
                .when(!compact_thumb, |el| {
                    el.child(
                        div()
                            .text_size(px(11.))
                            .text_color(t.text_muted)
                            .child("Thumbnail hidden"),
                    )
                }),
        );
    } else if let Some(photo) = art {
        let image = photo.image.clone();
        frame = frame.child(
            gpui::canvas(
                |_, _, _| (),
                move |bounds, _, w, _| {
                    let size = image.size(0);
                    let Some(fitted) = cover_fit(bounds, size.width.0, size.height.0) else {
                        return;
                    };
                    let _ = w.paint_image(
                        bounds,
                        fitted,
                        gpui::Corners::all(px(8.)),
                        image.clone(),
                        0,
                        false,
                    );
                },
            )
            .size_full(),
        );
    } else {
        frame = frame.child(
            div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .data(TELEVISION)
                        .size(px(if compact_thumb { 18. } else { 24. }))
                        .text_color(t.text_muted),
                ),
        );
    }

    if let Some(pct) = progress_pct {
        frame = frame.child(
            div()
                .absolute()
                .left(px(8.))
                .right(px(8.))
                .bottom(px(6.))
                .h(px(4.))
                .rounded_full()
                .bg(black().opacity(0.55))
                .overflow_hidden()
                .child(
                    div()
                        .h_full()
                        .w(gpui::relative((pct / 100.0).clamp(0.0, 1.0) as f32))
                        .rounded_full()
                        .bg(t.slider_fill),
                ),
        );
    }

    frame
}

impl Session {
    fn align_series_canvas<E: Styled>(&self, el: E, t: &HikTheme) -> E {
        let layout = ShellLayout::for_theme(t.id);
        let compact = self.shell.is_compact();
        let inset = detail_inset(compact, self.discovery.width);
        let (top, right, left) = if compact {
            (4. - 6., inset - 16., inset - 16.)
        } else if layout.glass {
            (15. - 14., inset - 32., inset - 28.)
        } else {
            (15. - 24., inset - 28., inset - 28.)
        };
        el.mt(px(top)).mr(px(right)).ml(px(left))
    }

    /// Measure available series canvas width on resize and detect one-shot epoch
    /// returns (e.g., when returning directly from Player via `go(PageId::Series)`).
    fn series_probe(&self, scene: &SeriesScene, cx: &Context<Self>) -> impl IntoElement + use<> {
        let owner = cx.weak_entity();
        let generation = self.tv.generation;
        let epoch = self.epoch;
        let is_series_page = self.page == PageId::Series;
        let current_width = scene.width;
        let current_canvas = self.discovery.width;
        let compact = self.shell.is_compact();
        let inset = detail_inset(compact, current_canvas);
        let scroll = self.shell.canvas_scroll().clone();
        let saved_scroll = scene.scroll_offset.clone();
        let last_rendered_epoch = self.tv.last_rendered_epoch.clone();

        gpui::canvas(
            |_, _, _| (),
            move |bounds, _, w, cx| {
                if is_series_page {
                    if last_rendered_epoch.get() != Some(epoch) {
                        last_rendered_epoch.set(Some(epoch));
                        let owner = owner.clone();
                        w.defer(cx, move |w, cx| {
                            let _ = owner.update(cx, |v, cx| {
                                if v.page == PageId::Series
                                    && v.epoch == epoch
                                    && v.tv.generation == generation
                                {
                                    v.on_series_return(false, w, cx);
                                }
                            });
                        });
                    } else {
                        saved_scroll.set(scroll.offset());
                    }
                }
                let raw_width = bounds.size.width.as_f32();
                let width = raw_width.floor();
                if width < 1. {
                    return;
                }
                let canvas_width = (!compact)
                    .then_some(raw_width + 2. * inset)
                    .filter(|&cw| cw > 100.);
                let width_changed = (width - current_width).abs() >= 1.0;
                let canvas_changed =
                    canvas_width.is_some_and(|cw| (cw - current_canvas).abs() > 0.5);
                if !width_changed && !canvas_changed {
                    return;
                }
                let owner = owner.clone();
                w.defer(cx, move |_, cx| {
                    let _ = owner.update(cx, |v, cx| {
                        if v.displayed_page() != PageId::Series || v.tv.generation != generation {
                            return;
                        }
                        if let Some(cw) = canvas_width {
                            v.discovery.width = cw;
                        }
                        if let Some(scene) = &mut v.tv.active {
                            scene.width = width;
                        }
                        cx.notify();
                    });
                });
            },
        )
        .absolute()
        .inset_0()
    }

    fn series_navigation(&self, scene: &SeriesScene, cx: &Context<Self>) -> Option<Div> {
        if !self.shell.is_compact() {
            return None;
        }
        let back_label = match scene.origin {
            PageId::Details if self.details.is_open() => "Back to Details",
            PageId::Discovery => "Back to Discovery",
            PageId::Tickets => "Back to Ticket Book",
            PageId::Requests => "Back to Requests",
            _ => "Back to Library",
        };
        let mut back = icon_button("series-back", back_label, BACK)
            .on_click(cx.listener(|v, _, w, cx| v.leave_series(w, cx)));
        if let Some(handle) = &self.tv.back_focus {
            back = back.track_focus(handle);
        }

        Some(
            div()
                .w_full()
                .min_h(px(32.))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(back),
        )
    }

    fn series_hero(
        &self,
        scene: &SeriesScene,
        t: &HikTheme,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let compact = self.shell.is_compact();
        let narrow = compact || w.viewport_size().width < px(810.) || scene.width < 640.;
        let poster_w = if compact {
            84.
        } else if narrow {
            112.
        } else {
            158.
        };
        let poster_h = poster_w * 1.5;

        let poster_art = scene
            .images
            .get(&ArtKey::SeriesPoster(scene.series_id.clone()));
        let backdrop_key = scene
            .backdrop_source
            .as_ref()
            .map(|(id, kind)| ArtKey::SeriesBackdrop(id.clone(), kind))
            .unwrap_or_else(|| ArtKey::SeriesBackdrop(scene.series_id.clone(), "Backdrop"));
        let hide_spoilers = !self.preferences.snapshot().disable_episode_spoilers;
        let backdrop_art = scene
            .images
            .get(&backdrop_key)
            .or_else(|| {
                let season_id = scene.selected_season.as_deref()?;
                let eps = scene.episodes.get(season_id)?;
                eps.iter()
                    .find(|ep| !hide_spoilers || ep.played || scene.revealed.contains(&ep.id))
                    .and_then(|ep| scene.images.get(&ArtKey::EpisodeThumb(ep.id.clone())))
            })
            .map(|art| art.image.clone());

        let layout = ShellLayout::for_theme(t.id);
        let inset = detail_inset(compact, self.discovery.width);
        let top_bleed = if compact {
            4.
        } else if layout.glass {
            layout.toolbar + 15.
        } else {
            15.
        };
        let poster_top = top_bleed
            + if compact {
                32. + if narrow { 10. } else { 16. }
            } else {
                0.
            };
        let viewport = w.viewport_size().height.as_f32();
        let canvas_h = if compact || layout.glass {
            viewport
        } else {
            (viewport - layout.toolbar).max(200.)
        };

        let poster = match poster_art {
            Some(photo) => photo.portrait(poster_w, poster_h, true, t),
            None => poster_fallback(poster_w, poster_h, t),
        };

        let season_count = scene.seasons.iter().filter(|s| s.number > 0).count();
        let season_summary = match season_count {
            0 if !scene.seasons.is_empty() => "Specials".to_owned(),
            0 => String::new(),
            1 => "1 season".to_owned(),
            n => format!("{n} seasons"),
        };
        let genres = scene.genres.join("  /  ");
        let subtitle = join_meta(&[
            &scene.series.year,
            "TV series",
            &season_summary,
            &scene.certification,
            &genres,
        ]);
        let rating = [
            scene.series.score().map(|n| format!("★ {n:.1}")),
            scene
                .series
                .critic_score
                .map(|n| format!("Critics  {n:.0}%")),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join("   ·   ");

        let title_size = if compact {
            22.
        } else if narrow {
            26.
        } else {
            38.
        };

        let mut copy = div()
            .flex()
            .flex_col()
            .items_start()
            .min_w_0()
            .flex_1()
            .max_w(px(680.))
            .gap(px(if compact { 6. } else { 10. }))
            .text_size(px(14.))
            .text_color(white())
            .child(
                div()
                    .font_weight(FontWeight::BOLD)
                    .text_size(px(title_size))
                    .line_height(px(title_size + 6.))
                    .child(scene.series.title.clone()),
            )
            .when(!subtitle.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(px(if compact { 12.5 } else { 14. }))
                        .text_color(white().opacity(0.84))
                        .line_height(px(20.))
                        .child(subtitle),
                )
            })
            .when(!rating.is_empty(), |el| {
                el.child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(14.5))
                        .text_color(ratings::gold(false))
                        .child(rating),
                )
            });

        if !scene.series.overview.trim().is_empty() && !compact {
            let overview = scene.series.overview.trim().to_owned();
            let long = overview.chars().count() > if narrow { 165 } else { 345 }
                || overview.lines().count() > 4;
            copy = copy
                .child(
                    div()
                        .w_full()
                        .text_size(px(14.))
                        .line_height(px(21.))
                        .text_color(white().opacity(0.92))
                        .when(long && !scene.more_overview, |el| el.line_clamp(4))
                        .child(overview),
                )
                .when(long, |el| {
                    el.child(
                        HikButton::new(
                            "series-more-overview",
                            if scene.more_overview {
                                "Show less"
                            } else {
                                "Read more"
                            },
                        )
                        .small(true)
                        .on_click(cx.listener(|v, _, _, cx| {
                            if let Some(scene) = &mut v.tv.active {
                                scene.more_overview = !scene.more_overview;
                                cx.notify();
                            }
                        })),
                    )
                });
        }

        if !scene.directors.is_empty() && !compact {
            copy = copy.child(
                div()
                    .text_size(px(13.))
                    .text_color(white().opacity(0.84))
                    .child(format!("Directed by {}", scene.directors.join(", "))),
            );
        }

        if self.library.servers().len() > 1 && !scene.server_name.is_empty() {
            copy = copy.child(HikStatusPill::new(
                "series-server-pill",
                scene.server_name.clone(),
            ));
        }

        if let Some(cta) = model::pick_series_cta(
            &scene.seasons,
            &scene.episodes,
            scene.selected_season.as_deref(),
        ) {
            let code = model::episode_code(Some(cta.season), cta.episode);
            let ep_title = model::episode_title(cta.episode).to_owned();
            let resuming = cta.episode.resume > 0.0;
            let btn_label = if resuming {
                format!("Resume {code}")
            } else {
                format!("Play {code}")
            };
            let aria = if resuming {
                format!(
                    "Resume {code} {ep_title} at {}",
                    watch::time(cta.episode.resume)
                )
            } else {
                format!("Play {code} {ep_title}")
            };
            let target_season = cta.season_id.to_owned();
            let target_index = cta.index;
            let mut action_row = Page::row().mt(px(4.)).child(
                HikButton::new("series-primary-play", btn_label)
                    .variant(ButtonVariant::PrimaryCta)
                    .aria_label(aria)
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.open_episode(&target_season, target_index, w, cx);
                    })),
            );
            if resuming {
                let mut status = watch::time(cta.episode.resume);
                if let Some(pct) = model::episode_progress_percent(cta.episode) {
                    status.push_str(&format!("  ·  {pct:.0}%"));
                }
                action_row = action_row.child(
                    HikStatusPill::new("series-resume-pill", status).tone(StatusTone::Accent),
                );
            }
            if !compact {
                action_row = action_row.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(13.))
                        .text_color(white().opacity(0.84))
                        .child(ep_title),
                );
            }
            copy = copy.child(action_row);
        }
        if let Some(id) = scene.series.tmdb()
            && self.catalog.current().is_some()
        {
            let title = scene.series.title.clone();
            copy = copy.child(Page::row().child(
                HikButton::new("series-request-seasons", "Choose seasons in Seerr").on_click(
                    cx.listener(move |v, _, w, cx| {
                        v.review_request(
                            crate::catalog::Request {
                                id,
                                tv: true,
                                title: title.clone(),
                            },
                            w,
                            cx,
                        );
                    }),
                ),
            ));
        }

        div()
            .relative()
            .flex_none()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(if narrow { 10. } else { 16. }))
            .pb(px(if compact { 12. } else { 18. }))
            .child(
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
                        .image(backdrop_art)
                        .detail_fade(poster_top, t)
                        .render(),
                    ),
            )
            .debug_selector(|| "series-hero".into())
            .children(self.series_navigation(scene, cx))
            .child(
                div()
                    .relative()
                    .flex_none()
                    .w_full()
                    .flex()
                    .items_start()
                    .gap(px(if narrow { 14. } else { 26. }))
                    .child(poster)
                    .child(copy),
            )
    }

    fn season_header(&self, scene: &SeriesScene, t: &HikTheme) -> Div {
        let compact = self.shell.is_compact();
        let counts = scene
            .selected_episodes()
            .map(model::season_watch_counts)
            .filter(|(_, total)| *total > 0);

        let mut left = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(10.))
            .child(heading("Episodes", t));

        if let Some((watched, total)) = counts {
            let pill = if watched == total {
                HikStatusPill::new("season-progress", format!("All {total} watched"))
                    .tone(StatusTone::Ok)
            } else if watched > 0 {
                HikStatusPill::new("season-progress", format!("{watched} of {total} watched"))
            } else {
                HikStatusPill::new(
                    "season-progress",
                    format!(
                        "{total} {}",
                        if total == 1 { "episode" } else { "episodes" }
                    ),
                )
            };
            left = left.child(pill);
        }
        if scene.refreshing_season {
            left = left.child(
                HikSpinner::new("season-refreshing", "Refreshing episodes")
                    .size(SpinnerSize::Small),
            );
        }

        let selector: Option<AnyElement> = if scene.seasons.len() == 1 {
            Some(
                HikStatusPill::new("single-season", model::season_label(&scene.seasons[0]))
                    .into_any_element(),
            )
        } else if scene.seasons.len() > 1
            && let Some(select) = &self.tv.season_select
        {
            Some(
                div()
                    .w(px(if compact { 164. } else { 200. }))
                    .child(select.clone())
                    .into_any_element(),
            )
        } else {
            None
        };

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(section_rule(t))
            .child(
                div()
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(left)
                    .children(selector),
            )
    }

    #[allow(clippy::too_many_arguments)]
    fn episode_card(
        &self,
        scene: &SeriesScene,
        season: Option<&SeasonEntry>,
        season_id: &str,
        index: usize,
        ep: &Movie,
        is_up_next: bool,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> Div {
        let compact = self.shell.is_compact();
        let width = scene.width;
        let generation = self.tv.generation;
        let hide_spoilers = !self.preferences.snapshot().disable_episode_spoilers;
        let hidden = hide_spoilers && model::is_spoiler_hidden(ep, &scene.revealed);
        let badge = model::short_episode_badge(season, ep);
        let code = model::episode_code(season, ep);
        let title = model::episode_title(ep);
        let progress_pct = model::episode_progress_percent(ep);
        let air_date = model::format_air_date(if ep.premiere.is_empty() {
            &ep.year
        } else {
            &ep.premiere
        });
        let score = self.rating_badge(None, Some(ep), None).unwrap_or_default();
        let rating_len = score.len();
        let meta = join_meta(&[&air_date, &ep.runtime, &score]);
        let expanded = !hide_spoilers || scene.revealed.contains(&ep.id);
        let sid = season_id.to_owned();
        let play_aria = if ep.resume > 0.0 {
            format!("Resume {code} {title} at {}", watch::time(ep.resume))
        } else {
            format!("Play {code} {title}")
        };
        let play_id = format!("ep-play-{generation}-{}", ep.id);
        let toggle_id = format!("ep-reveal-{generation}-{}", ep.id);
        let ep_id = ep.id.clone();
        let toggle = cx.listener(move |v, _, _, cx| v.toggle_reveal(&ep_id, cx));
        if !is_up_next && !expanded {
            let label = if ep.played {
                "Show episode details"
            } else {
                "Reveal spoilers"
            };
            let status = if ep.resume > 0. {
                watch::time(ep.resume)
            } else if ep.played {
                "✓".into()
            } else {
                String::new()
            };
            return div()
                .debug_selector(move || format!("queue-episode-{index}"))
                .w_full()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(if width < 500. { 6. } else { 12. }))
                .py(px(7.))
                .border_t_1()
                .border_color(t.border_subtle)
                .text_size(px(12.))
                .text_color(t.text_secondary)
                .child(div().flex_none().child(badge))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(13.))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(t.text_primary)
                        .child(title.to_owned()),
                )
                .when(!status.is_empty(), |row| {
                    row.child(div().flex_none().child(status))
                })
                .when(width >= 475., |row| {
                    row.child(div().flex_none().child(ep.runtime.clone()))
                })
                .when(width >= 390. && !score.is_empty(), |row| {
                    row.child(
                        div()
                            .w(px(54.))
                            .flex_none()
                            .child(ratings::score_text(score, t.id.is_light())),
                    )
                })
                .child(
                    icon_button(
                        toggle_id,
                        label,
                        if ep.played {
                            include_bytes!("../../../artwork/phosphor/caret-down.svg")
                        } else {
                            include_bytes!("../../../artwork/phosphor/lock-simple-open.svg")
                        },
                    )
                    .small(true)
                    .aria_label(format!("{label} for {code} {title}"))
                    .on_click(toggle),
                )
                .child(
                    icon_button(
                        play_id,
                        "Play",
                        include_bytes!("../../../artwork/phosphor/play-fill.svg"),
                    )
                    .small(true)
                    .aria_label(play_aria)
                    .on_click(cx.listener(move |v, _, w, cx| v.open_episode(&sid, index, w, cx))),
                );
        }

        let thumb_art = (!hidden)
            .then(|| scene.images.get(&ArtKey::EpisodeThumb(ep.id.clone())))
            .flatten();

        let (horizontal, thumb_w, thumb_h, compact_thumb) = if !compact && width >= 720. {
            (
                true,
                Some((width * 0.35).min(300.)),
                (width * 0.35).min(300.) * 9. / 16.,
                false,
            )
        } else if !compact && width >= 520. {
            (true, Some(176.), 99., false)
        } else if compact && width >= 360. {
            (true, Some(120.), 68., true)
        } else {
            let h = ((width - 32.).clamp(160., 360.) * 9. / 16.).min(180.);
            (false, None, h, compact)
        };

        let thumb = episode_thumbnail(
            thumb_art,
            hidden,
            progress_pct,
            thumb_w,
            thumb_h,
            compact_thumb,
            t,
        );

        let status_pill = if ep.resume > 0.0 {
            Some(
                HikStatusPill::new(
                    format!("ep-status-{generation}-{}", ep.id),
                    format!("{:.0}% watched", progress_pct.unwrap_or_default()),
                )
                .tone(StatusTone::Accent),
            )
        } else if ep.played {
            Some(
                HikStatusPill::new(format!("ep-status-{generation}-{}", ep.id), "Watched")
                    .tone(StatusTone::Ok),
            )
        } else {
            None
        };

        let mut header_row = div()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(12.))
                    .text_color(t.text_secondary)
                    .child(badge),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(120.))
                    .text_size(px(if compact { 13.5 } else { 15. }))
                    .line_height(px(if compact { 19. } else { 21. }))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(t.text_primary)
                    .child(title.to_owned()),
            );
        if let Some(pill) = status_pill {
            header_row = header_row.child(pill);
        }

        let play_label = if ep.resume > 0.0 {
            format!("Resume {}", watch::time(ep.resume))
        } else if ep.played {
            "Play again".into()
        } else {
            "Play".into()
        };
        let play_variant = if ep.resume > 0.0 || is_up_next {
            ButtonVariant::PrimaryCta
        } else {
            ButtonVariant::Default
        };
        let play_button = HikButton::new(play_id, play_label)
            .small(true)
            .variant(play_variant)
            .aria_label(play_aria)
            .on_click(cx.listener(move |v, _, w, cx| v.open_episode(&sid, index, w, cx)));

        let reveal_button = (hide_spoilers && (!ep.played || !is_up_next)).then(|| {
            let reveal_aria = if ep.played {
                format!("Collapse {code} {title}")
            } else if hidden {
                format!("Reveal summary and thumbnail for {code} {title}")
            } else {
                format!("Hide summary and thumbnail for {code} {title}")
            };
            HikButton::new(
                toggle_id,
                if ep.played {
                    "Collapse"
                } else if hidden {
                    "Reveal spoilers"
                } else {
                    "Hide spoilers"
                },
            )
            .small(true)
            .aria_label(reveal_aria)
            .aria_toggled(if hidden {
                Toggled::False
            } else {
                Toggled::True
            })
            .on_click(toggle)
        });

        let summary_h = if compact { 39. } else { 58.5 };
        let summary_slot = div()
            .w_full()
            .h(px(summary_h))
            .flex_none()
            .overflow_hidden()
            .child(if hidden {
                div()
                    .text_size(px(12.5))
                    .line_height(px(19.5))
                    .text_color(t.text_muted)
                    .child("Summary hidden to avoid spoilers.")
            } else if !ep.overview.trim().is_empty() {
                div()
                    .text_size(px(13.))
                    .line_height(px(19.5))
                    .text_color(t.text_secondary)
                    .line_clamp(if compact { 2 } else { 3 })
                    .text_ellipsis()
                    .child(ep.overview.trim().to_owned())
            } else {
                div()
                    .text_size(px(12.5))
                    .line_height(px(19.5))
                    .text_color(t.text_muted)
                    .child("No episode summary available.")
            });

        let mut details_col = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(if compact { 5. } else { 7. }))
            .child(header_row)
            .when(!meta.is_empty(), |col| {
                col.child(
                    div()
                        .text_size(px(12.))
                        .line_height(px(17.))
                        .text_color(t.text_secondary)
                        .child(ratings::highlighted(meta, rating_len, t.id.is_light())),
                )
            });

        details_col = details_col.child(summary_slot).child(
            div()
                .w_full()
                .pt(px(2.))
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(play_button)
                .children(reveal_button),
        );

        let body = if horizontal {
            div()
                .w_full()
                .flex()
                .items_start()
                .gap(px(if compact { 12. } else { 16. }))
                .child(thumb)
                .child(details_col)
        } else {
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(thumb)
                .child(details_col)
        };

        body.debug_selector(move || format!("expanded-episode-{index}"))
            .flex_none()
            .py(px(10.))
            .when(!is_up_next, |body| {
                body.border_t_1().border_color(t.border_subtle)
            })
    }

    fn episodes_section(&self, scene: &SeriesScene, t: &HikTheme, cx: &Context<Self>) -> Div {
        let mut section = div()
            .debug_selector(|| "series-episodes".into())
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(12.));

        if scene.loading_series {
            return section.child(crate::browse::loading_bar(
                "series-loading",
                "Loading seasons and episodes",
                t,
            ));
        }

        if let Some(err) = &scene.series_error {
            return section.child(
                HikBanner::new("series-error", err.clone())
                    .tone(BannerTone::Warn)
                    .action(
                        HikButton::new("series-retry", "Try again")
                            .small(true)
                            .on_click(cx.listener(|v, _, w, cx| v.reload_series(w, cx))),
                    ),
            );
        }

        if scene.seasons.is_empty() {
            return section.child(
                HikEmptyState::new("no-seasons", "No seasons available")
                    .description("Jellyfin did not list any seasons for this series.")
                    .icon_svg(TELEVISION)
                    .action(
                        HikButton::new("empty-seasons-refresh", "Refresh")
                            .small(true)
                            .on_click(cx.listener(|v, _, w, cx| v.reload_series(w, cx))),
                    ),
            );
        }

        section = section.child(self.season_header(scene, t));

        let Some(season_id) = scene.selected_season.as_deref() else {
            return section;
        };
        let season = scene.selected_season_entry();

        if scene.loading_season.as_deref() == Some(season_id) {
            return section.child(crate::browse::loading_bar(
                "season-loading",
                "Loading episodes",
                t,
            ));
        }

        if let Some(err) = &scene.season_error {
            let retry_id = season_id.to_owned();
            return section.child(
                HikBanner::new("season-error", err.clone())
                    .tone(BannerTone::Warn)
                    .action(
                        HikButton::new("season-retry", "Try again")
                            .small(true)
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.fetch_season_episodes(retry_id.clone(), false, w, cx);
                            })),
                    ),
            );
        }

        let Some(episodes) = scene.episodes.get(season_id) else {
            let retry_id = season_id.to_owned();
            return section.child(
                HikButton::new("season-load", "Load episodes")
                    .small(true)
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.fetch_season_episodes(retry_id.clone(), false, w, cx);
                    })),
            );
        };

        if episodes.is_empty() {
            let label = season
                .map(model::season_label)
                .unwrap_or_else(|| "This season".into());
            return section.child(
                HikEmptyState::new("no-episodes", format!("No episodes in {label}"))
                    .description("Jellyfin returned no playable episodes for this season.")
                    .icon_svg(TELEVISION),
            );
        }

        let preferred_idx = model::pick_preferred_episode(episodes);
        let mut list = div().w_full().flex().flex_col();
        for idx in preferred_idx
            .into_iter()
            .chain((0..episodes.len()).filter(|i| Some(*i) != preferred_idx))
        {
            list = list.child(self.episode_card(
                scene,
                season,
                season_id,
                idx,
                &episodes[idx],
                Some(idx) == preferred_idx,
                t,
                cx,
            ));
        }
        section.child(list)
    }

    /// Render the native TV Series season and episode browser for `PageId::Series`.
    pub fn series_screen(&self, w: &Window, cx: &Context<Self>) -> AnyElement {
        let t = HikUiState::snapshot(cx).theme;
        let Some(scene) = &self.tv.active else {
            return div()
                .id("series-empty")
                .role(gpui::Role::Group)
                .aria_label("Series")
                .w_full()
                .flex()
                .flex_col()
                .gap(px(16.))
                .text_color(t.text_primary)
                .child(
                    HikEmptyState::new("no-series-selected", "No series selected")
                        .description("Choose a TV series from your library to browse its seasons and episodes.")
                        .icon_svg(TELEVISION)
                        .action(
                            HikButton::new("series-empty-back", "Back to Library")
                                .variant(ButtonVariant::PrimaryCta)
                                .on_click(cx.listener(|v, _, w, cx| v.leave_series(w, cx))),
                        ),
                )
                .into_any_element();
        };

        let body = div()
            .id("series")
            .debug_selector(|| "series-page".into())
            .role(gpui::Role::Group)
            .aria_label(format!("{} episodes", scene.series.title))
            .relative()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(10.))
            .text_color(t.text_primary)
            .child(self.series_probe(scene, cx))
            .child(self.series_hero(scene, &t, w, cx))
            .children(self.warning(cx))
            .child(self.episodes_section(scene, &t, cx));

        self.align_series_canvas(body, &t).into_any_element()
    }
}

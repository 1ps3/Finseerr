//! Native HIK Series screen: hero backdrop + portrait poster, episode-resume CTA,
//! season dropdown and a responsive spoiler-safe cinema episode card grid.
use super::*;
use gpui::{
    AnyElement, Div, Font, MouseButton, ObjectFit, Role, ScrollHandle, SharedString, TextRun,
    Toggled, black, img, linear_color_stop, linear_gradient, rgba, svg, white,
};
use hik_gpui::{
    foundation::{focus::FocusTrap, overlay::Panel},
    layout::ShellLayout,
    tokens::with_alpha,
};

const BACK: &[u8] = include_bytes!("../../../artwork/phosphor/arrow-left.svg");
const TELEVISION: &[u8] = include_bytes!("../../../artwork/phosphor/television.svg");
const EYE: &[u8] = include_bytes!("../../../artwork/phosphor/eye.svg");
const EYE_SLASH: &[u8] = include_bytes!("../../../artwork/phosphor/eye-slash.svg");
const INFO: &[u8] = include_bytes!("../../../artwork/phosphor/info.svg");
const PLAY_FILL: &[u8] = include_bytes!("../../../artwork/phosphor/play-fill.svg");
const CLOSE_X: &[u8] = include_bytes!("../../../artwork/phosphor/x.svg");

const BLUR_TEXT_PAD: f32 = 8.;

/// Paint a Gaussian-blurred silhouette shaped with GPUI's real font metrics so
/// spoiler-hidden title and metadata match the exact pixel position, width,
/// line height and gold rating placement of the unblurred text.
fn blurred_footer_image(
    w: &Window,
    title: &str,
    meta: &str,
    rating_len: usize,
    avail_w: f32,
    dark_surface: bool,
) -> Arc<gpui::RenderImage> {
    const SCALE: f32 = 2.0;
    let has_meta = !meta.is_empty();
    let logical_h = if has_meta { 35.0 } else { 18.0 };
    let img_w = ((avail_w + BLUR_TEXT_PAD * 2.0) * SCALE).round().max(16.0) as u32;
    let img_h = ((logical_h + BLUR_TEXT_PAD * 2.0) * SCALE)
        .round()
        .max(16.0) as u32;
    let mut canvas = image::RgbaImage::from_pixel(img_w, img_h, image::Rgba([0, 0, 0, 0]));

    let fill_rect =
        |img: &mut image::RgbaImage, x0: f32, y0: f32, x1: f32, y1: f32, px: [u8; 4]| {
            let px0 = ((x0 + BLUR_TEXT_PAD) * SCALE).floor().max(0.0) as u32;
            let py0 = ((y0 + BLUR_TEXT_PAD) * SCALE).floor().max(0.0) as u32;
            let px1 = ((x1 + BLUR_TEXT_PAD) * SCALE).ceil().min(img_w as f32) as u32;
            let py1 = ((y1 + BLUR_TEXT_PAD) * SCALE).ceil().min(img_h as f32) as u32;
            for y in py0..py1 {
                for x in px0..px1 {
                    img.put_pixel(x, y, image::Rgba(px));
                }
            }
        };

    let ink_hi = if dark_surface {
        [255, 255, 255, 240]
    } else {
        [52, 54, 62, 220]
    };
    let ink_lo = if dark_surface {
        [235, 237, 242, 195]
    } else {
        [88, 92, 102, 175]
    };
    // BGRA warm gold matching ratings::gold.
    let gold = if dark_surface {
        [21, 204, 250, 235]
    } else {
        [9, 119, 180, 225]
    };

    let base_font = w.text_style().font();
    let mut paint_line = |text: &str,
                          font_size: f32,
                          line_height: f32,
                          y_offset: f32,
                          weight: FontWeight,
                          gold_from: Option<usize>,
                          default_ink: [u8; 4]| {
        if text.is_empty() {
            return;
        }
        let run = TextRun {
            len: text.len(),
            font: Font {
                weight,
                ..base_font.clone()
            },
            color: white(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let shaped =
            w.text_system()
                .shape_line(text.to_owned().into(), px(font_size), &[run], None);
        let asc = shaped.ascent.as_f32().max(font_size * 0.72);
        let desc = shaped.descent.as_f32().abs().max(font_size * 0.18);
        let baseline = y_offset + ((line_height - (asc + desc)) * 0.5).max(0.0) + asc;

        for (byte_idx, ch) in text.char_indices() {
            if ch.is_whitespace() {
                continue;
            }
            let x0 = shaped.x_for_index(byte_idx).as_f32();
            if x0 >= avail_w {
                break;
            }
            let x1 = shaped
                .x_for_index(byte_idx + ch.len_utf8())
                .as_f32()
                .min(avail_w);
            let inset = ((x1 - x0) * 0.08).min(0.45);
            let gx0 = x0 + inset;
            let gx1 = (x1 - inset).max(gx0 + 1.0);
            let (top, bot) = match ch {
                '·' | '-' | '–' | '—' => (baseline - asc * 0.42, baseline - asc * 0.24),
                '.' | ',' => (baseline - asc * 0.22, baseline + desc * 0.12),
                '\'' | '"' | '’' | '‘' | '“' | '”' => {
                    (baseline - asc * 0.78, baseline - asc * 0.44)
                }
                'g' | 'j' | 'p' | 'q' | 'y' => (baseline - asc * 0.56, baseline + desc * 0.75),
                c if c.is_uppercase()
                    || c.is_ascii_digit()
                    || matches!(
                        c,
                        'b' | 'd' | 'f' | 'h' | 'i' | 'k' | 'l' | 't' | '!' | '?' | '★' | '&'
                    ) =>
                {
                    (baseline - asc * 0.78, baseline)
                }
                _ => (baseline - asc * 0.56, baseline),
            };
            let ink = if gold_from.is_some_and(|start| byte_idx >= start) {
                gold
            } else {
                default_ink
            };
            fill_rect(&mut canvas, gx0, top, gx1, bot, ink);
        }
    };

    paint_line(title, 13.5, 18.0, 0.0, FontWeight::SEMIBOLD, None, ink_hi);
    if has_meta {
        let gold_from = (rating_len > 0 && rating_len <= meta.len())
            .then(|| meta.len().saturating_sub(rating_len));
        paint_line(
            meta,
            11.5,
            15.0,
            20.0,
            FontWeight::NORMAL,
            gold_from,
            ink_lo,
        );
    }

    let blurred = image::imageops::blur(&canvas, 5.6);
    Arc::new(gpui::RenderImage::new(smallvec::smallvec![
        image::Frame::new(blurred)
    ]))
}

const EPISODE_GAP: f32 = 14.;
const EPISODE_TARGET_WIDTH: f32 = 202.;
const EPISODE_MAX_WIDTH: f32 = 310.;
const EPISODE_MIN_WIDTH: f32 = 180.;

pub(super) fn episode_grid_layout(width: f32, compact: bool) -> (usize, f32, f32) {
    let (cols, card_w) = if compact {
        (1, width.floor().clamp(EPISODE_MIN_WIDTH, EPISODE_MAX_WIDTH))
    } else {
        crate::browse::dynamic_grid(
            width,
            EPISODE_TARGET_WIDTH,
            EPISODE_MIN_WIDTH,
            EPISODE_MAX_WIDTH,
            EPISODE_GAP,
        )
    };
    let card_h = (card_w * 10. / 16.).round();
    (cols, card_w, card_h)
}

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

    fn season_header(&self, scene: &SeriesScene, t: &HikTheme, cx: &Context<Self>) -> Div {
        let compact = self.shell.is_compact();
        let hide_spoilers = !self.preferences.snapshot().disable_episode_spoilers;
        let episodes = scene.selected_episodes();
        let counts = episodes
            .map(model::season_watch_counts)
            .filter(|(_, total)| *total > 0);
        let unwatched_reveal = hide_spoilers.then_some(episodes).flatten().and_then(|eps| {
            let mut total_unwatched = 0usize;
            let mut revealed_unwatched = 0usize;
            for ep in eps {
                if !ep.played {
                    total_unwatched += 1;
                    if scene.revealed.contains(&ep.id) {
                        revealed_unwatched += 1;
                    }
                }
            }
            (total_unwatched > 0).then_some(revealed_unwatched == total_unwatched)
        });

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

        let mut right = div().flex().flex_wrap().items_center().gap(px(8.));
        if let Some(all_revealed) = unwatched_reveal {
            let label = if all_revealed {
                "Blur unwatched"
            } else {
                "Reveal all"
            };
            right = right.child(
                HikButton::new("season-reveal-all", label)
                    .small(true)
                    .on_click(cx.listener(|v, _, _, cx| v.toggle_reveal_all(cx))),
            );
        }
        right = right.children(selector);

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
                    .child(right),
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
        card_w: f32,
        card_h: f32,
        dt: f32,
        t: &HikTheme,
        w: &Window,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let generation = self.tv.generation;
        let ui = HikUiState::snapshot(cx);
        let choices = self.preferences.snapshot();
        let hide_spoilers = !choices.disable_episode_spoilers;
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
        let meta = join_meta(&[&ep.runtime, &air_date, &score]);

        let sharp_art = scene.images.get(&ArtKey::EpisodeThumb(ep.id.clone()));
        let blurred_img = scene.blurred_thumbs.get(&ep.id);
        let chosen_image = if hidden {
            blurred_img.cloned()
        } else {
            sharp_art.map(|art| art.image.clone())
        };
        let has_image = chosen_image.is_some();

        let media = match chosen_image {
            Some(image) => {
                let mut m = CardMedia::image(image)
                    .fit(ObjectFit::Cover)
                    .position(0.5, 0.5)
                    .height(px(card_h))
                    .inset(px(0.))
                    .radius(px(11.))
                    .hover_zoom(if hidden {
                        1.0
                    } else {
                        artwork::POSTER_HOVER_SCALE
                    });
                m = if choices.hide_wash {
                    m.blend_strength(0.)
                } else {
                    m.blend(CardBlend::ProgressiveBlur)
                };
                m
            }
            None => CardMedia::element(
                div()
                    .size_full()
                    .rounded(px(11.))
                    .bg(t.bg_well)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .data(TELEVISION)
                            .size(px(28.))
                            .text_color(t.text_muted),
                    ),
            )
            .height(px(card_h))
            .inset(px(0.))
            .radius(px(11.))
            .blend_strength(0.),
        };

        let left_badge_text = if let Some(pct) = progress_pct {
            format!("{badge}  ·  {pct:.0}%")
        } else if is_up_next && !ep.played {
            format!("{badge}  ·  Up next")
        } else {
            badge
        };
        let left_badge = div()
            .h(px(24.))
            .px(px(7.5))
            .flex()
            .items_center()
            .font_family("Geist Mono")
            .text_size(px(10.5))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(white())
            .rounded(px(6.))
            .bg(rgba(0x0b0c12c8))
            .border_1()
            .border_color(white().opacity(0.16))
            .child(left_badge_text);

        let sid_play = season_id.to_owned();
        let sid_info = season_id.to_owned();
        let ep_id_info = ep.id.clone();
        let ep_id_reveal = ep.id.clone();
        let toggle_id = format!("ep-reveal-{generation}-{}", ep.id);
        let info_id = format!("ep-info-{generation}-{}", ep.id);
        let play_aria = if ep.resume > 0.0 {
            format!("Resume {code} {title} at {}", watch::time(ep.resume))
        } else {
            format!("Play {code} {title}")
        };
        let reveal_label = if hidden {
            "Reveal spoilers"
        } else {
            "Hide spoilers"
        };
        let reveal_aria = if hidden {
            format!("Reveal thumbnail and details for {code}")
        } else {
            format!("Hide thumbnail and details for {code}")
        };

        let badge_btn = |id: String, icon: &'static [u8], label: &'static str, aria: String| {
            HikTooltip::new(label).attach(
                div()
                    .id(SharedString::from(id))
                    .size(px(24.))
                    .rounded(px(6.))
                    .bg(rgba(0x0b0c12c8))
                    .border_1()
                    .border_color(white().opacity(0.16))
                    .hover(|s| s.bg(rgba(0x1c1f2be6)).border_color(white().opacity(0.32)))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .role(Role::Button)
                    .aria_label(aria)
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(svg().data(icon).size(px(13.)).text_color(white())),
            )
        };

        let mut top_right = div().flex().items_center().gap(px(5.));
        if ep.played {
            top_right = top_right.child(
                div()
                    .h(px(24.))
                    .px(px(7.5))
                    .flex()
                    .items_center()
                    .text_size(px(10.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(white())
                    .rounded(px(6.))
                    .bg(rgba(0x16a34ad9))
                    .border_1()
                    .border_color(white().opacity(0.16))
                    .child("✓ Watched"),
            );
        } else if hide_spoilers {
            top_right = top_right.child(
                badge_btn(
                    toggle_id,
                    if hidden { EYE } else { EYE_SLASH },
                    reveal_label,
                    reveal_aria,
                )
                .aria_toggled(if hidden {
                    Toggled::False
                } else {
                    Toggled::True
                })
                .on_click(cx.listener(move |v, _, _, cx| {
                    cx.stop_propagation();
                    v.toggle_reveal(&ep_id_reveal, cx);
                })),
            );
        }
        top_right = top_right.child(
            badge_btn(
                info_id,
                INFO,
                "Episode synopsis",
                format!("Episode synopsis for {code}"),
            )
            .on_click(cx.listener(move |v, _, w, cx| {
                cx.stop_propagation();
                v.open_episode_synopsis(sid_info.clone(), ep_id_info.clone(), index, w, cx);
            })),
        );

        let title_color = if has_image { white() } else { t.text_primary };
        let sub_color = if has_image {
            white().opacity(0.8)
        } else {
            t.text_secondary
        };

        let footer: Div = if hidden {
            let dark_surface = has_image || !t.id.is_light();
            let avail_w = (card_w - 22.).round().max(120.);
            let logical_h = if meta.is_empty() { 18. } else { 35. };
            let cache_key = format!(
                "{}:{}:{}:{dark_surface}",
                ep.id,
                avail_w as u32,
                rating_len > 0
            );
            let blurred_text = {
                let mut cache = scene.blurred_labels.borrow_mut();
                cache
                    .entry(cache_key)
                    .or_insert_with(|| {
                        blurred_footer_image(w, title, &meta, rating_len, avail_w, dark_surface)
                    })
                    .clone()
            };
            div()
                .debug_selector(move || format!("episode-blurred-text-{index}"))
                .relative()
                .w_full()
                .h(px(logical_h))
                .child(
                    img(blurred_text)
                        .absolute()
                        .left(px(-BLUR_TEXT_PAD))
                        .top(px(-BLUR_TEXT_PAD))
                        .w(px(avail_w + BLUR_TEXT_PAD * 2.))
                        .h(px(logical_h + BLUR_TEXT_PAD * 2.))
                        .object_fit(ObjectFit::Fill),
                )
        } else {
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(px(13.5))
                        .line_height(px(18.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(title_color)
                        .child(title.to_owned()),
                )
                .when(!meta.is_empty(), |col| {
                    col.child(
                        div()
                            .w_full()
                            .truncate()
                            .text_size(px(11.5))
                            .line_height(px(15.))
                            .text_color(sub_color)
                            .child(ratings::highlighted(
                                meta,
                                rating_len,
                                !has_image && t.id.is_light(),
                            )),
                    )
                })
        };

        let play_t = {
            let mut hover_state = scene.hover_play.borrow_mut();
            let is_hovered = hover_state.hovered.as_deref() == Some(ep.id.as_str());
            let target = if is_hovered { 1.0_f32 } else { 0.0_f32 };
            let scale = hover_state.scales.entry(ep.id.clone()).or_insert(0.);
            if ui.reduced_motion {
                *scale = target;
            } else {
                let factor = 1. - (-dt * 18.).exp();
                *scale += (target - *scale) * factor;
                if (target - *scale).abs() < 0.006 {
                    *scale = target;
                } else if w.is_visible() {
                    w.request_animation_frame();
                }
            }
            *scale
        };

        let mut card =
            HikInteractiveCard::new(format!("ep-card-{generation}-{}", ep.id), px(card_w))
                .height(px(card_h))
                .radius(px(11.))
                .border(false)
                .media(media)
                .tint(if has_image && !choices.hide_wash {
                    CardTint::Auto
                } else {
                    CardTint::Off
                })
                .aria_label(play_aria)
                .top_left_badge(left_badge)
                .top_right_badge(top_right)
                .footer(footer)
                .on_click(cx.listener(move |v, _, w, cx| v.open_episode(&sid_play, index, w, cx)));

        if play_t > 0.01 {
            let ease = 1. - (1. - play_t).powi(3);
            let glyph = 24. + 10. * ease;
            card = card.overlay(
                div()
                    .debug_selector(move || format!("episode-play-hover-{index}"))
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .relative()
                            .size(px(glyph))
                            .opacity(play_t)
                            .child(
                                svg()
                                    .data(PLAY_FILL)
                                    .size(px(glyph))
                                    .absolute()
                                    .left_0()
                                    .top(px(1.5))
                                    .text_color(black().opacity(0.42)),
                            )
                            .child(
                                svg()
                                    .data(PLAY_FILL)
                                    .size(px(glyph))
                                    .relative()
                                    .text_color(white()),
                            ),
                    ),
            );
        }

        if let Some(pct) = progress_pct {
            card = card.overlay(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(3.5))
                    .bg(black().opacity(0.55))
                    .overflow_hidden()
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative((pct / 100.0).clamp(0.0, 1.0) as f32))
                            .bg(t.slider_fill),
                    ),
            );
        }

        let ep_id_hover = ep.id.clone();
        div()
            .id(("ep-card-wrap", index))
            .debug_selector(move || format!("episode-card-{index}"))
            .flex_none()
            .w(px(card_w))
            .on_hover(cx.listener(move |v, over: &bool, _, cx| {
                if let Some(scene) = &v.tv.active {
                    let mut state = scene.hover_play.borrow_mut();
                    let changed = if *over {
                        state.hovered.as_deref() != Some(ep_id_hover.as_str())
                    } else {
                        state.hovered.as_deref() == Some(ep_id_hover.as_str())
                    };
                    if *over {
                        state.hovered = Some(ep_id_hover.clone());
                    } else if state.hovered.as_deref() == Some(ep_id_hover.as_str()) {
                        state.hovered = None;
                    }
                    if changed {
                        state.last_anim = Some(std::time::Instant::now());
                        cx.notify();
                    }
                }
            }))
            .child(card)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn episode_synopsis_panel(
        &self,
        season_id: &str,
        episode_id: &str,
        index: usize,
        play_focus: &FocusHandle,
        close_focus: &FocusHandle,
        scroll: &ScrollHandle,
        w: &Window,
        cx: &Context<Self>,
    ) -> Panel {
        let t = &HikUiState::snapshot(cx).theme;
        let bg = if t.id.is_glass() {
            t.bg_canvas
        } else {
            t.bg_card
        };
        let Some(scene) = &self.tv.active else {
            return Panel::new(
                div()
                    .id("episode-synopsis-empty")
                    .w(px(360.))
                    .p(px(16.))
                    .rounded(px(12.))
                    .bg(bg),
                FocusTrap::new([close_focus.clone()]),
            );
        };
        let Some(ep) = scene
            .episodes
            .get(season_id)
            .and_then(|eps| eps.iter().find(|e| e.id == episode_id))
        else {
            return Panel::new(
                div()
                    .id("episode-synopsis-missing")
                    .w(px(360.))
                    .p(px(16.))
                    .rounded(px(12.))
                    .bg(bg),
                FocusTrap::new([close_focus.clone()]),
            );
        };
        let season = scene.seasons.iter().find(|s| s.id == season_id);
        let code = model::episode_code(season, ep);
        let title = model::episode_title(ep).to_owned();
        let hide_spoilers = !self.preferences.snapshot().disable_episode_spoilers;
        let hidden = hide_spoilers && model::is_spoiler_hidden(ep, &scene.revealed);
        let progress_pct = model::episode_progress_percent(ep);
        let air_date = model::format_air_date(if ep.premiere.is_empty() {
            &ep.year
        } else {
            &ep.premiere
        });
        let score = self.rating_badge(None, Some(ep), None).unwrap_or_default();
        let rating_len = score.len();
        let meta = join_meta(&[&air_date, &ep.runtime, &score]);
        let synopsis = if ep.overview.trim().is_empty() {
            "No episode synopsis available.".to_owned()
        } else {
            ep.overview.trim().to_owned()
        };

        let card_w = (w.viewport_size().width.as_f32() - 48.).clamp(280., 460.);
        let hero_h = (card_w * 9. / 16.).round();
        let hero_img = if hidden {
            scene.blurred_thumbs.get(&ep.id).cloned()
        } else {
            scene
                .images
                .get(&ArtKey::EpisodeThumb(ep.id.clone()))
                .map(|art| art.image.clone())
        };

        let ep_id_toggle = ep.id.clone();
        let mut hero = div()
            .relative()
            .w_full()
            .h(px(hero_h))
            .bg(t.bg_well)
            .overflow_hidden()
            .flex()
            .items_center()
            .justify_center();
        if let Some(image) = hero_img {
            hero = hero.child(img(image).size_full().object_fit(ObjectFit::Cover));
        } else {
            hero = hero.child(
                svg()
                    .data(TELEVISION)
                    .size(px(34.))
                    .text_color(t.text_muted),
            );
        }
        if hidden {
            let toggle_btn = HikButton::new("synopsis-eye-reveal", "Reveal thumbnail")
                .icon(EYE)
                .small(true)
                .tooltip(HikTooltip::new("Reveal thumbnail"))
                .on_click(cx.listener(move |v, _, _, cx| v.toggle_reveal(&ep_id_toggle, cx)));
            hero = hero.child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .rounded_full()
                            .bg(rgba(0x0c0d14c0))
                            .border_1()
                            .border_color(white().opacity(0.22))
                            .p(px(5.))
                            .child(toggle_btn),
                    ),
            );
        } else if hide_spoilers && !ep.played {
            let toggle_btn = HikButton::new("synopsis-eye-hide", "Blur thumbnail")
                .icon(EYE_SLASH)
                .small(true)
                .tooltip(HikTooltip::new("Blur thumbnail"))
                .on_click(cx.listener(move |v, _, _, cx| v.toggle_reveal(&ep_id_toggle, cx)));
            hero = hero.child(
                div()
                    .absolute()
                    .top(px(10.))
                    .right(px(10.))
                    .child(toggle_btn),
            );
        }
        if let Some(pct) = progress_pct {
            hero = hero.child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(4.))
                    .bg(black().opacity(0.55))
                    .child(
                        div()
                            .h_full()
                            .w(gpui::relative((pct / 100.0).clamp(0.0, 1.0) as f32))
                            .bg(t.slider_fill),
                    ),
            );
        }

        let play_label = if ep.resume > 0.0 {
            format!("Resume {}", watch::time(ep.resume))
        } else if ep.played {
            "Play again".into()
        } else {
            "Play Episode".into()
        };
        let sid_play = season_id.to_owned();
        let play_btn = HikButton::new("synopsis-play", play_label)
            .variant(ButtonVariant::PrimaryCta)
            .track_focus(play_focus)
            .on_click(cx.listener(move |v, _, w, cx| {
                v.shell.overlays().dismiss(w, cx);
                v.open_episode(&sid_play, index, w, cx);
            }));
        let close_btn = HikButton::new("synopsis-close", "Close")
            .track_focus(close_focus)
            .on_click(cx.listener(|v, _, w, cx| {
                v.shell.overlays().dismiss(w, cx);
                cx.notify();
            }));
        let dismiss_x = HikButton::new("synopsis-dismiss", "Close")
            .icon(CLOSE_X)
            .small(true)
            .tooltip(HikTooltip::new("Close"))
            .on_click(cx.listener(|v, _, w, cx| {
                v.shell.overlays().dismiss(w, cx);
                cx.notify();
            }));

        let status_pill = if let Some(pct) = progress_pct {
            Some(
                HikStatusPill::new("synopsis-status", format!("{pct:.0}% watched"))
                    .tone(StatusTone::Accent),
            )
        } else if ep.played {
            Some(HikStatusPill::new("synopsis-status", "Watched").tone(StatusTone::Ok))
        } else {
            None
        };

        let body = div()
            .w_full()
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .font_family("Geist Mono")
                                            .text_size(px(11.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(t.slider_accent)
                                            .child(code),
                                    )
                                    .children(status_pill),
                            )
                            .child(
                                div()
                                    .text_size(px(17.))
                                    .line_height(px(22.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(t.text_primary)
                                    .child(title),
                            ),
                    )
                    .child(dismiss_x),
            )
            .when(!meta.is_empty(), |col| {
                col.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.text_secondary)
                        .child(ratings::highlighted(meta, rating_len, t.id.is_light())),
                )
            })
            .child(
                HikScrollArea::new("synopsis-scroll", scroll)
                    .max_height(px(180.))
                    .fade_bg(bg)
                    .consume_boundary_scroll(true)
                    .content(
                        div()
                            .w_full()
                            .text_size(px(13.5))
                            .line_height(px(21.))
                            .text_color(t.text_secondary)
                            .child(synopsis),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .pt(px(6.))
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(8.))
                    .child(close_btn)
                    .child(play_btn),
            );

        let card = div()
            .id("episode-synopsis-dialog")
            .debug_selector(|| "episode-synopsis-dialog".into())
            .w(px(card_w))
            .rounded(px(14.))
            .overflow_hidden()
            .bg(bg)
            .border_1()
            .border_color(t.border)
            .shadow(t.float_shadows())
            .flex()
            .flex_col()
            .child(hero)
            .child(body);

        Panel::new(
            card,
            FocusTrap::new([play_focus.clone(), close_focus.clone()]),
        )
    }

    fn episodes_section(
        &self,
        scene: &SeriesScene,
        t: &HikTheme,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let mut section = div()
            .debug_selector(|| "series-episodes".into())
            .w_full()
            .min_w_0()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(14.));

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

        section = section.child(self.season_header(scene, t, cx));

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
        let (cols, card_w, card_h) = episode_grid_layout(scene.width, self.shell.is_compact());
        let dt = {
            let mut hover_state = scene.hover_play.borrow_mut();
            let now = std::time::Instant::now();
            hover_state
                .last_anim
                .replace(now)
                .map_or(0.016, |prev| {
                    now.saturating_duration_since(prev).as_secs_f32()
                })
                .clamp(0.001, 0.05)
        };
        let mut grid = div().w_full().flex().flex_col().gap(px(14.));
        for (row_idx, chunk) in episodes.chunks(cols).enumerate() {
            let mut row = div().w_full().flex().items_start().gap(px(14.));
            for (offset, ep) in chunk.iter().enumerate() {
                let idx = row_idx * cols + offset;
                row = row.child(self.episode_card(
                    scene,
                    season,
                    season_id,
                    idx,
                    ep,
                    Some(idx) == preferred_idx,
                    card_w,
                    card_h,
                    dt,
                    t,
                    w,
                    cx,
                ));
            }
            grid = grid.child(row);
        }
        section.child(grid)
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
            .min_w_0()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(10.))
            .text_color(t.text_primary)
            .child(self.series_probe(scene, cx))
            .child(self.series_hero(scene, &t, w, cx))
            .children(self.warning(cx))
            .child(self.episodes_section(scene, &t, w, cx));

        self.align_series_canvas(body, &t).into_any_element()
    }
}

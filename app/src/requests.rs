//! Recent Seerr requests with live download progress bars rendered with HIK controls.
use super::*;
use crate::seerr::RequestEntry;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum RequestFilter {
    #[default]
    All,
    Downloading,
    Pending,
    Available,
}

#[derive(Clone, Debug)]
struct HydratedMeta {
    title: String,
    year: String,
    poster: String,
}

#[derive(Clone, Debug)]
struct RequestRow {
    entry: RequestEntry,
    meta: Option<HydratedMeta>,
}

pub(crate) struct Requests {
    items: Vec<RequestRow>,
    meta_cache: HashMap<(bool, u64), HydratedMeta>,
    posters: HashMap<String, artwork::Artwork>,
    loading: bool,
    error: Option<String>,
    generation: u64,
    filter: RequestFilter,
    filter_control: Entity<HikSegmentedControl>,
    canvas_width: f32,
}

impl Requests {
    pub(crate) fn new(cx: &mut Context<Session>) -> Self {
        let filter_control = cx.new(|cx| {
            HikSegmentedControl::new(
                "requests-filter",
                "Filter requests",
                [
                    ("all", "All"),
                    ("downloading", "Downloading"),
                    ("pending", "Pending"),
                    ("available", "Available"),
                ]
                .into_iter()
                .map(|(id, label)| SegmentedItem {
                    id: id.into(),
                    label: label.into(),
                    elem_id: format!("req-filter-{id}").into(),
                    width: None,
                })
                .collect(),
                "all",
                cx,
            )
            .role(SegmentedRole::ValueSelection)
        });
        cx.subscribe(&filter_control, |v, _, e: &SegmentedChanged, cx| {
            v.requests.filter = match e.id.as_ref() {
                "downloading" => RequestFilter::Downloading,
                "pending" => RequestFilter::Pending,
                "available" => RequestFilter::Available,
                _ => RequestFilter::All,
            };
            cx.notify();
        })
        .detach();
        Self {
            items: Vec::new(),
            meta_cache: HashMap::new(),
            posters: HashMap::new(),
            loading: false,
            error: None,
            generation: 0,
            filter: RequestFilter::All,
            filter_control,
            canvas_width: 820.,
        }
    }

    pub(crate) fn is_loading(&self) -> bool {
        self.loading
    }

    pub(crate) fn invalidate(&mut self, cx: &mut App) {
        self.generation = self.generation.wrapping_add(1);
        self.items.clear();
        self.meta_cache.clear();
        self.loading = false;
        self.error = None;
        for (_, art) in self.posters.drain() {
            art.release(cx);
        }
    }
}

fn short_date(iso: &str) -> String {
    let date = iso.split('T').next().unwrap_or(iso);
    let mut parts = date.split('-');
    let (Some(y), Some(m), Some(d)) = (parts.next(), parts.next(), parts.next()) else {
        return String::new();
    };
    let months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    if let (Ok(month @ 1..=12), Ok(day @ 1..=31)) = (m.parse::<usize>(), d.parse::<usize>()) {
        format!("{day} {} {y}", months[month - 1])
    } else {
        date.to_owned()
    }
}

fn status_badge(entry: &RequestEntry) -> (&'static str, StatusTone) {
    if entry.download_progress().is_some() {
        return ("Downloading", StatusTone::Accent);
    }
    match entry.status {
        3 => ("Declined", StatusTone::Danger),
        4 => ("Failed", StatusTone::Danger),
        1 => ("Pending", StatusTone::Warn),
        _ => match entry.media_status {
            5 => ("Available", StatusTone::Ok),
            4 => ("Partial", StatusTone::Ok),
            3 => ("Processing", StatusTone::Accent),
            2 => ("Requested", StatusTone::Warn),
            6 => ("Blocked", StatusTone::Danger),
            7 => ("Deleted", StatusTone::Danger),
            _ if entry.status == 5 => ("Completed", StatusTone::Ok),
            _ => ("Approved", StatusTone::Accent),
        },
    }
}

fn format_eta(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    // Radarr/Sonarr typically emit "HH:MM:SS" or "d.HH:MM:SS"
    let parts: Vec<&str> = trimmed.split(':').collect();
    if parts.len() == 3
        && let (Ok(h), Ok(m)) = (parts[0].parse::<u32>(), parts[1].parse::<u32>())
    {
        if h > 0 {
            return format!("{h}h {m}m left");
        }
        if m > 0 {
            return format!("{m}m left");
        }
        return "< 1m left".into();
    }
    trimmed.to_owned()
}

fn season_summary(seasons: &[u32]) -> String {
    match seasons {
        [] => String::new(),
        [one] => format!("Season {one}"),
        many => format!("{} seasons", many.len()),
    }
}

impl Session {
    pub(crate) fn open_requests(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.page == PageId::Discovery {
            self.discovery.offset = self.discovery.scroll.offset();
        }
        self.details.clear(cx);
        // Details can open this page from another tab.
        self.discovery
            .nav
            .update(cx, |nav, cx| nav.set_selected("requests", cx));
        self.go(PageId::Requests, cx);
        w.focus(&self.shell.focus_handle(cx), cx);
        self.refresh_requests(w, cx);
    }

    pub(crate) fn refresh_requests(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(client) = self.catalog.current().map(|c| c.client.clone()) else {
            self.requests.items.clear();
            self.requests.loading = false;
            self.requests.error = None;
            cx.notify();
            return;
        };
        self.requests.generation = self.requests.generation.wrapping_add(1);
        let generation = self.requests.generation;
        self.requests.loading = true;
        self.requests.error = None;
        let cached = self.requests.meta_cache.clone();
        let existing_posters: std::collections::HashSet<String> =
            self.requests.posters.keys().cloned().collect();
        let executor = cx.background_executor().clone();
        let renderer = cx.svg_renderer();
        cx.notify();

        cx.spawn_in(w, async move |this, cx| {
            let fetched = executor
                .spawn(async move {
                    let entries = client.requests_page(30, 0)?;
                    let mut missing_keys: Vec<(bool, u64)> = Vec::new();
                    for e in &entries {
                        let key = (e.tv, e.tmdb_id);
                        if !cached.contains_key(&key) && !missing_keys.contains(&key) {
                            missing_keys.push(key);
                        }
                    }
                    let hydrated: HashMap<(bool, u64), HydratedMeta> =
                        std::thread::scope(|scope| {
                            let handles: Vec<_> = missing_keys
                                .into_iter()
                                .map(|(tv, tmdb)| {
                                    let client = &client;
                                    scope.spawn(move || {
                                        let info = if tv {
                                            client.series(tmdb).ok()?
                                        } else {
                                            client.movie(tmdb).ok()?
                                        };
                                        Some((
                                            (tv, tmdb),
                                            HydratedMeta {
                                                title: info.movie.title,
                                                year: info
                                                    .movie
                                                    .date
                                                    .get(..4)
                                                    .unwrap_or("")
                                                    .to_owned(),
                                                poster: info.movie.poster,
                                            },
                                        ))
                                    })
                                })
                                .collect();
                            handles
                                .into_iter()
                                .filter_map(|h| h.join().ok().flatten())
                                .collect()
                        });
                    let mut poster_paths: Vec<String> = Vec::new();
                    for e in &entries {
                        let key = (e.tv, e.tmdb_id);
                        let poster = hydrated
                            .get(&key)
                            .or_else(|| cached.get(&key))
                            .map(|m| m.poster.as_str())
                            .unwrap_or("");
                        if !poster.is_empty()
                            && !existing_posters.contains(poster)
                            && !poster_paths.contains(&poster.to_owned())
                        {
                            poster_paths.push(poster.to_owned());
                        }
                    }
                    let decoded_posters: Vec<(String, artwork::Artwork)> =
                        std::thread::scope(|scope| {
                            let handles: Vec<_> = poster_paths
                                .into_iter()
                                .take(24)
                                .map(|path| {
                                    let client = &client;
                                    let renderer = renderer.clone();
                                    scope.spawn(move || {
                                        let bytes = client.art(&path, 185).ok()?;
                                        let art = artwork::Artwork::decode(bytes, renderer)?;
                                        Some((path, art))
                                    })
                                })
                                .collect();
                            handles
                                .into_iter()
                                .filter_map(|h| h.join().ok().flatten())
                                .collect()
                        });
                    Ok::<_, String>((entries, hydrated, decoded_posters))
                })
                .await;

            let _ = cx.update(|_, cx| {
                let _ = this.update(cx, |v, cx| {
                    if v.requests.generation != generation {
                        if let Ok((_, _, posters)) = fetched {
                            for (_, art) in posters {
                                art.release(cx);
                            }
                        }
                        return;
                    }
                    v.requests.loading = false;
                    match fetched {
                        Ok((entries, hydrated, posters)) => {
                            let active_keys: std::collections::HashSet<(bool, u64)> =
                                entries.iter().map(|e| (e.tv, e.tmdb_id)).collect();
                            for (k, meta) in hydrated {
                                v.requests.meta_cache.insert(k, meta);
                            }
                            v.requests.meta_cache.retain(|k, _| active_keys.contains(k));
                            for (path, art) in posters {
                                if let Some(prev) = v.requests.posters.insert(path, art) {
                                    prev.release(cx);
                                }
                            }
                            let active_posters: std::collections::HashSet<String> = v
                                .requests
                                .meta_cache
                                .values()
                                .filter(|m| !m.poster.is_empty())
                                .map(|m| m.poster.clone())
                                .collect();
                            v.requests.posters.retain(|path, art| {
                                let keep = active_posters.contains(path);
                                if !keep {
                                    art.release(cx);
                                }
                                keep
                            });
                            v.requests.items = entries
                                .into_iter()
                                .map(|entry| {
                                    let meta = v
                                        .requests
                                        .meta_cache
                                        .get(&(entry.tv, entry.tmdb_id))
                                        .cloned();
                                    RequestRow { entry, meta }
                                })
                                .collect();
                        }
                        Err(err) => v.requests.error = Some(err),
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    pub(crate) fn requests_screen(
        &self,
        t: &HikTheme,
        _w: &Window,
        cx: &Context<Self>,
    ) -> ShellContent<'static> {
        ShellContent::new(self.requests_body(t, cx))
    }

    pub(crate) fn requests_body(
        &self,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let req = &self.requests;
        let owner = cx.weak_entity();
        let current_width = req.canvas_width;
        let measure = gpui::canvas(
            move |bounds, w, cx| {
                let width = bounds.size.width.as_f32();
                if width > 180. && (width - current_width).abs() > 2. {
                    let owner = owner.clone();
                    w.defer(cx, move |_, cx| {
                        let _ = owner.update(cx, |v, cx| {
                            if (v.requests.canvas_width - width).abs() > 2. {
                                v.requests.canvas_width = width;
                                cx.notify();
                            }
                        });
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .top_0()
        .left_0()
        .right_0()
        .h(px(0.));

        let mut root = div()
            .id("requests-page")
            .role(gpui::Role::Group)
            .aria_label("Requests")
            .relative()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(14.))
            .text_color(t.text_primary)
            .child(measure);

        if self.catalog.current().is_none() {
            return root.child(
                HikEmptyState::new("requests-setup", "Connect Seerr to view requests")
                    .description(
                        "Sign in to Seerr in Settings to track recent requests and active download progress.",
                    )
                    .action(
                        HikButton::new("requests-open-settings", "Open Seerr settings")
                            .variant(ButtonVariant::PrimaryCta)
                            .on_click(cx.listener(|v, _, w, cx| v.connection_settings(w, cx))),
                    ),
            );
        }

        let downloading_count = req
            .items
            .iter()
            .filter(|r| r.entry.download_progress().is_some())
            .count();

        let toolbar = Page::row()
            .min_h(px(36.))
            .justify_between()
            .child(req.filter_control.clone())
            .when(downloading_count > 0, |el| {
                el.child(
                    HikStatusPill::new(
                        "requests-dl-count",
                        format!("{downloading_count} downloading"),
                    )
                    .tone(StatusTone::Accent),
                )
            });
        root = root.child(toolbar);

        if let Some(err) = &req.error {
            root =
                root.child(HikBanner::new("requests-error", err.clone()).tone(BannerTone::Danger));
        }

        if req.loading && req.items.is_empty() {
            return root.child(browse::loading_bar(
                "requests-loading",
                "Loading recent requests",
                t,
            ));
        }

        let visible: Vec<&RequestRow> = req
            .items
            .iter()
            .filter(|row| match req.filter {
                RequestFilter::All => true,
                RequestFilter::Downloading => row.entry.download_progress().is_some(),
                RequestFilter::Pending => {
                    row.entry.status == 1
                        || row.entry.media_status == 2
                        || row.entry.media_status == 3
                }
                RequestFilter::Available => {
                    row.entry.media_status == 5
                        || row.entry.media_status == 4
                        || row.entry.status == 5
                }
            })
            .collect();

        if visible.is_empty() {
            let empty = if req.items.is_empty() {
                HikEmptyState::new("requests-empty", "No recent requests")
                    .description("Requests sent from Discovery or Details will appear here with download progress.")
            } else {
                HikEmptyState::new("requests-empty-filter", "No matching requests")
                    .description("Switch the filter above to see other requests.")
            };
            return root.child(empty);
        }

        let gap = 12.;
        let (cols, raw_card_w) = crate::browse::dynamic_grid(current_width, 302., 240., 460., gap);
        let card_w = if cols == 1 && current_width.is_finite() && current_width > 0. {
            current_width.floor().max(240.)
        } else {
            raw_card_w
        };
        let mut cards = Vec::with_capacity(visible.len());
        for row in visible {
            let e = &row.entry;
            let (badge_label, tone) = status_badge(e);
            let title = row
                .meta
                .as_ref()
                .map(|m| m.title.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    format!("{} #{}", if e.tv { "TV Show" } else { "Movie" }, e.tmdb_id)
                });
            let year = row.meta.as_ref().map(|m| m.year.as_str()).unwrap_or("");
            let poster = row.meta.as_ref().and_then(|m| req.posters.get(&m.poster));
            let seasons = season_summary(&e.seasons);
            let date = short_date(&e.created_at);
            let sub_parts: Vec<&str> = [
                if e.tv { "TV" } else { "Movie" },
                year,
                seasons.as_str(),
                if e.is_4k { "4K" } else { "" },
                e.requested_by.as_str(),
                date.as_str(),
            ]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect();
            let subtitle = sub_parts.join("  ·  ");
            let progress = e.download_progress();
            let tmdb = e.tmdb_id;
            let tv = e.tv;

            let poster_box = match poster {
                Some(art) => div()
                    .w(px(46.))
                    .h(px(66.))
                    .flex_none()
                    .rounded(px(7.))
                    .overflow_hidden()
                    .child(
                        gpui::img(art.image.clone())
                            .size_full()
                            .object_fit(gpui::ObjectFit::Cover),
                    ),
                None => div()
                    .w(px(46.))
                    .h(px(66.))
                    .flex_none()
                    .rounded(px(7.))
                    .bg(t.bg_well)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(logo::mark(22.)),
            };

            let mut info_col = div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(5.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(14.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(t.text_primary)
                                .child(title.clone()),
                        )
                        .child(
                            HikStatusPill::new(format!("req-status-{}", e.id), badge_label)
                                .tone(tone),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .truncate()
                        .text_size(px(12.))
                        .text_color(t.text_secondary)
                        .child(subtitle),
                );

            if let Some((pct, eta, active)) = progress {
                let eta_str = format_eta(&eta);
                let label = if !eta_str.is_empty() {
                    format!("{pct:.0}% · {eta_str}")
                } else if active > 1 {
                    format!("{pct:.0}% · {active} files")
                } else {
                    format!("{pct:.0}%")
                };
                info_col = info_col.child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .pt(px(2.))
                        .child(
                            div().flex_1().min_w_0().child(
                                HikProgressBar::new(
                                    format!("req-prog-{}", e.id),
                                    format!("Download progress for {title}"),
                                )
                                .value(pct),
                            ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .font_family("Geist Mono")
                                .text_size(px(11.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_primary)
                                .child(label),
                        ),
                );
            }

            let mut card = HikInteractiveCard::new(format!("req-card-{}", e.id), px(card_w))
                .radius(px(10.))
                .tint(CardTint::Off)
                .aria_label(format!("{title} · {badge_label}"))
                .content(
                    div()
                        .w_full()
                        .p(px(10.))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(poster_box)
                        .child(info_col),
                )
                .on_click(cx.listener(move |v, _, w, cx| {
                    v.open_pick(tmdb, tv, None, w, cx);
                }));
            if let Some(accent) = poster.and_then(|p| p.accent) {
                card = card.glow_accent(accent);
            }
            cards.push(card);
        }

        let mut list = div().w_full().min_w_0().flex().flex_col().gap(px(gap));
        let mut iter = cards.into_iter();
        loop {
            let batch: Vec<_> = iter.by_ref().take(cols).collect();
            if batch.is_empty() {
                break;
            }
            list = list.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_start()
                    .gap(px(gap))
                    .children(batch),
            );
        }

        root.child(list)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seerr::parse_request_entries;
    use serde_json::json;

    #[test]
    fn badges_match_seerr_media_states() {
        for (media_status, label) in [
            (2, "Requested"),
            (3, "Processing"),
            (4, "Partial"),
            (5, "Available"),
            (6, "Blocked"),
            (7, "Deleted"),
        ] {
            let payload = json!({"results":[{
                "id":10, "status":2, "type":"movie",
                "media":{"tmdbId":550, "mediaType":"movie", "status":media_status}
            }]});
            let entry = &parse_request_entries(&payload).unwrap()[0];
            let (badge, tone) = status_badge(entry);
            assert_eq!(badge, label);
            assert_eq!(tone == StatusTone::Danger, media_status >= 6, "{label}");
        }
    }

    #[test]
    fn parses_seerr_download_progress_and_4k_queue() {
        let payload = json!({
            "results": [
                {
                    "id": 10,
                    "status": 2,
                    "type": "movie",
                    "is4k": true,
                    "createdAt": "2026-12-15T10:00:00.000Z",
                    "requestedBy": { "displayName": "Alex" },
                    "media": {
                        "tmdbId": 550,
                        "mediaType": "movie",
                        "status": 1,
                        "status4k": 3,
                        "downloadStatus": [],
                        "downloadStatus4k": [
                            { "size": 10000.0, "sizeLeft": 3200.0, "status": "downloading", "timeLeft": "00:12:00", "title": "Movie.4K" }
                        ]
                    }
                }
            ]
        });
        let entries = parse_request_entries(&payload).unwrap();
        assert_eq!(entries.len(), 1);
        let (pct, eta, active) = entries[0].download_progress().unwrap();
        assert!((pct - 68.0).abs() < 0.01);
        assert_eq!(eta, "00:12:00");
        assert_eq!(active, 1);
        assert_eq!(format_eta(&eta), "12m left");
        assert_eq!(short_date(&entries[0].created_at), "15 Dec 2026");
    }
}

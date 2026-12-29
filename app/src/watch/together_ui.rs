//! Watch Together (Jellyfin SyncPlay) dialog UI, session lifecycle, and directive dispatcher.
use super::{
    syncplay::{IntermissionReady, SyncDirective, TrailerHold, WatchTogether},
    *,
};
use crate::jellyfin::syncplay::{GroupState, SyncPlayGroup};
use gpui::{Role, ScrollHandle};
use hik_gpui::{
    foundation::{
        focus::FocusTrap,
        overlay::{Layer, OverlayKind, Panel},
    },
    widgets::{
        BannerTone, ButtonVariant, HikBanner, HikButton, HikScrollArea, HikSpinner, HikTextInput,
    },
};
use std::rc::Rc;

const USERS_THREE: &[u8] = include_bytes!("../../../artwork/phosphor/users-three.svg");

pub(crate) struct WatchTogetherUi {
    pub(crate) room: Option<WatchTogether>,
    pub(crate) loading_item: Option<String>,
    pub(crate) pending_room_load: bool,
    layer: std::rc::Weak<()>,
    selected_server: usize,
    groups: Vec<SyncPlayGroup>,
    loading_groups: bool,
    busy: bool,
    error: Option<String>,
    group_name: Entity<HikTextInput>,
    poll_task: Option<gpui::Task<()>>,
    load_gen: u64,
}

impl WatchTogetherUi {
    pub(crate) fn new(cx: &mut Context<Session>) -> Self {
        let group_name = cx.new(|cx| {
            HikTextInput::new(
                "watch-together-group-name",
                "Group name",
                "",
                "Movie Night",
                cx,
            )
        });
        Self {
            room: None,
            loading_item: None,
            pending_room_load: false,
            layer: std::rc::Weak::new(),
            selected_server: 0,
            groups: Vec::new(),
            loading_groups: false,
            busy: false,
            error: None,
            group_name,
            poll_task: None,
            load_gen: 0,
        }
    }

    pub(crate) fn active(&self) -> bool {
        self.room.is_some()
    }

    pub(crate) fn leave_for_quit(&mut self) {
        self.poll_task = None;
        self.loading_item = None;
        if let Some(mut room) = self.room.take() {
            room.leave();
        }
    }

    pub(crate) fn on_server_removed(&mut self, server_id: &str) -> bool {
        if self
            .room
            .as_ref()
            .is_some_and(|room| room.server.id == server_id)
        {
            self.leave_for_quit();
            return true;
        }
        false
    }
}

fn group_state_label(state: GroupState) -> &'static str {
    match state {
        GroupState::Idle => "Idle",
        GroupState::Waiting => "Waiting",
        GroupState::Paused => "Paused",
        GroupState::Playing => "Playing",
    }
}

impl Session {
    pub(crate) fn watch_together_active(&self) -> bool {
        self.watch_together.active()
    }

    pub(crate) fn watch_together_toolbar_label(&self) -> String {
        if let Some(room) = &self.watch_together.room {
            let count = room.group.participants.len().max(1);
            format!("Watch Together ({count})")
        } else {
            "Watch Together".into()
        }
    }

    pub(crate) fn watch_together_hud_badge(&self) -> Option<gpui::Div> {
        let room = self.watch_together.room.as_ref()?;
        let count = room.group.participants.len().max(1);
        let status = room.status_label();
        let label = format!("{} · {count} · {status}", room.group.group_name);
        Some(
            div()
                .debug_selector(|| "watch-together-hud-badge".into())
                .px(px(10.))
                .py(px(5.))
                .rounded_full()
                .bg(gpui::rgba(0x0d0e14cc))
                .border_1()
                .border_color(white().opacity(0.2))
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(11.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(white().opacity(0.92))
                .child(
                    gpui::svg()
                        .data(USERS_THREE)
                        .size(px(13.))
                        .text_color(gpui::rgb(0xf6c453)),
                )
                .child(label),
        )
    }

    pub(crate) fn open_watch_together_dialog(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.watch_together.layer.strong_count() > 0 {
            self.close_watch_together_dialog(w, cx);
            return;
        }
        let servers = self.library.servers();
        if servers.is_empty() {
            self.fail("Connect a Jellyfin server first to use Watch Together.", cx);
            return;
        }
        if self.watch_together.selected_server >= servers.len() {
            self.watch_together.selected_server = 0;
        }
        if self
            .watch_together
            .group_name
            .read(cx)
            .text()
            .trim()
            .is_empty()
            && let Some(server) = servers.get(self.watch_together.selected_server)
        {
            let default_name = if !server.username().trim().is_empty() {
                format!("{}’s Watch Party", server.username().trim())
            } else {
                "Movie Night".into()
            };
            self.watch_together
                .group_name
                .update(cx, |input, cx| input.set_text(default_name, cx));
        }
        self.watch_together.error = None;
        if self.watch_together.room.is_none() {
            self.refresh_watch_together_groups(cx);
        }

        let close = cx.focus_handle().tab_stop(true);
        let scroll = ScrollHandle::new();
        let token = Rc::new(());
        self.watch_together.layer = Rc::downgrade(&token);
        self.shell.overlays().clone().present(
            Layer::new(OverlayKind::Dialog, close.clone(), w.focused(cx)),
            w,
            cx,
            move |v, _, w, cx| {
                let _keep_alive = &token;
                v.watch_together_panel(w, &close, &scroll, cx)
            },
        );
        cx.notify();
    }

    pub(crate) fn close_watch_together_dialog(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.watch_together.layer.strong_count() > 0
            && self.shell.overlays().is_open(cx.entity_id(), cx)
        {
            self.shell.overlays().dismiss(w, cx);
        }
        self.watch_together.layer = std::rc::Weak::new();
        cx.notify();
    }

    pub(crate) fn refresh_watch_together_groups(&mut self, cx: &mut Context<Self>) {
        let servers = self.library.servers();
        let Some(server) = servers
            .get(self.watch_together.selected_server)
            .or_else(|| servers.first())
            .cloned()
        else {
            return;
        };
        let server_id = server.id.clone();
        self.watch_together.loading_groups = true;
        self.watch_together.error = None;
        let worker = cx.background_executor().clone();
        cx.spawn(async move |this, cx| {
            let result = worker.spawn(async move { server.syncplay_list() }).await;
            let _ = this.update(cx, |v, cx| {
                let current_id = v
                    .library
                    .servers()
                    .get(v.watch_together.selected_server)
                    .map(|s| s.id.clone());
                if current_id.as_deref() != Some(server_id.as_str()) {
                    return;
                }
                v.watch_together.loading_groups = false;
                match result {
                    Ok(groups) => {
                        v.watch_together.groups = groups;
                        v.watch_together.error = None;
                    }
                    Err(err) => {
                        v.watch_together.groups.clear();
                        v.watch_together.error = Some(err);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn create_watch_together_group(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.watch_together.busy {
            return;
        }
        let servers = self.library.servers();
        let Some(server) = servers
            .get(self.watch_together.selected_server)
            .or_else(|| servers.first())
            .cloned()
        else {
            return;
        };
        let mut name = self
            .watch_together
            .group_name
            .read(cx)
            .text()
            .trim()
            .to_owned();
        if name.is_empty() {
            name = "Movie Night".into();
        }
        let active_play = self
            .watch
            .identity
            .as_ref()
            .filter(|(sid, _)| sid == &server.id && self.watch.engine.is_some())
            .map(|(_, item_id)| (item_id.clone(), self.watch.state.position.max(0.)));

        self.watch_together.busy = true;
        self.watch_together.error = None;
        let worker = cx.background_executor().clone();
        cx.spawn_in(w, async move |this, cx| {
            let result: Result<
                (Server, SyncPlayGroup, crate::jellyfin::socket::SyncSocket),
                String,
            > = worker
                .spawn(async move {
                    let _ = server.syncplay_report_capabilities();
                    let socket = server.syncplay_socket()?;
                    let group = server.syncplay_new(&name)?;
                    Ok((server, group, socket))
                })
                .await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |v, cx| {
                    v.watch_together.busy = false;
                    match result {
                        Ok((server, group, socket)) => {
                            let group_name = group.group_name.clone();
                            let room = WatchTogether::connect(server, group, socket);
                            if let Some((item_id, pos)) = active_play {
                                room.set_new_queue(vec![item_id], 0, pos);
                            }
                            v.watch_together.room = Some(room);
                            v.watch_together.error = None;
                            v.start_watch_together_poll(w, cx);
                            v.close_watch_together_dialog(w, cx);
                            v.push_watch_together_toast(
                                format!("Created Watch Together group “{group_name}”"),
                                ToastTone::Ok,
                                cx,
                            );
                        }
                        Err(err) => {
                            v.watch_together.error = Some(err);
                            cx.notify();
                        }
                    }
                });
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn join_watch_together_group(
        &mut self,
        group: SyncPlayGroup,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.watch_together.busy {
            return;
        }
        let servers = self.library.servers();
        let Some(server) = servers
            .get(self.watch_together.selected_server)
            .or_else(|| servers.first())
            .cloned()
        else {
            return;
        };
        let group_id = group.group_id.clone();
        let group_name = group.group_name.clone();
        self.watch_together.busy = true;
        self.watch_together.error = None;
        let worker = cx.background_executor().clone();
        cx.spawn_in(w, async move |this, cx| {
            let result: Result<
                (Server, SyncPlayGroup, crate::jellyfin::socket::SyncSocket),
                String,
            > = worker
                .spawn(async move {
                    let _ = server.syncplay_report_capabilities();
                    let socket = server.syncplay_socket()?;
                    server.syncplay_join(&group_id)?;
                    Ok((server, group, socket))
                })
                .await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |v, cx| {
                    v.watch_together.busy = false;
                    match result {
                        Ok((server, group, socket)) => {
                            v.watch_together.room =
                                Some(WatchTogether::connect(server, group, socket));
                            v.watch_together.error = None;
                            v.start_watch_together_poll(w, cx);
                            v.close_watch_together_dialog(w, cx);
                            v.push_watch_together_toast(
                                format!("Joined Watch Together group “{group_name}”"),
                                ToastTone::Ok,
                                cx,
                            );
                        }
                        Err(err) => {
                            v.watch_together.error = Some(err);
                            cx.notify();
                        }
                    }
                });
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn leave_watch_together_group(&mut self, cx: &mut Context<Self>) {
        self.watch_together.poll_task = None;
        self.watch_together.loading_item = None;
        if let Some(mut room) = self.watch_together.room.take() {
            let name = room.group.group_name.clone();
            room.leave();
            // Reset player speed back to 1x if drift correction nudged it.
            if let Some(engine) = &self.watch.engine {
                engine.speed(1.0);
            }
            self.push_watch_together_toast(
                format!("Left Watch Together group “{name}”"),
                ToastTone::Neutral,
                cx,
            );
        }
        cx.notify();
    }

    pub(crate) fn queue_current_playback_in_group(&mut self, cx: &mut Context<Self>) {
        let Some(room) = &self.watch_together.room else {
            return;
        };
        let Some((server_id, item_id)) = self.watch.identity.as_ref() else {
            return;
        };
        if server_id != &room.server.id {
            self.push_watch_together_toast(
                "Current playback is on a different Jellyfin server than your Watch Together group."
                    .into(),
                ToastTone::Warn,
                cx,
            );
            return;
        }
        let pos = self.watch.state.position.max(0.);
        room.set_new_queue(vec![item_id.clone()], 0, pos);
        self.push_watch_together_toast(
            "Shared current title with the group.".into(),
            ToastTone::Ok,
            cx,
        );
        cx.notify();
    }

    pub(crate) fn push_watch_together_toast(
        &mut self,
        msg: String,
        tone: ToastTone,
        cx: &mut Context<Self>,
    ) {
        self.alerts.host.update(cx, |h, cx| {
            h.push_with_options(Some("watch-together".into()), msg, tone, 3600, cx)
        });
    }

    pub(crate) fn start_watch_together_poll(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let timer = cx.background_executor().clone();
        self.watch_together.poll_task = Some(cx.spawn_in(w, async move |this, cx| {
            loop {
                timer.timer(Duration::from_millis(80)).await;
                let keep = cx
                    .update(|w, cx| {
                        this.update(cx, |v, cx| {
                            if v.quitting || !v.watch_together.active() {
                                return false;
                            }
                            v.poll_watch_together_once(w, cx);
                            v.watch_together.active()
                        })
                        .unwrap_or(false)
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    pub(crate) fn poll_watch_together_once(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let current_pos = self.watch.state.position;
        let current_paused = self.watch.state.paused || self.watch.screening.in_break();
        let current_buffering = self.watch_together.loading_item.is_some()
            || self.watch.engine.is_none()
            || self.watch.state.buffering
            || self.watch.screening.pre_show();
        let is_direct_play = self
            .watch
            .stream
            .as_ref()
            .is_none_or(|s| s.method == "DirectPlay");
        let intermission_at = self.watch.screening.intermission_mark();

        let directives = {
            let Some(room) = self.watch_together.room.as_mut() else {
                return;
            };
            room.poll_events(
                current_pos,
                current_paused,
                current_buffering,
                is_direct_play,
                intermission_at,
            )
        };
        if directives.is_empty() {
            return;
        }
        for directive in directives {
            self.apply_sync_directive(directive, w, cx);
        }
        cx.notify();
    }

    fn apply_sync_directive(
        &mut self,
        directive: SyncDirective,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match directive {
            SyncDirective::PlayAt { position_secs, .. } => {
                if self.watch.screening.pre_show() {
                    self.watch.skip_programme(true, w, cx);
                }
                if self.watch.screening.in_break() {
                    self.watch.resume_feature(cx);
                }
                if let Some(engine) = &self.watch.engine {
                    if (self.watch.state.position - position_secs).abs() > 0.5
                        && self.watch.can_seek()
                    {
                        engine.seek(
                            position_secs.clamp(0., self.watch.state.duration.max(position_secs)),
                        );
                    }
                    engine.resume();
                }
            }
            SyncDirective::PauseAt(position_secs) => {
                if let Some(engine) = &self.watch.engine {
                    engine.pause();
                    if (self.watch.state.position - position_secs).abs() > 0.5
                        && self.watch.can_seek()
                    {
                        engine.seek(
                            position_secs.clamp(0., self.watch.state.duration.max(position_secs)),
                        );
                    }
                }
            }
            SyncDirective::Seek(position_secs) => {
                self.apply_local_seek_from_sync(position_secs);
            }
            SyncDirective::SetSpeed(speed) => {
                if let Some(engine) = &self.watch.engine {
                    engine.speed(speed);
                }
            }
            SyncDirective::Stop => {
                if let Some(engine) = &self.watch.engine {
                    engine.pause();
                }
            }
            SyncDirective::LoadItem {
                item_id,
                start_position_secs,
                autoplay,
            } => {
                let already_loaded = self.watch.identity.as_ref().is_some_and(|(sid, id)| {
                    self.watch_together
                        .room
                        .as_ref()
                        .is_some_and(|r| &r.server.id == sid)
                        && id.eq_ignore_ascii_case(&item_id)
                }) && self.watch.engine.is_some();
                if already_loaded {
                    if (self.watch.state.position - start_position_secs).abs() > 1.0 {
                        self.apply_local_seek_from_sync(start_position_secs);
                    }
                    if let Some(engine) = &self.watch.engine {
                        if autoplay {
                            engine.resume();
                        } else {
                            engine.pause();
                        }
                    }
                } else {
                    self.load_watch_together_item(item_id, start_position_secs, autoplay, w, cx);
                }
            }
            SyncDirective::EnterIntermission(at) => {
                self.watch.enter_group_intermission(at, cx);
            }
            SyncDirective::ResumeFromIntermission => {
                if self.watch.screening.in_break() {
                    self.watch.resume_feature(cx);
                }
            }
            SyncDirective::Toast(message) => {
                self.push_watch_together_toast(message, ToastTone::Neutral, cx);
            }
            SyncDirective::GroupEnded(reason) => {
                self.watch_together.poll_task = None;
                self.watch_together.loading_item = None;
                self.watch_together.room = None;
                if let Some(engine) = &self.watch.engine {
                    engine.speed(1.0);
                }
                self.push_watch_together_toast(reason, ToastTone::Warn, cx);
            }
        }
    }

    fn apply_local_seek_from_sync(&mut self, seconds: f64) {
        if !seconds.is_finite() || seconds < 0. {
            return;
        }
        if self.watch.can_seek() {
            self.watch.seek_to(seconds);
        } else if !self.watch.screening.pre_show()
            && !self.watch.screening.in_break()
            && self.watch.state.duration > 0.
            && self.watch.retry.active_target().is_some()
        {
            self.watch.pending_transcode_seek = Some(seconds.clamp(0., self.watch.state.duration));
            self.watch.last_seek = Some(Instant::now());
        }
    }

    fn load_watch_together_item(
        &mut self,
        item_id: String,
        start_position_secs: f64,
        autoplay: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(server) = self.watch_together.room.as_ref().map(|r| r.server.clone()) else {
            return;
        };
        if self.watch_together.loading_item.as_deref() == Some(item_id.as_str()) {
            return;
        }
        self.watch_together.loading_item = Some(item_id.clone());
        self.watch_together.load_gen = self.watch_together.load_gen.wrapping_add(1);
        let load_gen = self.watch_together.load_gen;
        let mode = self.active_quality_mode();
        let estimate = self.library.throughput.estimate(&server.id, Instant::now());
        let request = jellyfin::StreamRequest {
            mode,
            max_bitrate_bps: jellyfin::max_bitrate_for_mode(mode, estimate),
            allow_conversion: true,
        };
        let worker = cx.background_executor().clone();
        cx.spawn_in(w, async move |this, cx| {
            let loaded: Result<(Server, Movie, jellyfin::Source, jellyfin::Stream), String> =
                worker
                    .spawn(async move {
                        let mut movie = server.item_by_id(&item_id)?;
                        movie.resume = start_position_secs.max(0.);
                        let source = movie.sources.first().cloned().ok_or_else(|| {
                            "No playable copy found for this group title.".to_owned()
                        })?;
                        let stream = match server.negotiate_stream(&movie, &source, request)? {
                            jellyfin::StreamOffer::Ready(s)
                            | jellyfin::StreamOffer::ConversionRequired { stream: s, .. } => s,
                        };
                        Ok((server, movie, source, stream))
                    })
                    .await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |v, cx| {
                    if v.watch_together.load_gen != load_gen {
                        return;
                    }
                    v.watch_together.loading_item = None;
                    match loaded {
                        Ok((server, movie, source, stream)) => {
                            let cinema = v.preferences.snapshot().cinema.enabled
                                && start_position_secs <= 0.
                                && !movie.series
                                && !movie.is_episode();
                            v.watch_together.pending_room_load = true;
                            v.launch_feature_with_options(
                                stream,
                                (server, movie, source),
                                cinema,
                                None,
                                false,
                                w,
                                cx,
                            );
                            v.watch_together.pending_room_load = false;
                            if !autoplay
                                && !v.watch.screening.pre_show()
                                && let Some(engine) = &v.watch.engine
                            {
                                engine.pause();
                            }
                        }
                        Err(err) => {
                            v.push_watch_together_toast(
                                format!("Watch Together couldn’t load title: {err}"),
                                ToastTone::Warn,
                                cx,
                            );
                        }
                    }
                });
            });
        })
        .detach();
    }

    fn watch_together_panel(
        &self,
        w: &Window,
        close: &FocusHandle,
        scroll: &ScrollHandle,
        cx: &Context<Self>,
    ) -> Panel {
        let t = &HikUiState::snapshot(cx).theme;
        let bg = if t.id.is_glass() {
            t.bg_canvas
        } else {
            t.bg_card
        };
        let mut order = vec![close.clone()];

        let mut body = div().flex().flex_col().gap(px(14.));
        if let Some(err) = &self.watch_together.error {
            body = body.child(HikBanner::new("wt-error", err.clone()).tone(BannerTone::Warn));
        }

        if let Some(room) = &self.watch_together.room {
            let status = room.status_label();
            let rtt = room.clock.rtt_ms();
            let subtitle = if rtt > 0 {
                format!("{} · {status} · {rtt} ms", room.server.name)
            } else {
                format!("{} · {status}", room.server.name)
            };
            let participants = if room.group.participants.is_empty() {
                "Just you so far".to_owned()
            } else {
                room.group.participants.join(", ")
            };
            let can_share_current = self
                .watch
                .identity
                .as_ref()
                .is_some_and(|(sid, _)| sid == &room.server.id && self.watch.engine.is_some());
            let mut info_card = div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .p(px(14.))
                .rounded(px(10.))
                .bg(t.bg_panel)
                .border_1()
                .border_color(t.border)
                .child(
                    div()
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(room.group.group_name.clone()),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.text_secondary)
                        .child(subtitle),
                )
                .child(
                    div()
                        .text_size(px(12.5))
                        .text_color(t.text_secondary)
                        .child(format!("Participants: {participants}")),
                );
            if let IntermissionReady::WaitingForMe { .. } = room.intermission {
                info_card = info_card.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.accent_warn)
                        .child("Intermission active — click I’m ready when back."),
                );
            } else if let IntermissionReady::ReadyWaitingForGroup { .. } = room.intermission {
                info_card = info_card.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.accent_ok)
                        .child("You’re ready — waiting for everyone else…"),
                );
            } else if room.trailer_hold == TrailerHold::ReadyWaitingForGroup {
                info_card = info_card.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.accent_ok)
                        .child("Trailers finished — waiting for the group…"),
                );
            }
            body = body.child(info_card);
            let mut actions = div().flex().items_center().justify_end().gap(px(8.));
            if can_share_current {
                actions = actions.child(
                    HikButton::new("wt-share-current", "Play current title for group")
                        .on_click(cx.listener(|v, _, _, cx| v.queue_current_playback_in_group(cx))),
                );
            }
            actions = actions.child(
                HikButton::new("wt-leave", "Leave group")
                    .variant(ButtonVariant::DangerSoft)
                    .on_click(cx.listener(|v, _, w, cx| {
                        v.leave_watch_together_group(cx);
                        v.close_watch_together_dialog(w, cx);
                    })),
            );
            body = body.child(actions);
        } else {
            let servers = self.library.servers();
            if servers.len() > 1 {
                let mut row = div().flex().flex_wrap().gap(px(6.));
                for (i, server) in servers.iter().enumerate() {
                    let active = i == self.watch_together.selected_server;
                    row = row.child(
                        HikButton::new(format!("wt-server-{i}"), server.name.clone())
                            .small(true)
                            .when(active, |b| b.variant(ButtonVariant::Active))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.watch_together.selected_server = i;
                                v.refresh_watch_together_groups(cx);
                            })),
                    );
                }
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_size(px(12.))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(t.text_secondary)
                                .child("Jellyfin server"),
                        )
                        .child(row),
                );
            }

            order.push(self.watch_together.group_name.focus_handle(cx));
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(t.bg_panel)
                    .border_1()
                    .border_color(t.border)
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Start a new group"),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1().child(self.watch_together.group_name.clone()))
                            .child(
                                HikButton::new("wt-create", "Create group")
                                    .variant(ButtonVariant::PrimaryCta)
                                    .disabled(self.watch_together.busy)
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        v.create_watch_together_group(w, cx)
                                    })),
                            ),
                    ),
            );

            let mut list_section = div().flex().flex_col().gap(px(8.)).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(13.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Active groups"),
                    )
                    .child(
                        HikButton::new("wt-refresh", "Refresh")
                            .small(true)
                            .disabled(self.watch_together.loading_groups)
                            .on_click(
                                cx.listener(|v, _, _, cx| v.refresh_watch_together_groups(cx)),
                            ),
                    ),
            );

            if self.watch_together.loading_groups {
                list_section = list_section.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .py(px(8.))
                        .child(HikSpinner::new("wt-loading", "Loading SyncPlay groups"))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(t.text_secondary)
                                .child("Checking Jellyfin SyncPlay groups…"),
                        ),
                );
            } else if self.watch_together.groups.is_empty() {
                list_section = list_section.child(
                    div()
                        .py(px(8.))
                        .text_size(px(12.5))
                        .text_color(t.text_secondary)
                        .child("No active SyncPlay groups on this server yet."),
                );
            } else {
                for (i, group) in self.watch_together.groups.iter().enumerate() {
                    let join_group = group.clone();
                    let members = if group.participants.is_empty() {
                        "No participants".to_owned()
                    } else {
                        group.participants.join(", ")
                    };
                    list_section = list_section.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(10.))
                            .p(px(10.))
                            .rounded(px(8.))
                            .bg(t.bg_panel)
                            .border_1()
                            .border_color(t.border)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(group.group_name.clone()),
                                    )
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.5))
                                            .text_color(t.text_secondary)
                                            .child(format!(
                                                "{} · {members}",
                                                group_state_label(group.state)
                                            )),
                                    ),
                            )
                            .child(
                                HikButton::new(format!("wt-join-{i}"), "Join")
                                    .small(true)
                                    .variant(ButtonVariant::PrimaryCta)
                                    .disabled(self.watch_together.busy)
                                    .on_click(cx.listener(move |v, _, w, cx| {
                                        v.join_watch_together_group(join_group.clone(), w, cx);
                                    })),
                            ),
                    );
                }
            }
            body = body.child(list_section);
        }

        let height = (f32::from(w.viewport_size().height) - 180.).clamp(200., 460.);
        let card = div()
            .id("watch-together-dialog")
            .debug_selector(|| "watch-together-dialog".into())
            .role(Role::Dialog)
            .aria_label("Watch Together")
            .w(px(460.))
            .max_w(gpui::relative(0.92))
            .bg(bg)
            .text_color(t.text_primary)
            .rounded(px(if t.id.is_glass() { 18. } else { 14. }))
            .overflow_hidden()
            .border_1()
            .border_color(t.border_strong)
            .shadow(t.float_shadows())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_none()
                    .px(px(18.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(t.border)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                gpui::svg()
                                    .data(USERS_THREE)
                                    .size(px(16.))
                                    .text_color(t.accent_ok),
                            )
                            .child(
                                div()
                                    .text_size(px(16.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Watch Together"),
                            ),
                    )
                    .child(
                        HikButton::new("close-watch-together", "Close")
                            .track_focus(close)
                            .on_click(
                                cx.listener(|v, _, w, cx| v.close_watch_together_dialog(w, cx)),
                            ),
                    ),
            )
            .child(
                HikScrollArea::new("watch-together-scroll", scroll)
                    .max_height(px(height))
                    .corner_radius(px(10.))
                    .fade_bg(bg)
                    .consume_boundary_scroll(true)
                    .padding_trbl(px(14.), px(18.), px(18.), px(18.))
                    .content(body),
            );
        Panel::new(card, FocusTrap::new(order))
    }
}

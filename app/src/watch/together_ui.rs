//! Watch Together (Jellyfin SyncPlay) dialog UI, session lifecycle, and directive dispatcher.
use super::{
    syncplay::{IntermissionReady, SyncDirective, TrailerHold, WatchTogether},
    *,
};
use crate::jellyfin::syncplay::{GroupState, SyncPlayGroup};
use gpui::{KeyDownEvent, Role, ScrollHandle};
use hik_gpui::{
    foundation::{
        focus::FocusTrap,
        overlay::{Layer, OverlayKind, Panel},
    },
    widgets::{BannerTone, ButtonVariant, HikBanner, HikButton, HikScrollArea, HikTextInput},
};
use std::rc::Rc;

const USERS_THREE: &[u8] = include_bytes!("../../../artwork/phosphor/users-three.svg");

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PendingRoomLoad {
    pub(crate) item_id: String,
    pub(crate) playlist_item_id: String,
    pub(crate) skip_cinema: bool,
    pub(crate) start_secs: f64,
}

impl PendingRoomLoad {
    fn matches(
        &self,
        item_id: &str,
        playlist_item_id: &str,
        skip_cinema: bool,
        start_secs: f64,
    ) -> bool {
        syncplay::same_id(&self.item_id, item_id)
            && syncplay::same_id(&self.playlist_item_id, playlist_item_id)
            && self.skip_cinema == skip_cinema
            && (self.start_secs - start_secs).abs() <= 0.5
    }
}

pub(crate) struct WatchTogetherUi {
    pub(crate) room: Option<WatchTogether>,
    pub(crate) loading_item: Option<PendingRoomLoad>,
    pub(crate) pending_room_load: bool,
    pending_server_id: Option<String>,
    layer: std::rc::Weak<()>,
    selected_server: usize,
    groups: Vec<SyncPlayGroup>,
    loading_groups: bool,
    busy: bool,
    error: Option<String>,
    group_name: Entity<HikTextInput>,
    close_focus: FocusHandle,
    settings_focus: FocusHandle,
    create_focus: FocusHandle,
    refresh_focus: FocusHandle,
    share_focus: FocusHandle,
    leave_focus: FocusHandle,
    server_focuses: Vec<FocusHandle>,
    join_focuses: Vec<FocusHandle>,
    poll_task: Option<gpui::Task<()>>,
    session_gen: u64,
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
            pending_server_id: None,
            layer: std::rc::Weak::new(),
            selected_server: 0,
            groups: Vec::new(),
            loading_groups: false,
            busy: false,
            error: None,
            group_name,
            close_focus: cx.focus_handle().tab_stop(true),
            settings_focus: cx.focus_handle().tab_stop(true),
            create_focus: cx.focus_handle().tab_stop(true),
            refresh_focus: cx.focus_handle().tab_stop(true),
            share_focus: cx.focus_handle().tab_stop(true),
            leave_focus: cx.focus_handle().tab_stop(true),
            server_focuses: Vec::new(),
            join_focuses: Vec::new(),
            poll_task: None,
            session_gen: 0,
            load_gen: 0,
        }
    }

    pub(crate) fn active(&self) -> bool {
        self.room.is_some()
    }

    fn cancel_in_flight(&mut self) {
        self.session_gen = self.session_gen.wrapping_add(1);
        self.load_gen = self.load_gen.wrapping_add(1);
        self.loading_item = None;
        self.pending_server_id = None;
        self.busy = false;
    }

    fn ensure_focus_handles(&mut self, servers: usize, groups: usize, cx: &mut Context<Session>) {
        while self.server_focuses.len() < servers {
            self.server_focuses.push(cx.focus_handle().tab_stop(true));
        }
        while self.join_focuses.len() < groups {
            self.join_focuses.push(cx.focus_handle().tab_stop(true));
        }
    }

    pub(crate) fn leave_for_quit(&mut self) {
        self.poll_task = None;
        self.cancel_in_flight();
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
        // Only cancel in-flight create/join work if it targeted the removed server.
        if self.pending_server_id.as_deref() == Some(server_id) {
            self.cancel_in_flight();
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

    /// True only when an active Watch Together group matches the current player's
    /// Jellyfin server (and active playlist item when one is assigned).
    pub(crate) fn watch_together_controls_playback(&self) -> bool {
        let Some(room) = self.watch_together.room.as_ref() else {
            return false;
        };
        if self.watch.engine.is_none() && self.watch_together.loading_item.is_none() {
            return false;
        }
        let Some((server_id, item_id)) = self.watch.identity.as_ref() else {
            return self.watch_together.loading_item.is_some();
        };
        if server_id != &room.server.id {
            return false;
        }
        room.playing_item_id
            .as_deref()
            .is_none_or(|queued| syncplay::same_id(queued, item_id))
    }

    pub(crate) fn watch_together_holding_playback(&self) -> bool {
        self.watch_together
            .room
            .as_ref()
            .is_some_and(WatchTogether::is_holding_playback)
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
        if !self.watch_together_controls_playback() {
            return None;
        }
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
        self.watch_together.ensure_focus_handles(
            servers.len(),
            self.watch_together.groups.len(),
            cx,
        );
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

        let close = self.watch_together.close_focus.clone();
        let scroll = ScrollHandle::new();
        let token = Rc::new(());
        self.watch_together.layer = Rc::downgrade(&token);
        self.shell.overlays().clone().present(
            Layer::new(OverlayKind::Dialog, close.clone(), w.focused(cx)),
            w,
            cx,
            move |v, _, w, cx| {
                let _keep_alive = &token;
                v.watch_together_panel(w, &scroll, cx)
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
                        v.watch_together.ensure_focus_handles(
                            v.library.servers().len(),
                            groups.len(),
                            cx,
                        );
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
        let server_id = server.id.clone();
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

        self.watch_together.session_gen = self.watch_together.session_gen.wrapping_add(1);
        let session_gen = self.watch_together.session_gen;
        self.watch_together.pending_server_id = Some(server_id.clone());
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
                    // syncplay_socket() awaits the authenticated WebSocket handshake before returning.
                    let socket = server.syncplay_socket()?;
                    let group = match server.syncplay_new(&name) {
                        Ok(group) => group,
                        Err(err) => {
                            socket.close();
                            return Err(err);
                        }
                    };
                    Ok((server, group, socket))
                })
                .await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |v, cx| {
                    if v.quitting || v.watch_together.session_gen != session_gen {
                        if let Ok((_, _, socket)) = result {
                            socket.close();
                        }
                        return;
                    }
                    v.watch_together.busy = false;
                    v.watch_together.pending_server_id = None;
                    let still_connected = v.library.servers().iter().any(|s| s.id == server_id);
                    match result {
                        Ok((server, group, socket)) if still_connected => {
                            let group_name = group.group_name.clone();
                            let mut room = WatchTogether::connect(server, group, socket);
                            if let Some((item_id, pos)) = active_play {
                                // Align any already-running local player to Watch Together break rules.
                                v.watch.align_screening_for_watch_together(cx);
                                if v.watch.screening.has_trailers() {
                                    room.queue_with_trailer_hold(vec![item_id], 0, 0.);
                                } else {
                                    let queue_start = if !v.watch.screening.pre_show()
                                        && !v.watch.screening.is_episode()
                                        && pos <= 0.
                                    {
                                        syncplay::SKIP_CINEMA_SENTINEL_SECS
                                    } else {
                                        pos
                                    };
                                    room.set_new_queue(vec![item_id], 0, queue_start);
                                }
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
                        Ok((_, _, socket)) => {
                            socket.close();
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
        let server_id = server.id.clone();
        let group_id = group.group_id.clone();
        let group_name = group.group_name.clone();
        self.watch_together.session_gen = self.watch_together.session_gen.wrapping_add(1);
        let session_gen = self.watch_together.session_gen;
        self.watch_together.pending_server_id = Some(server_id.clone());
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
                    // syncplay_socket() awaits the authenticated WebSocket handshake before returning.
                    let socket = server.syncplay_socket()?;
                    if let Err(err) = server.syncplay_join(&group_id) {
                        socket.close();
                        return Err(err);
                    }
                    Ok((server, group, socket))
                })
                .await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |v, cx| {
                    if v.quitting || v.watch_together.session_gen != session_gen {
                        if let Ok((_, _, socket)) = result {
                            socket.close();
                        }
                        return;
                    }
                    v.watch_together.busy = false;
                    v.watch_together.pending_server_id = None;
                    let still_connected = v.library.servers().iter().any(|s| s.id == server_id);
                    match result {
                        Ok((server, group, socket)) if still_connected => {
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
                        Ok((_, _, socket)) => {
                            socket.close();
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
        self.watch_together.cancel_in_flight();
        self.watch.pending_sync_seek = None;
        self.watch.superseded_sync_seek = None;
        self.watch.screening.clear_deferred_break_guard();
        if !self.media.switching_quality && self.watch.pending_transcode_seek.is_none() {
            self.watch.pending_switch_paused = None;
        }
        if let Some(mut room) = self.watch_together.room.take() {
            let name = room.group.group_name.clone();
            room.leave();
            if let Some(engine) = &self.watch.engine {
                engine.speed(1.0);
            }
            self.sync_reel_mute(cx);
            self.push_watch_together_toast(
                format!("Left Watch Together group “{name}”"),
                ToastTone::Neutral,
                cx,
            );
        }
        cx.notify();
    }

    pub(crate) fn queue_current_playback_in_group(&mut self, cx: &mut Context<Self>) {
        let Some((server_id, item_id)) = self.watch.identity.clone() else {
            return;
        };
        let pos = self.watch.state.position.max(0.);
        let has_trailers = self.watch.screening.has_trailers();
        let pre_show = self.watch.screening.pre_show();
        let is_episode = self.watch.screening.is_episode();
        let Some(room) = self.watch_together.room.as_mut() else {
            return;
        };
        if server_id != room.server.id {
            self.push_watch_together_toast(
                "Current playback is on a different Jellyfin server than your Watch Together group."
                    .into(),
                ToastTone::Warn,
                cx,
            );
            return;
        }
        if has_trailers {
            room.queue_with_trailer_hold(vec![item_id], 0, 0.);
        } else {
            let queue_start = if !pre_show && !is_episode && pos <= 0. {
                syncplay::SKIP_CINEMA_SENTINEL_SECS
            } else {
                pos
            };
            room.set_new_queue(vec![item_id], 0, queue_start);
        }
        self.watch.align_screening_for_watch_together(cx);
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
        if let Some(room) = &mut self.watch_together.room {
            room.set_settings(self.preferences.snapshot().syncplay);
        }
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
        self.flush_pending_sync_seek();
        let matched = self.watch_together_controls_playback();
        let current_pos = if matched {
            self.watch.state.position
        } else {
            0.
        };
        let current_paused = !matched
            || self.watch.state.paused
            || self.watch.state.ended
            || self.watch.screening.in_break();
        let (waiting_seek, has_anchor) = self
            .watch_together
            .room
            .as_ref()
            .map_or((false, false), |r| {
                (r.has_pending_seek_wait(), r.has_expected_anchor())
            });
        // Only treat an in-flight native seek as SyncPlay buffering when waiting on
        // explicit seek readiness or while genuinely paused (not during automatic
        // `PlayAt`/`DriftSeek` playback alignment, which must not send `/SyncPlay/Buffering`
        // or wipe `expected_anchor`).
        let seek_blocks_buffering = self.watch.has_seek_in_flight()
            && (waiting_seek
                || (current_paused
                    && self.watch.pending_switch_paused != Some(false)
                    && !has_anchor));
        let current_buffering = self.watch_together.loading_item.is_some()
            || (matched
                && !self.watch.state.ended
                && (self.watch.engine.is_none()
                    || self.watch.state.buffering
                    || self.watch.state.seeking
                    || seek_blocks_buffering
                    || self.media.switching_quality
                    || self.watch.pending_transcode_seek.is_some()
                    || self.watch.pending_sync_seek.is_some()
                    || self.watch.screening.pre_show()));
        let is_direct_play = self.watch.active_direct_play;
        let intermission_at = if matched {
            self.watch.screening.intermission_mark()
        } else {
            None
        };

        let (directives, state_changed) = {
            let Some(room) = self.watch_together.room.as_mut() else {
                return;
            };
            let directives = room.poll_events(
                current_pos,
                current_paused,
                current_buffering,
                is_direct_play,
                intermission_at,
            );
            let changed = room.take_state_changed();
            (directives, changed)
        };
        self.watch.hold_playback =
            self.watch_together_controls_playback() && self.watch_together_holding_playback();
        let has_scheduled_play = self
            .watch_together
            .room
            .as_ref()
            .is_some_and(|r| r.has_scheduled_play());
        for (idx, directive) in directives.iter().enumerate() {
            let later = &directives[idx + 1..];
            // Skip any LoadItem completely superseded by a later LoadItem, Stop, or GroupEnded.
            if matches!(directive, SyncDirective::LoadItem { .. })
                && later.iter().any(|d| {
                    matches!(
                        d,
                        SyncDirective::LoadItem { .. }
                            | SyncDirective::Stop
                            | SyncDirective::GroupEnded(_)
                    )
                })
            {
                continue;
            }
            let later_position_directive = later.iter().any(|d| {
                matches!(
                    d,
                    SyncDirective::PauseAt(_)
                        | SyncDirective::Seek(_)
                        | SyncDirective::LoadItem { .. }
                        | SyncDirective::PlayAt { .. }
                        | SyncDirective::Stop
                        | SyncDirective::EnterIntermission(_)
                        | SyncDirective::GroupEnded(_)
                )
            });
            if matches!(
                directive,
                SyncDirective::PauseAt(_) | SyncDirective::Seek(_)
            ) && (has_scheduled_play || later_position_directive)
            {
                // Superseded by a later position/state directive or newer scheduled Unpause
                // in the same poll batch. Keep pausing the active engine unless an immediate
                // PlayAt or GroupEnded appears later in this same batch (a future scheduled
                // Unpause has not resumed yet and needs playback paused until start).
                let followed_by_immediate_play_or_end = later.iter().any(|d| {
                    matches!(
                        d,
                        SyncDirective::PlayAt { .. } | SyncDirective::GroupEnded(_)
                    )
                });
                if !followed_by_immediate_play_or_end
                    && self.watch_together.loading_item.is_none()
                    && self.watch_together_controls_playback()
                    && let Some(engine) = &self.watch.engine
                {
                    engine.pause();
                    self.watch.pending_switch_paused = Some(true);
                }
                continue;
            }
            // Keep pending_sync_seek intact across an already-loaded LoadItem when a later
            // position directive in this same batch will actually execute and consume it.
            let preserve_pending_seek_in_batch =
                matches!(directive, SyncDirective::LoadItem { .. })
                    && !has_scheduled_play
                    && later_position_directive;
            let seek_superseded_in_batch = matches!(directive, SyncDirective::LoadItem { .. })
                && (has_scheduled_play || later_position_directive);
            self.apply_sync_directive_with_batch(
                directive.clone(),
                seek_superseded_in_batch,
                preserve_pending_seek_in_batch,
                w,
                cx,
            );
        }
        if !directives.is_empty() || state_changed {
            cx.notify();
        }
    }

    #[cfg(test)]
    fn apply_sync_directive(
        &mut self,
        directive: SyncDirective,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_sync_directive_with_batch(directive, false, false, w, cx);
    }

    fn apply_sync_directive_with_batch(
        &mut self,
        directive: SyncDirective,
        seek_superseded_in_batch: bool,
        preserve_pending_seek_in_batch: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match directive {
            SyncDirective::FinishPreShow => {
                if self.watch_together_controls_playback() {
                    self.watch.finish_pre_show_immediately(w, cx);
                }
            }
            SyncDirective::PlayAt { position_secs, .. } => {
                if !self.watch_together_controls_playback() {
                    return;
                }
                let previous_dispatched = self
                    .watch
                    .pending_sync_seek
                    .and_then(|p| match p {
                        PendingSyncSeek::WaitingForConfirm { target, .. } => Some(target),
                        PendingSyncSeek::WaitingForDuration { .. } => None,
                    })
                    .or_else(|| self.watch.superseded_sync_seek.take().map(|(t, _)| t))
                    .or_else(|| self.watch.screening.pending_replacement_target());
                self.watch.pending_sync_seek = None;
                self.watch.pending_transcode_seek = None;
                self.watch.pending_transcode_crossing = None;
                self.watch.superseded_sync_seek = None;
                if self.watch.screening.pre_show() {
                    self.watch.finish_pre_show_immediately(w, cx);
                }
                if self.watch.screening.in_break() {
                    self.watch.finish_break_immediately(cx);
                }
                if let Some(engine) = &self.watch.engine {
                    let target = if self.watch.state.duration > 0. {
                        position_secs.clamp(0., self.watch.state.duration)
                    } else {
                        position_secs.max(0.)
                    };
                    let needs_seek = previous_dispatched
                        .is_some_and(|prev| (prev - target).abs() > 0.5)
                        || (self.watch.state.position - target).abs() > 0.5;
                    if needs_seek {
                        if self.watch.can_seek() {
                            engine.seek(target);
                            self.watch.screening.arm_seek_seq_guard(
                                engine.seek_seq(),
                                Some(self.watch.state.position),
                                false,
                            );
                            engine.resume();
                            self.watch.pending_switch_paused = Some(false);
                            if (self.watch.state.position - target).abs() > 0.5 {
                                self.watch.superseded_sync_seek = Some((target, Instant::now()));
                            }
                        } else {
                            let can_defer_duration = self.watch.state.duration > 0.
                                || self
                                    .watch_together
                                    .room
                                    .as_ref()
                                    .is_some_and(|r| r.can_defer_play_for_seek());
                            if can_defer_duration {
                                // PlayAt is an automatic playback alignment (not an explicit
                                // member seek), so preserve automatic crossing semantics across
                                // WaitingForDuration deferral.
                                self.apply_local_seek_from_sync(target, true);
                            }
                            if self.watch.pending_transcode_seek.is_some() {
                                // Non-seekable transcode: keep the stale stream paused until
                                // the replacement stream opens at `target`.
                                if let Some(engine) = &self.watch.engine {
                                    engine.pause();
                                }
                                self.watch.pending_switch_paused = Some(false);
                            } else if self.watch.pending_sync_seek.is_some() {
                                // Duration not yet known: hold paused and re-arm PlayAt once.
                                if let Some(engine) = &self.watch.engine {
                                    engine.pause();
                                }
                                self.watch.pending_switch_paused = Some(false);
                                if let Some(room) = self.watch_together.room.as_mut() {
                                    room.defer_play_for_seek(target);
                                }
                            } else {
                                if let Some(engine) = &self.watch.engine {
                                    engine.resume();
                                }
                                self.watch.pending_switch_paused = Some(false);
                            }
                        }
                    } else {
                        engine.resume();
                        self.watch.pending_switch_paused = Some(false);
                    }
                }
                self.reconcile_break_seek_guard_for_sync(position_secs, false);
            }
            SyncDirective::PauseAt(position_secs) => {
                if let Some(pending) = self.watch_together.loading_item.clone() {
                    if position_secs.is_finite()
                        && position_secs >= 0.
                        && (pending.start_secs - position_secs).abs() > 0.5
                    {
                        let target = if position_secs <= 0.
                            && (pending.skip_cinema || pending.start_secs > 0.)
                        {
                            syncplay::SKIP_CINEMA_SENTINEL_SECS
                        } else {
                            position_secs
                        };
                        self.load_watch_together_item(pending.item_id, target, false, w, cx);
                    }
                    return;
                }
                if !self.watch_together_controls_playback() {
                    return;
                }
                if let Some(engine) = &self.watch.engine {
                    engine.pause();
                    self.watch.pending_switch_paused = Some(true);
                    self.watch.pending_transcode_crossing = None;
                    let effective_transcode_target =
                        self.watch.pending_transcode_seek.or_else(|| {
                            self.media
                                .switching_quality
                                .then_some(self.media.switch_target_secs)
                                .flatten()
                        });
                    let pending_matches = self
                        .watch
                        .pending_sync_seek
                        .is_some_and(|p| (p.target() - position_secs).abs() <= 0.5)
                        || effective_transcode_target
                            .is_some_and(|t| (t - position_secs).abs() <= 0.5);
                    if !pending_matches {
                        let previous_dispatched = self
                            .watch
                            .pending_sync_seek
                            .and_then(|p| match p {
                                PendingSyncSeek::WaitingForConfirm { target, .. } => Some(target),
                                PendingSyncSeek::WaitingForDuration { .. } => None,
                            })
                            .or_else(|| self.watch.superseded_sync_seek.take().map(|(t, _)| t))
                            .or_else(|| self.watch.screening.pending_replacement_target());
                        let supersedes_dispatched = previous_dispatched
                            .is_some_and(|target| (target - position_secs).abs() > 0.5);
                        self.watch.pending_sync_seek = None;
                        self.watch.pending_transcode_seek = None;
                        self.watch.superseded_sync_seek = None;
                        let switch_matches = self.media.switching_quality
                            && self
                                .media
                                .switch_target_secs
                                .is_some_and(|t| (t - position_secs).abs() <= 0.5);
                        if !switch_matches {
                            if self.media.switching_quality {
                                self.media.cancel_quality_switch_with_rollback(cx);
                            }
                            if supersedes_dispatched
                                || (self.watch.state.position - position_secs).abs() > 0.5
                            {
                                self.apply_local_seek_from_sync(position_secs, false);
                            }
                        }
                    } else if let Some(PendingSyncSeek::WaitingForDuration {
                        record_user_seek,
                        ..
                    }) = &mut self.watch.pending_sync_seek
                    {
                        // A matching WaitingForDuration may have originated from an automatic
                        // PlayAt; an explicit PauseAt converts it to a member seek so landing
                        // just past the break mark does not falsely enter intermission.
                        *record_user_seek = true;
                        self.watch.last_seek = Some(Instant::now());
                    }
                    // Also upgrade any in-flight automatic seek (`WaitingForConfirm` from a
                    // flushed deferred `PlayAt`, a direct `PlayAt`, or a pending transcode
                    // replacement crossing) to explicit member suppression so landing paused
                    // just past `at` dismisses instead of entering intermission.
                    if self
                        .watch
                        .upgrade_pending_seek_to_explicit(position_secs, cx)
                    {
                        self.watch.last_seek = Some(Instant::now());
                    }
                    if let Some(room) = self.watch_together.room.as_mut()
                        && (self.watch.pending_sync_seek.is_some()
                            || self.watch.pending_transcode_seek.is_some()
                            || self.watch.has_seek_in_flight()
                            || (self.media.switching_quality
                                && (self.watch.state.position - position_secs).abs() > 0.5))
                    {
                        room.expect_seek_confirmation(position_secs);
                    }
                    self.reconcile_break_seek_guard_for_sync(position_secs, false);
                }
            }
            SyncDirective::Seek(position_secs) => {
                if let Some(pending) = self.watch_together.loading_item.clone() {
                    if position_secs.is_finite()
                        && position_secs >= 0.
                        && (pending.start_secs - position_secs).abs() > 0.5
                    {
                        let target = if position_secs <= 0.
                            && (pending.skip_cinema || pending.start_secs > 0.)
                        {
                            syncplay::SKIP_CINEMA_SENTINEL_SECS
                        } else {
                            position_secs
                        };
                        self.load_watch_together_item(pending.item_id, target, false, w, cx);
                    }
                    return;
                }
                if !self.watch_together_controls_playback() {
                    return;
                }
                if self.watch.screening.pre_show() {
                    if let Some(room) = self.watch_together.room.as_mut() {
                        room.set_pre_show_seek_target(position_secs);
                    }
                    return;
                }
                if let Some(engine) = &self.watch.engine {
                    engine.pause();
                    self.watch.pending_switch_paused = Some(true);
                }
                self.watch.pending_sync_seek = None;
                self.watch.pending_transcode_seek = None;
                self.watch.pending_transcode_crossing = None;
                self.watch.superseded_sync_seek = None;
                let switch_matches = self.media.switching_quality
                    && self
                        .media
                        .switch_target_secs
                        .is_some_and(|t| (t - position_secs).abs() <= 0.5);
                if !switch_matches {
                    if self.media.switching_quality {
                        self.media.cancel_quality_switch_with_rollback(cx);
                    }
                    self.apply_local_seek_from_sync(position_secs, false);
                }
                if self
                    .watch
                    .upgrade_pending_seek_to_explicit(position_secs, cx)
                {
                    self.watch.last_seek = Some(Instant::now());
                }
                self.reconcile_break_seek_guard_for_sync(position_secs, false);
            }
            SyncDirective::DriftSeek(position_secs) => {
                if !self.watch_together_controls_playback() {
                    return;
                }
                self.apply_local_seek_from_sync(position_secs, true);
                if self.watch.can_seek()
                    && !self.watch.screening.pre_show()
                    && !self.watch.screening.in_break()
                    && position_secs.is_finite()
                    && position_secs >= 0.
                    && self.watch.state.duration > 0.
                {
                    let clamped = position_secs.clamp(0., self.watch.state.duration);
                    if (self.watch.state.position - clamped).abs() > 0.5 {
                        self.watch.superseded_sync_seek = Some((clamped, Instant::now()));
                    }
                }
                self.reconcile_break_seek_guard_for_sync(position_secs, false);
            }
            SyncDirective::SetSpeed(speed) => {
                if !self.watch_together_controls_playback() {
                    return;
                }
                if let Some(engine) = &self.watch.engine {
                    engine.speed(speed);
                }
            }
            SyncDirective::Stop => {
                self.watch_together.load_gen = self.watch_together.load_gen.wrapping_add(1);
                self.watch_together.loading_item = None;
                self.watch.pending_sync_seek = None;
                self.watch.pending_transcode_seek = None;
                self.watch.pending_transcode_crossing = None;
                self.watch.superseded_sync_seek = None;
                self.watch.pending_switch_paused = None;
                if self.media.switching_quality {
                    self.media.cancel_quality_switch_with_rollback(cx);
                }
                if self.watch_together_controls_playback() {
                    self.watch.cancel_screening_for_group_stop(w, cx);
                    if let Some(engine) = &self.watch.engine {
                        engine.pause();
                    }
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
                        && syncplay::same_id(id, &item_id)
                }) && self.watch.engine.is_some()
                    && !self.watch.state.ended
                    && self.watch.state.error.is_none();
                let previous_dispatched = if already_loaded && preserve_pending_seek_in_batch {
                    None
                } else {
                    let prev = self
                        .watch
                        .pending_sync_seek
                        .and_then(|p| match p {
                            PendingSyncSeek::WaitingForConfirm { target, .. } => Some(target),
                            PendingSyncSeek::WaitingForDuration { .. } => None,
                        })
                        .or_else(|| self.watch.superseded_sync_seek.take().map(|(t, _)| t))
                        .or_else(|| self.watch.screening.pending_replacement_target());
                    self.watch.pending_sync_seek = None;
                    self.watch.pending_transcode_seek = None;
                    self.watch.pending_transcode_crossing = None;
                    self.watch.pending_switch_paused = None;
                    if self.media.switching_quality {
                        self.media.cancel_quality_switch_with_rollback(cx);
                    }
                    if already_loaded && seek_superseded_in_batch {
                        // A scheduled Unpause will issue PlayAt on the next poll; keep the
                        // dispatched seek target without blocking current_buffering.
                        self.watch.superseded_sync_seek = prev.map(|t| (t, Instant::now()));
                        None
                    } else {
                        self.watch.superseded_sync_seek = None;
                        prev
                    }
                };
                if already_loaded {
                    // Cancel any superseded in-flight negotiation.
                    self.watch_together.load_gen = self.watch_together.load_gen.wrapping_add(1);
                    self.watch_together.loading_item = None;
                    let skip_cinema = syncplay::is_skip_cinema_sentinel(start_position_secs);
                    let effective_start = if skip_cinema {
                        0.
                    } else {
                        start_position_secs.max(0.)
                    };
                    let group_started = self
                        .watch_together
                        .room
                        .as_ref()
                        .is_some_and(|r| r.has_authoritative_start());
                    if (skip_cinema || effective_start > 0. || group_started)
                        && self.watch.screening.pre_show()
                    {
                        self.watch.finish_pre_show_immediately(w, cx);
                        if let Some(room) = self.watch_together.room.as_mut() {
                            room.clear_trailer_hold();
                        }
                    } else if self.watch.screening.pre_show()
                        && let Some(room) = self.watch_together.room.as_mut()
                    {
                        room.begin_trailer_hold();
                    }
                    if self.watch.screening.in_break() {
                        self.watch.finish_break_immediately(cx);
                    }
                    let fresh_screening = self
                        .watch_together
                        .room
                        .as_mut()
                        .is_some_and(|r| r.take_fresh_screening());
                    self.watch.align_screening_for_watch_together_at(
                        effective_start,
                        fresh_screening,
                        cx,
                    );
                    let guard_target = if seek_superseded_in_batch {
                        self.watch_together
                            .room
                            .as_ref()
                            .and_then(|r| r.scheduled_play_position())
                            .unwrap_or(effective_start)
                    } else {
                        effective_start
                    };
                    let supersedes_dispatched = previous_dispatched
                        .is_some_and(|prev| (prev - effective_start).abs() > 1.0);
                    if !seek_superseded_in_batch
                        && (supersedes_dispatched
                            || (self.watch.state.position - effective_start).abs() > 1.0)
                    {
                        self.apply_local_seek_from_sync(effective_start, false);
                        if let Some(room) = self.watch_together.room.as_mut()
                            && (self.watch.pending_sync_seek.is_some()
                                || self.watch.pending_transcode_seek.is_some())
                        {
                            room.expect_seek_confirmation(effective_start);
                        }
                    }
                    if !seek_superseded_in_batch
                        && (!autoplay
                            || supersedes_dispatched
                            || (self.watch.state.position - effective_start).abs() > 1.0)
                        && self
                            .watch
                            .upgrade_pending_seek_to_explicit(effective_start, cx)
                    {
                        self.watch.last_seek = Some(Instant::now());
                    }
                    self.reconcile_break_seek_guard_for_sync(
                        guard_target,
                        seek_superseded_in_batch,
                    );
                    if let Some(engine) = &self.watch.engine {
                        if autoplay && !self.watch_together_holding_playback() {
                            engine.resume();
                            self.watch.pending_switch_paused = Some(false);
                        } else {
                            engine.pause();
                            self.watch.pending_switch_paused = Some(true);
                        }
                    }
                } else {
                    if let Some(room) = self.watch_together.room.as_mut() {
                        let _ = room.take_fresh_screening();
                    }
                    self.load_watch_together_item(item_id, start_position_secs, autoplay, w, cx);
                }
            }
            SyncDirective::EnterIntermission(at) => {
                if self.watch_together_controls_playback() {
                    self.watch.pending_sync_seek = None;
                    self.watch.pending_transcode_seek = None;
                    self.watch.pending_transcode_crossing = None;
                    self.watch.superseded_sync_seek = None;
                    self.watch.pending_switch_paused = None;
                    if self.media.switching_quality {
                        self.media.cancel_quality_switch_with_rollback(cx);
                    }
                    self.watch.enter_group_intermission(at, cx);
                }
            }
            SyncDirective::ResumeFromIntermission => {
                if self.watch_together_controls_playback() && self.watch.screening.in_break() {
                    self.watch.finish_break_immediately(cx);
                }
            }
            SyncDirective::Toast(message) => {
                self.push_watch_together_toast(message, ToastTone::Neutral, cx);
            }
            SyncDirective::GroupEnded(reason) => {
                self.watch_together.poll_task = None;
                self.watch_together.cancel_in_flight();
                self.watch_together.room = None;
                self.watch.pending_sync_seek = None;
                self.watch.superseded_sync_seek = None;
                self.watch.screening.clear_deferred_break_guard();
                if !self.media.switching_quality && self.watch.pending_transcode_seek.is_none() {
                    self.watch.pending_switch_paused = None;
                }
                if let Some(engine) = &self.watch.engine {
                    engine.speed(1.0);
                }
                self.sync_reel_mute(cx);
                self.push_watch_together_toast(reason, ToastTone::Warn, cx);
            }
        }
    }

    pub(super) fn reconcile_break_seek_guard_for_sync(
        &mut self,
        target_secs: f64,
        defer_seek: bool,
    ) {
        let transcode_pending =
            self.watch.pending_transcode_seek.is_some() || self.media.switching_quality;
        self.watch
            .reconcile_break_seek_guard(target_secs, defer_seek, transcode_pending);
    }

    pub(super) fn apply_local_seek_from_sync(&mut self, seconds: f64, drift: bool) {
        if !seconds.is_finite() || seconds < 0. {
            return;
        }
        if !self.watch.screening.pre_show() && !self.watch.screening.in_break() {
            if !drift {
                self.watch.last_seek = Some(Instant::now());
            }
            let can_seek = self.watch.can_seek();
            self.seek_feature_locally_with_record(seconds, !drift);
            if !drift && can_seek && !self.media.switching_quality && self.watch.state.duration > 0.
            {
                let clamped = seconds.clamp(0., self.watch.state.duration);
                let latest_seq = self
                    .watch
                    .engine
                    .as_ref()
                    .map_or(0, crate::player::Player::seek_seq);
                if latest_seq > self.watch.state.seek_seq
                    || (self.watch.state.position - clamped).abs() > 0.5
                {
                    self.watch.pending_sync_seek = Some(PendingSyncSeek::WaitingForConfirm {
                        target: clamped,
                        seq: latest_seq,
                        since: Instant::now(),
                    });
                }
            }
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
        let Some((server, group_id, playlist_item_id)) =
            self.watch_together.room.as_ref().map(|r| {
                (
                    r.server.clone(),
                    r.group.group_id.clone(),
                    r.playlist_item_id.clone(),
                )
            })
        else {
            return;
        };
        let skip_cinema_sentinel = syncplay::is_skip_cinema_sentinel(start_position_secs);
        let normalized_resume = if skip_cinema_sentinel {
            0.
        } else {
            start_position_secs.max(0.)
        };
        if self
            .watch_together
            .loading_item
            .as_ref()
            .is_some_and(|pending| {
                pending.matches(
                    &item_id,
                    &playlist_item_id,
                    skip_cinema_sentinel,
                    normalized_resume,
                )
            })
        {
            return;
        }
        let server_id = server.id.clone();
        self.watch_together.loading_item = Some(PendingRoomLoad {
            item_id: item_id.clone(),
            playlist_item_id: playlist_item_id.clone(),
            skip_cinema: skip_cinema_sentinel,
            start_secs: normalized_resume,
        });
        self.watch_together.load_gen = self.watch_together.load_gen.wrapping_add(1);
        let load_gen = self.watch_together.load_gen;
        let mode = self.active_quality_mode();
        let estimate = self.library.throughput.estimate(&server.id, Instant::now());
        let request = jellyfin::StreamRequest {
            mode,
            max_bitrate_bps: jellyfin::max_bitrate_for_mode(mode, estimate),
            allow_conversion: mode != jellyfin::QualityMode::Original,
        };
        let expected_item = item_id.clone();
        let worker = cx.background_executor().clone();
        cx.spawn_in(w, async move |this, cx| {
            let loaded: Result<
                (
                    Server,
                    Movie,
                    jellyfin::Source,
                    jellyfin::Stream,
                    Option<String>,
                ),
                String,
            > = worker
                .spawn(async move {
                    let mut movie = server.item_by_id(&item_id)?;
                    movie.resume = normalized_resume;
                    let source =
                        movie.sources.first().cloned().ok_or_else(|| {
                            "No playable copy found for this group title.".to_owned()
                        })?;
                    let (stream, note) = match server.negotiate_stream(&movie, &source, request)? {
                        jellyfin::StreamOffer::Ready(s) => (s, None),
                        jellyfin::StreamOffer::ConversionRequired { stream: s, .. } => (
                            s,
                            Some("Converted stream to stay in sync with Watch Together.".into()),
                        ),
                    };
                    Ok((server, movie, source, stream, note))
                })
                .await;
            let _ = cx.update(|w, cx| {
                let _ = this.update(cx, |v, cx| {
                    if v.quitting || v.watch_together.load_gen != load_gen {
                        return;
                    }
                    let room_matches = v.watch_together.room.as_ref().is_some_and(|r| {
                        r.server.id == server_id
                            && r.group.group_id == group_id
                            && (playlist_item_id.is_empty()
                                || r.playlist_item_id == playlist_item_id)
                            && r.playing_item_id
                                .as_deref()
                                .is_none_or(|id| syncplay::same_id(id, &expected_item))
                    });
                    let server_exists = v.library.servers().iter().any(|s| s.id == server_id);
                    if !room_matches || !server_exists {
                        v.watch_together.loading_item = None;
                        return;
                    }
                    v.watch_together.loading_item = None;
                    match loaded {
                        Ok((server, movie, source, stream, conversion_note)) => {
                            let group_started = v
                                .watch_together
                                .room
                                .as_ref()
                                .is_some_and(|r| r.has_authoritative_start());
                            let cinema = v.preferences.snapshot().cinema.enabled
                                && !skip_cinema_sentinel
                                && !group_started
                                && normalized_resume <= 0.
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
                            if let Some(note) = conversion_note {
                                v.push_watch_together_toast(note, ToastTone::Neutral, cx);
                            }
                            if let Some(room) = &v.watch_together.room {
                                room.set_ignore_wait(false);
                            }
                            let should_pause = !autoplay
                                || v.watch.screening.pre_show()
                                || v.watch_together_holding_playback();
                            if should_pause && let Some(engine) = &v.watch.engine {
                                engine.pause();
                            }
                        }
                        Err(err) => {
                            // Clear any stale mismatched player and tell Jellyfin not to wait
                            // on this client so the rest of the group is never blocked.
                            if let Some(room) = v.watch_together.room.as_mut() {
                                room.clear_trailer_hold();
                                room.set_ignore_wait(true);
                            }
                            v.stop_playback(w, cx);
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

    fn watch_together_panel(&self, w: &Window, scroll: &ScrollHandle, cx: &Context<Self>) -> Panel {
        let t = &HikUiState::snapshot(cx).theme;
        let bg = if t.id.is_glass() {
            t.bg_canvas
        } else {
            t.bg_card
        };
        let mut order = vec![
            self.watch_together.settings_focus.clone(),
            self.watch_together.close_focus.clone(),
        ];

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
                        .child("Ice Cream Break active — anyone can resume for the group."),
                );
            } else if let IntermissionReady::ReadyWaitingForGroup { .. } = room.intermission {
                info_card = info_card.child(
                    div()
                        .text_size(px(12.))
                        .text_color(t.accent_ok)
                        .child("Resuming for the group…"),
                );
            } else if room.trailer_hold == TrailerHold::ReadyWaitingForGroup {
                info_card =
                    info_card.child(div().text_size(px(12.)).text_color(t.accent_ok).child(
                        if room.trailer_start_requested {
                            "Starting when everyone’s ready…"
                        } else {
                            "Trailers finished — ready for the feature."
                        },
                    ));
            }
            body = body.child(info_card);
            let mut actions = div().flex().items_center().justify_end().gap(px(8.));
            if can_share_current {
                order.push(self.watch_together.share_focus.clone());
                actions = actions.child(
                    HikButton::new("wt-share-current", "Play current title for group")
                        .track_focus(&self.watch_together.share_focus)
                        .on_click(cx.listener(|v, _, _, cx| v.queue_current_playback_in_group(cx))),
                );
            }
            order.push(self.watch_together.leave_focus.clone());
            actions = actions.child(
                HikButton::new("wt-leave", "Leave group")
                    .variant(ButtonVariant::DangerSoft)
                    .track_focus(&self.watch_together.leave_focus)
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
                    let mut btn = HikButton::new(format!("wt-server-{i}"), server.name.clone())
                        .small(true)
                        .when(active, |b| b.variant(ButtonVariant::Active))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.watch_together.selected_server = i;
                            v.refresh_watch_together_groups(cx);
                        }));
                    if let Some(handle) = self.watch_together.server_focuses.get(i) {
                        order.push(handle.clone());
                        btn = btn.track_focus(handle);
                    }
                    row = row.child(btn);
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
            if !self.watch_together.busy {
                order.push(self.watch_together.create_focus.clone());
            }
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
                            .on_key_down(cx.listener(|v, event: &KeyDownEvent, w, cx| {
                                if event.keystroke.key == "enter"
                                    && v.watch_together.group_name.focus_handle(cx).is_focused(w)
                                {
                                    v.create_watch_together_group(w, cx);
                                    cx.stop_propagation();
                                }
                            }))
                            .child(div().flex_1().child(self.watch_together.group_name.clone()))
                            .child(
                                HikButton::new("wt-create", "Create group")
                                    .variant(ButtonVariant::PrimaryCta)
                                    .track_focus(&self.watch_together.create_focus)
                                    .disabled(self.watch_together.busy)
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        v.create_watch_together_group(w, cx)
                                    })),
                            ),
                    ),
            );

            if !self.watch_together.loading_groups {
                order.push(self.watch_together.refresh_focus.clone());
            }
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
                            .track_focus(&self.watch_together.refresh_focus)
                            .disabled(self.watch_together.loading_groups)
                            .on_click(
                                cx.listener(|v, _, _, cx| v.refresh_watch_together_groups(cx)),
                            ),
                    ),
            );

            if self.watch_together.loading_groups {
                list_section = list_section.child(crate::browse::loading_bar_compact(
                    "wt-loading",
                    "Checking Jellyfin SyncPlay groups…",
                    t,
                ));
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
                    let mut join_btn = HikButton::new(format!("wt-join-{i}"), "Join")
                        .small(true)
                        .variant(ButtonVariant::PrimaryCta)
                        .disabled(self.watch_together.busy)
                        .on_click(cx.listener(move |v, _, w, cx| {
                            v.join_watch_together_group(join_group.clone(), w, cx);
                        }));
                    if let Some(handle) = self.watch_together.join_focuses.get(i) {
                        if !self.watch_together.busy {
                            order.push(handle.clone());
                        }
                        join_btn = join_btn.track_focus(handle);
                    }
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
                            .child(join_btn),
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
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                HikButton::new("wt-settings", "SyncPlay settings")
                                    .track_focus(&self.watch_together.settings_focus)
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        v.close_watch_together_dialog(w, cx);
                                        if v.dispatch_shell_action(ShellAction::Settings, w, cx) {
                                            v.settings.update(cx, |sheet, cx| {
                                                sheet.select("syncplay", w, cx)
                                            });
                                        }
                                    })),
                            )
                            .child(
                                HikButton::new("close-watch-together", "Close")
                                    .track_focus(&self.watch_together.close_focus)
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        v.close_watch_together_dialog(w, cx)
                                    })),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jellyfin::socket::SyncSocket;
    use crate::jellyfin::syncplay::mock_room_server;

    #[gpui::test]
    fn leave_and_server_removal_cancel_in_flight_generations(cx: &mut gpui::TestAppContext) {
        let (view, vcx) = crate::tests::setup(cx);
        let (server, worker) = mock_room_server(1);
        let server_id = server.id.clone();
        let (socket, _tx) = SyncSocket::test_channel();
        let group = SyncPlayGroup {
            group_id: "g1".into(),
            group_name: "Movie Night".into(),
            state: GroupState::Idle,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        };
        vcx.update(|_, app| {
            view.update(app, |v, cx| {
                let before_load = v.watch_together.load_gen;
                let before_sess = v.watch_together.session_gen;
                v.watch_together.room = Some(WatchTogether::connect(server, group, socket));
                v.watch_together.loading_item = Some(PendingRoomLoad {
                    item_id: "movie-1".into(),
                    playlist_item_id: "pl-1".into(),
                    skip_cinema: false,
                    start_secs: 0.,
                });
                assert!(v.watch_together_active());
                assert!(v.watch_together_controls_playback());
                // Removing an unrelated server must not cancel an active room's load.
                let before_unrelated = v.watch_together.load_gen;
                v.watch_together.on_server_removed("other-server");
                assert_eq!(v.watch_together.load_gen, before_unrelated);
                assert!(v.watch_together.loading_item.is_some());
                v.leave_watch_together_group(cx);
                assert!(!v.watch_together_active());
                assert!(v.watch_together.loading_item.is_none());
                assert_ne!(v.watch_together.load_gen, before_load);
                assert_ne!(v.watch_together.session_gen, before_sess);
                // Removing the target server cancels pending work cleanly.
                v.watch_together.pending_server_id = Some(server_id.clone());
                let after_leave = v.watch_together.load_gen;
                v.watch_together.on_server_removed(&server_id);
                assert_ne!(v.watch_together.load_gen, after_leave);
            });
        });
        let _ = worker.join();
    }

    #[gpui::test]
    fn align_screening_keeps_intermission_when_player_duration_is_zero(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, vcx) = crate::tests::setup(cx);
        vcx.update(|_, app| {
            view.update(app, |v, cx| {
                v.watch.state.duration = 0.;
                v.watch.state.position = 0.;
                v.watch.chapters = vec![(4500., "Intermission".into())];
                v.watch
                    .screening
                    .set_metadata_intermission_for_test(9000., Some(4500.));
                v.watch.align_screening_for_watch_together(cx);
                assert_eq!(v.watch.screening.intermission_mark(), Some(4500.));
            });
        });
    }

    #[gpui::test]
    fn already_loaded_skip_cinema_sentinel_finishes_existing_pre_show(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, vcx) = crate::tests::setup(cx);
        let (server, worker) = mock_room_server(1);
        let server_id = server.id.clone();
        let (socket, _tx) = SyncSocket::test_channel();
        let group = SyncPlayGroup {
            group_id: "g1".into(),
            group_name: "Movie Night".into(),
            state: GroupState::Waiting,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        };
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let mut room = WatchTogether::connect(server, group, socket);
                room.playlist_item_id = "pl-1".into();
                room.playing_item_id = Some("movie-1".into());
                room.local_buffering = true;
                room.begin_trailer_hold();
                assert_eq!(room.trailer_hold, syncplay::TrailerHold::PlayingTrailers);
                v.watch_together.room = Some(room);
                v.watch.identity = Some((server_id, "movie-1".into()));
                v.watch.engine = Some(crate::player::Player::open(
                    "http://127.0.0.1:1/unused.mp4".into(),
                    String::new(),
                    0.,
                ));
                v.watch.screening.enter_opening_for_test();
                assert!(v.watch.screening.pre_show());

                v.apply_sync_directive(
                    SyncDirective::LoadItem {
                        item_id: "movie-1".into(),
                        start_position_secs: syncplay::SKIP_CINEMA_SENTINEL_SECS,
                        autoplay: true,
                    },
                    w,
                    cx,
                );

                assert!(!v.watch.screening.pre_show());
                assert_eq!(
                    v.watch_together.room.as_ref().unwrap().trailer_hold,
                    syncplay::TrailerHold::Inactive
                );

                // Mid-movie start_position_secs > 0.01 must also exit an existing pre-show
                // and clear an active trailer hold rather than stalling or dropping the seek.
                v.watch.screening.enter_opening_for_test();
                {
                    let room = v.watch_together.room.as_mut().unwrap();
                    room.local_buffering = true;
                    room.begin_trailer_hold();
                    assert_eq!(room.trailer_hold, syncplay::TrailerHold::PlayingTrailers);
                }
                v.apply_sync_directive(
                    SyncDirective::LoadItem {
                        item_id: "movie-1".into(),
                        start_position_secs: 1800.,
                        autoplay: false,
                    },
                    w,
                    cx,
                );
                assert!(!v.watch.screening.pre_show());
                assert_eq!(
                    v.watch_together.room.as_ref().unwrap().trailer_hold,
                    syncplay::TrailerHold::Inactive
                );
                // Because player duration is still 0.0, the 1800s seek must be deferred
                // rather than silently dropped.
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForDuration {
                        target,
                        record_user_seek: true,
                        ..
                    }) if (target - 1800.).abs() < 0.01
                ));

                // A subsequent same-item restart at 0.0 (when position is already 0.0)
                // must clear the stale deferred 1800s seek rather than letting it fire later.
                v.apply_sync_directive(
                    SyncDirective::LoadItem {
                        item_id: "movie-1".into(),
                        start_position_secs: 0.,
                        autoplay: false,
                    },
                    w,
                    cx,
                );
                assert_eq!(v.watch.pending_sync_seek, None);

                // Re-arm a deferred 1800s seek while duration == 0.0, then supply duration.
                // Flushing must transition to WaitingForConfirm (holding Ready until position lands).
                v.apply_sync_directive(
                    SyncDirective::LoadItem {
                        item_id: "movie-1".into(),
                        start_position_secs: 1800.,
                        autoplay: false,
                    },
                    w,
                    cx,
                );
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForDuration { .. })
                ));
                v.watch.state.duration = 5400.;
                v.watch.state.seekable = true;
                v.watch.last_seek = None;
                v.flush_pending_sync_seek();
                assert!(v.watch.last_seek.is_some());
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForConfirm { target, .. })
                        if (target - 1800.).abs() < 0.01
                ));
                // Polling while position is still 0.0 must keep buffering=true (no premature Ready).
                v.watch_together.room.as_mut().unwrap().connected = true;
                v.watch_together.room.as_mut().unwrap().local_buffering = true;
                v.poll_watch_together_once(w, cx);
                assert!(v.watch_together.room.as_ref().unwrap().local_buffering);
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForConfirm { .. })
                ));

                // Once mpv confirms landing at 1800s (advancing seek_seq), WaitingForConfirm clears cleanly.
                v.watch.state.position = 1800.;
                v.watch.state.seek_seq = v.watch.engine.as_ref().unwrap().seek_seq();
                v.flush_pending_sync_seek();
                assert_eq!(v.watch.pending_sync_seek, None);

                // Leaving the group clears any armed pending_sync_seek so solo playback is unaffected.
                v.watch.state.duration = 0.;
                v.watch.pending_sync_seek = Some(PendingSyncSeek::WaitingForDuration {
                    target: 900.,
                    record_user_seek: true,
                    since: Instant::now(),
                });
                v.watch.engine = None;
                v.leave_watch_together_group(cx);
                assert_eq!(v.watch.pending_sync_seek, None);
            });
        });
        let _ = worker.join();
    }

    #[gpui::test]
    fn already_loaded_restart_exits_active_intermission_and_applies_seek(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, vcx) = crate::tests::setup(cx);
        let (server, worker) = mock_room_server(1);
        let server_id = server.id.clone();
        let (socket, _tx) = SyncSocket::test_channel();
        let group = SyncPlayGroup {
            group_id: "g1".into(),
            group_name: "Movie Night".into(),
            state: GroupState::Paused,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        };
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let mut room = WatchTogether::connect(server, group, socket);
                room.playlist_item_id = "pl-1".into();
                room.playing_item_id = Some("movie-1".into());
                v.watch_together.room = Some(room);
                v.watch.identity = Some((server_id, "movie-1".into()));
                v.watch.engine = Some(crate::player::Player::open(
                    "http://127.0.0.1:1/unused.mp4".into(),
                    String::new(),
                    0.,
                ));
                v.watch.state.duration = 5400.;
                v.watch.state.seekable = true;
                v.watch.state.position = 2700.;
                v.watch.enter_group_intermission(2700., cx);
                assert!(v.watch.screening.in_break());

                // Host restarts movie-1 at 0.0 while peer is on the Ice Cream Break overlay.
                v.apply_sync_directive(
                    SyncDirective::LoadItem {
                        item_id: "movie-1".into(),
                        start_position_secs: 0.,
                        autoplay: false,
                    },
                    w,
                    cx,
                );

                // Break must be exited and the seek to 0.0 must be dispatched & tracked.
                assert!(!v.watch.screening.in_break());
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForConfirm { target, .. }) if target == 0.
                ));

                v.watch.engine = None;
                v.leave_watch_together_group(cx);
                assert_eq!(v.watch.pending_sync_seek, None);
            });
        });
        let _ = worker.join();
    }

    #[gpui::test]
    fn already_loaded_restart_supersedes_dispatched_seek_and_transcode_seek(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, vcx) = crate::tests::setup(cx);
        let (server, worker) = mock_room_server(1);
        let server_id = server.id.clone();
        let (socket, _tx) = SyncSocket::test_channel();
        let group = SyncPlayGroup {
            group_id: "g1".into(),
            group_name: "Movie Night".into(),
            state: GroupState::Waiting,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        };
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let mut room = WatchTogether::connect(server, group, socket);
                room.playlist_item_id = "pl-1".into();
                room.playing_item_id = Some("movie-1".into());
                v.watch_together.room = Some(room);
                v.watch.identity = Some((server_id, "movie-1".into()));
                v.watch.engine = Some(crate::player::Player::open(
                    "http://127.0.0.1:1/unused.mp4".into(),
                    String::new(),
                    0.,
                ));
                v.watch.state.duration = 5400.;
                v.watch.state.seekable = true;
                v.watch.state.position = 0.;
                v.watch.pending_sync_seek = Some(PendingSyncSeek::WaitingForConfirm {
                    target: 1800.,
                    seq: 0,
                    since: Instant::now(),
                });
                v.watch.pending_transcode_seek = Some(1800.);
                v.watch.last_seek = None;

                // Same-item restart at 0.0 while snapshot still reads 0.0 must clear
                // pending_transcode_seek, dispatch a corrective seek(0.0), and arm
                // WaitingForConfirm on the new seek_seq so Ready(0) cannot fire early.
                v.apply_sync_directive(
                    SyncDirective::LoadItem {
                        item_id: "movie-1".into(),
                        start_position_secs: 0.,
                        autoplay: false,
                    },
                    w,
                    cx,
                );

                let expected_seq = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(expected_seq > 0);
                assert_eq!(v.watch.pending_transcode_seek, None);
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForConfirm { target, seq, .. })
                        if target == 0. && seq == expected_seq
                ));
                assert!(v.watch.last_seek.is_some());

                // Flushing while stale 0s snapshot still has seek_seq < expected_seq must
                // keep WaitingForConfirm armed; once seek_seq reaches expected_seq, it clears.
                v.flush_pending_sync_seek();
                assert!(v.watch.pending_sync_seek.is_some());
                v.watch.state.seek_seq = expected_seq;
                v.flush_pending_sync_seek();
                assert_eq!(v.watch.pending_sync_seek, None);

                v.watch.engine = None;
                v.leave_watch_together_group(cx);
            });
        });
        let _ = worker.join();
    }

    #[gpui::test]
    fn pause_at_preserves_matching_deferred_seek_and_routes_changed_position(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, vcx) = crate::tests::setup(cx);
        let (server, worker) = mock_room_server(1);
        let server_id = server.id.clone();
        let (socket, _tx) = SyncSocket::test_channel();
        let group = SyncPlayGroup {
            group_id: "g1".into(),
            group_name: "Movie Night".into(),
            state: GroupState::Waiting,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        };
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let mut room = WatchTogether::connect(server, group, socket);
                room.connected = true;
                room.local_buffering = true;
                room.playlist_item_id = "pl-1".into();
                room.playing_item_id = Some("movie-1".into());
                v.watch_together.room = Some(room);
                v.watch.identity = Some((server_id, "movie-1".into()));
                v.watch.engine = Some(crate::player::Player::open(
                    "http://127.0.0.1:1/unused.mp4".into(),
                    String::new(),
                    0.,
                ));
                v.watch.state.duration = 0.;
                v.watch.state.position = 0.;

                // LoadItem(1800) defers seek while duration == 0.
                v.apply_sync_directive(
                    SyncDirective::LoadItem {
                        item_id: "movie-1".into(),
                        start_position_secs: 1800.,
                        autoplay: false,
                    },
                    w,
                    cx,
                );
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForDuration { target, .. })
                        if (target - 1800.).abs() < 0.01
                ));

                // PauseAt(1800) must preserve the matching deferred seek and keep buffering=true.
                v.apply_sync_directive(SyncDirective::PauseAt(1800.), w, cx);
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForDuration { target, .. })
                        if (target - 1800.).abs() < 0.01
                ));
                v.poll_watch_together_once(w, cx);
                assert!(v.watch_together.room.as_ref().unwrap().local_buffering);

                // PauseAt(900) with a changed position replaces the deferred target cleanly.
                v.apply_sync_directive(SyncDirective::PauseAt(900.), w, cx);
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForDuration { target, .. })
                        if (target - 900.).abs() < 0.01
                ));

                // Once duration & seekable arrive, PauseAt(300) dispatches & arms WaitingForConfirm.
                v.watch.state.duration = 5400.;
                v.watch.state.seekable = true;
                v.apply_sync_directive(SyncDirective::PauseAt(300.), w, cx);
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForConfirm { target, .. })
                        if (target - 300.).abs() < 0.01
                ));

                v.watch.engine = None;
                v.leave_watch_together_group(cx);
            });
        });
        let _ = worker.join();
    }

    #[gpui::test]
    fn pending_load_is_superseded_when_start_position_or_cinema_intent_changes(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, vcx) = crate::tests::setup(cx);
        let (server, worker) = mock_room_server(1);
        let (socket, _tx) = SyncSocket::test_channel();
        let group = SyncPlayGroup {
            group_id: "g1".into(),
            group_name: "Movie Night".into(),
            state: GroupState::Waiting,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        };
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let mut room = WatchTogether::connect(server, group, socket);
                room.playlist_item_id = "pl-1".into();
                room.playing_item_id = Some("movie-1".into());
                v.watch_together.room = Some(room);
                v.watch_together.loading_item = Some(PendingRoomLoad {
                    item_id: "movie-1".into(),
                    playlist_item_id: "pl-1".into(),
                    skip_cinema: false,
                    start_secs: 0.,
                });
                let initial_gen = v.watch_together.load_gen;

                // Identical in-flight load is deduplicated.
                v.load_watch_together_item("movie-1".into(), 0., true, w, cx);
                assert_eq!(v.watch_together.load_gen, initial_gen);

                // Changing cinema intent via the skip-cinema sentinel supersedes the pending load.
                v.load_watch_together_item(
                    "movie-1".into(),
                    syncplay::SKIP_CINEMA_SENTINEL_SECS,
                    true,
                    w,
                    cx,
                );
                let after_sentinel = v.watch_together.load_gen;
                assert_ne!(after_sentinel, initial_gen);
                let pending = v.watch_together.loading_item.as_ref().unwrap();
                assert!(pending.skip_cinema);
                assert_eq!(pending.start_secs, 0.);

                // Changing to a mid-movie start position supersedes the pending load again.
                v.load_watch_together_item("movie-1".into(), 1800., false, w, cx);
                assert_ne!(v.watch_together.load_gen, after_sentinel);
                let pending = v.watch_together.loading_item.as_ref().unwrap();
                assert!(!pending.skip_cinema);
                assert_eq!(pending.start_secs, 1800.);

                v.leave_watch_together_group(cx);
            });
        });
        let _ = worker.join();
    }

    #[gpui::test]
    fn already_loaded_restart_cancels_in_flight_transcode_switch(cx: &mut gpui::TestAppContext) {
        let (view, vcx) = crate::tests::setup(cx);
        let (server, worker) = mock_room_server(1);
        let server_id = server.id.clone();
        let (socket, _tx) = SyncSocket::test_channel();
        let group = SyncPlayGroup {
            group_id: "g1".into(),
            group_name: "Movie Night".into(),
            state: GroupState::Waiting,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        };
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let mut room = WatchTogether::connect(server, group, socket);
                room.playlist_item_id = "pl-1".into();
                room.playing_item_id = Some("movie-1".into());
                v.watch_together.room = Some(room);
                v.watch.identity = Some((server_id, "movie-1".into()));
                v.watch.engine = Some(crate::player::Player::open(
                    "http://127.0.0.1:1/unused.mp4".into(),
                    String::new(),
                    0.,
                ));
                v.watch.state.duration = 5400.;
                v.watch.state.seekable = false;
                v.watch.state.position = 0.;
                // Simulate monitor_player having already consumed pending_transcode_seek
                // and started an async transcode negotiation for 1800s (from Auto to P720_4).
                v.media.quality_tier = media::QualityTier::P720_4;
                v.media.switching_quality = true;
                v.media.switch_target_secs = Some(1800.);
                v.media.switch_rollback_tier = Some(media::QualityTier::Auto);
                let before_gen = v.media.switch_generation;

                // Matching PauseAt(1800) preserves the in-flight 1800s switch and tier.
                v.apply_sync_directive(SyncDirective::PauseAt(1800.), w, cx);
                assert!(v.media.switching_quality);
                assert_eq!(v.media.switch_generation, before_gen);
                assert_eq!(v.media.quality_tier, media::QualityTier::P720_4);

                // PauseAt(0) cancels the superseded 1800s switch even when position is still 0,
                // and restores the pre-switch quality tier.
                v.apply_sync_directive(SyncDirective::PauseAt(0.), w, cx);
                assert!(!v.media.switching_quality);
                assert_ne!(v.media.switch_generation, before_gen);
                assert_eq!(v.media.quality_tier, media::QualityTier::Auto);

                // Simulate another in-flight 1800s switch superseded by a LoadItem(0) restart.
                v.media.switching_quality = true;
                v.media.switch_target_secs = Some(1800.);
                let before_restart_gen = v.media.switch_generation;

                v.apply_sync_directive(
                    SyncDirective::LoadItem {
                        item_id: "movie-1".into(),
                        start_position_secs: 0.,
                        autoplay: false,
                    },
                    w,
                    cx,
                );

                // The in-flight 1800s transcode switch must be cancelled so its callback
                // cannot install the stale stream over the restarted 0s playback.
                assert!(!v.media.switching_quality);
                assert_ne!(v.media.switch_generation, before_restart_gen);

                v.watch.engine = None;
                v.leave_watch_together_group(cx);
            });
        });
        let _ = worker.join();
    }

    #[gpui::test]
    fn pause_at_changed_position_during_guest_load_supersedes_pending_load(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, vcx) = crate::tests::setup(cx);
        let (server, worker) = mock_room_server(1);
        let (socket, _tx) = SyncSocket::test_channel();
        let group = SyncPlayGroup {
            group_id: "g1".into(),
            group_name: "Movie Night".into(),
            state: GroupState::Waiting,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        };
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let mut room = WatchTogether::connect(server, group, socket);
                room.playlist_item_id = "pl-1".into();
                room.playing_item_id = Some("movie-1".into());
                v.watch_together.room = Some(room);
                v.watch.engine = None;
                v.watch_together.loading_item = Some(PendingRoomLoad {
                    item_id: "movie-1".into(),
                    playlist_item_id: "pl-1".into(),
                    skip_cinema: false,
                    start_secs: 1800.,
                });
                let initial_gen = v.watch_together.load_gen;

                // Matching PauseAt(1800) must not disturb the in-flight load.
                v.apply_sync_directive(SyncDirective::PauseAt(1800.), w, cx);
                assert_eq!(v.watch_together.load_gen, initial_gen);
                assert_eq!(
                    v.watch_together.loading_item.as_ref().unwrap().start_secs,
                    1800.
                );

                // Changed PauseAt(900) before engine exists must supersede the pending load
                // so the guest negotiates and launches at 900s instead of 1800s.
                v.apply_sync_directive(SyncDirective::PauseAt(900.), w, cx);
                let after_900_gen = v.watch_together.load_gen;
                assert_ne!(after_900_gen, initial_gen);
                assert_eq!(
                    v.watch_together.loading_item.as_ref().unwrap().start_secs,
                    900.
                );

                // A PauseAt(0) after a mid-movie load seeks back to 0 without launching cinema.
                v.apply_sync_directive(SyncDirective::PauseAt(0.), w, cx);
                assert_ne!(v.watch_together.load_gen, after_900_gen);
                let pending = v.watch_together.loading_item.as_ref().unwrap();
                assert_eq!(pending.start_secs, 0.);
                assert!(pending.skip_cinema);

                v.leave_watch_together_group(cx);
            });
        });
        let _ = worker.join();
    }

    #[gpui::test]
    fn command_seek_through_poll_does_not_corrupt_pending_load_or_cinema_intent(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::jellyfin::socket::SocketEvent;
        use crate::jellyfin::syncplay::{CommandKind, SyncPlayCommand};
        let (view, vcx) = crate::tests::setup(cx);
        let (server, worker) = mock_room_server(1);
        let server_id = server.id.clone();
        let (socket, tx) = SyncSocket::test_channel();
        let group = SyncPlayGroup {
            group_id: "g1".into(),
            group_name: "Movie Night".into(),
            state: GroupState::Waiting,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        };
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let mut room = WatchTogether::connect(server, group, socket);
                room.playlist_item_id = "pl-1".into();
                room.playing_item_id = Some("movie-1".into());
                v.watch_together.room = Some(room);
                v.watch.engine = None;
                v.watch_together.loading_item = Some(PendingRoomLoad {
                    item_id: "movie-1".into(),
                    playlist_item_id: "pl-1".into(),
                    skip_cinema: false,
                    start_secs: 1800.,
                });
                let initial_gen = v.watch_together.load_gen;

                // CommandKind::Seek(1800.) emits [PauseAt(0.), Seek(1800.)].
                // The synthetic PauseAt(0.) must NOT abort or mutate the matching 1800s load.
                tx.send(SocketEvent::Command(SyncPlayCommand {
                    group_id: "g1".into(),
                    playlist_item_id: Some("pl-1".into()),
                    command: CommandKind::Seek,
                    position_secs: Some(1800.),
                    when_utc_ms: None,
                    emitted_at_ms: None,
                }))
                .unwrap();
                v.poll_watch_together_once(w, cx);
                assert_eq!(v.watch_together.load_gen, initial_gen);
                assert_eq!(
                    v.watch_together.loading_item.as_ref().unwrap().start_secs,
                    1800.
                );

                // CommandKind::Seek(900.) must bump load_gen ONCE (not twice via PauseAt(0.)).
                tx.send(SocketEvent::Command(SyncPlayCommand {
                    group_id: "g1".into(),
                    playlist_item_id: Some("pl-1".into()),
                    command: CommandKind::Seek,
                    position_secs: Some(900.),
                    when_utc_ms: None,
                    emitted_at_ms: None,
                }))
                .unwrap();
                v.poll_watch_together_once(w, cx);
                assert_eq!(v.watch_together.load_gen, initial_gen.wrapping_add(1));
                assert_eq!(
                    v.watch_together.loading_item.as_ref().unwrap().start_secs,
                    900.
                );

                // Ended-playback replay at 0s with skip_cinema=false: current_pos is 5400s,
                // so CommandKind::Seek(0.) emits [PauseAt(5400.), Seek(0.)]. Synthetic
                // PauseAt(5400.) must NOT flip skip_cinema to true.
                v.watch.identity = Some((server_id, "movie-1".into()));
                v.watch.state.ended = true;
                v.watch.state.position = 5400.;
                v.watch_together.loading_item = Some(PendingRoomLoad {
                    item_id: "movie-1".into(),
                    playlist_item_id: "pl-1".into(),
                    skip_cinema: false,
                    start_secs: 0.,
                });
                let replay_gen = v.watch_together.load_gen;
                tx.send(SocketEvent::Command(SyncPlayCommand {
                    group_id: "g1".into(),
                    playlist_item_id: Some("pl-1".into()),
                    command: CommandKind::Seek,
                    position_secs: Some(0.),
                    when_utc_ms: None,
                    emitted_at_ms: None,
                }))
                .unwrap();
                v.poll_watch_together_once(w, cx);
                assert_eq!(v.watch_together.load_gen, replay_gen);
                let pending = v.watch_together.loading_item.as_ref().unwrap();
                assert_eq!(pending.start_secs, 0.);
                assert!(!pending.skip_cinema);

                v.leave_watch_together_group(cx);
            });
        });
        let _ = worker.join();
    }

    #[gpui::test]
    fn play_at_on_non_seekable_transcode_pauses_and_routes_through_transcode_seek(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, vcx) = crate::tests::setup(cx);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            loop {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = std::io::Read::read(&mut stream, &mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let (status, body) = if first_line.contains("AuthenticateByName") {
                    (
                        "200 OK",
                        r#"{"User":{"Id":"u1","Name":"Alex"},"ServerId":"s1","AccessToken":"tok"}"#,
                    )
                } else if first_line.contains("/System/Info") {
                    ("200 OK", r#"{"Id":"s1","ServerName":"Home"}"#)
                } else if first_line.contains("/PlaybackInfo") {
                    (
                        "200 OK",
                        r#"{"PlaySessionId":"ps1","MediaSources":[{"Id":"src-1","SupportsDirectPlay":false,"SupportsDirectStream":false,"SupportsTranscoding":true,"TranscodingUrl":"/Videos/movie-1/stream.ts?PlaySessionId=ps1&VideoCodec=h264","Container":"mkv"}]}"#,
                    )
                } else {
                    ("204 No Content", "")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
                if first_line.contains("/SyncPlay/Leave") {
                    break;
                }
            }
        });
        let server = jellyfin::Server::login(&addr, "Alex", "pw").unwrap();
        let server_id = server.id.clone();
        let (socket, _tx) = SyncSocket::test_channel();
        let group = SyncPlayGroup {
            group_id: "g1".into(),
            group_name: "Movie Night".into(),
            state: GroupState::Playing,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        };
        let movie = jellyfin::Movie::parse(
            &serde_json::json!({
                "Id": "movie-1",
                "Type": "Movie",
                "Name": "Film",
                "RunTimeTicks": 54_000_000_000u64,
                "MediaSources": [{"Id": "src-1", "Name": "1080p", "Container": "mkv"}]
            }),
            &server.id,
        )
        .unwrap();
        let source = movie.sources[0].clone();
        let stream = match server
            .negotiate_stream(
                &movie,
                &source,
                jellyfin::StreamRequest {
                    mode: jellyfin::QualityMode::Auto,
                    max_bitrate_bps: None,
                    allow_conversion: true,
                },
            )
            .unwrap()
        {
            jellyfin::StreamOffer::Ready(s)
            | jellyfin::StreamOffer::ConversionRequired { stream: s, .. } => s,
        };
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let mut room = WatchTogether::connect(server.clone(), group, socket);
                room.playlist_item_id = "pl-1".into();
                room.playing_item_id = Some("movie-1".into());
                v.watch_together.room = Some(room);
                v.watch.identity = Some((server_id, "movie-1".into()));
                v.watch
                    .retry
                    .capture(&server, &movie, &source, &stream, None);
                v.watch.engine = Some(crate::player::Player::open(
                    "http://127.0.0.1:1/unused.mp4".into(),
                    String::new(),
                    0.,
                ));
                v.watch.state.duration = 5400.;
                v.watch.state.seekable = false;
                v.watch.state.position = 0.;
                v.watch.state.paused = true;

                // Authoritative PlayAt(300.) on a transcoded stream prepared at 0s must NOT
                // blindly resume at 0s; it must queue a transcode seek to 300s and mark the
                // replacement stream to start unpaused.
                v.apply_sync_directive(
                    SyncDirective::PlayAt {
                        position_secs: 300.,
                        delay: Duration::ZERO,
                    },
                    w,
                    cx,
                );
                assert_eq!(v.watch.pending_transcode_seek, Some(300.));
                assert_eq!(v.watch.pending_switch_paused, Some(false));

                // Cancelling that PlayAt transcode switch via LoadItem { autoplay: false }
                // must NOT leave pending_switch_paused = Some(false) to auto-play the restart.
                v.media.switching_quality = true;
                v.apply_sync_directive(
                    SyncDirective::LoadItem {
                        item_id: "movie-1".into(),
                        start_position_secs: 600.,
                        autoplay: false,
                    },
                    w,
                    cx,
                );
                assert!(!v.media.switching_quality);
                assert_eq!(v.watch.pending_transcode_seek, Some(600.));
                assert_eq!(v.watch.pending_switch_paused, Some(true));
                assert!(
                    v.watch_together
                        .room
                        .as_ref()
                        .unwrap()
                        .has_pending_seek_wait()
                );

                // Stop and EnterIntermission must also clear any dangling pending_switch_paused.
                v.watch.pending_switch_paused = Some(false);
                v.apply_sync_directive(SyncDirective::Stop, w, cx);
                assert_eq!(v.watch.pending_switch_paused, None);

                v.watch.pending_switch_paused = Some(false);
                v.apply_sync_directive(SyncDirective::EnterIntermission(1800.), w, cx);
                assert_eq!(v.watch.pending_switch_paused, None);

                // Leaving while WaitingForDuration held pending_switch_paused = Some(false)
                // must clear it so solo play/pause is not inverted.
                v.watch.pending_sync_seek = Some(PendingSyncSeek::WaitingForDuration {
                    target: 300.,
                    record_user_seek: false,
                    since: Instant::now(),
                });
                v.watch.pending_switch_paused = Some(false);
                v.watch.engine = None;
                v.leave_watch_together_group(cx);
                assert_eq!(v.watch.pending_switch_paused, None);
            });
        });
        let _ = worker.join();
    }

    #[gpui::test]
    fn deferred_seek_resolving_to_transcode_preserves_newer_unpause(cx: &mut gpui::TestAppContext) {
        use crate::jellyfin::socket::SocketEvent;
        use crate::jellyfin::syncplay::{CommandKind, SyncPlayCommand};
        let (view, vcx) = crate::tests::setup(cx);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            loop {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = std::io::Read::read(&mut stream, &mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let (status, body) = if first_line.contains("AuthenticateByName") {
                    (
                        "200 OK",
                        r#"{"User":{"Id":"u1","Name":"Alex"},"ServerId":"s1","AccessToken":"tok"}"#,
                    )
                } else if first_line.contains("/System/Info") {
                    ("200 OK", r#"{"Id":"s1","ServerName":"Home"}"#)
                } else if first_line.contains("/PlaybackInfo") {
                    (
                        "200 OK",
                        r#"{"PlaySessionId":"ps1","MediaSources":[{"Id":"src-1","SupportsDirectPlay":false,"SupportsDirectStream":false,"SupportsTranscoding":true,"TranscodingUrl":"/Videos/movie-1/stream.ts?PlaySessionId=ps1&VideoCodec=h264","Container":"mkv"}]}"#,
                    )
                } else {
                    ("204 No Content", "")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
                if first_line.contains("/SyncPlay/Leave") {
                    break;
                }
            }
        });
        let server = jellyfin::Server::login(&addr, "Alex", "pw").unwrap();
        let server_id = server.id.clone();
        let (socket, sock_tx) = SyncSocket::test_channel();
        let group = SyncPlayGroup {
            group_id: "g1".into(),
            group_name: "Movie Night".into(),
            state: GroupState::Waiting,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        };
        let movie = jellyfin::Movie::parse(
            &serde_json::json!({
                "Id": "movie-1",
                "Type": "Movie",
                "Name": "Film",
                "RunTimeTicks": 54_000_000_000u64,
                "MediaSources": [{"Id": "src-1", "Name": "1080p", "Container": "mkv"}]
            }),
            &server.id,
        )
        .unwrap();
        let source = movie.sources[0].clone();
        let stream = match server
            .negotiate_stream(
                &movie,
                &source,
                jellyfin::StreamRequest {
                    mode: jellyfin::QualityMode::Auto,
                    max_bitrate_bps: None,
                    allow_conversion: true,
                },
            )
            .unwrap()
        {
            jellyfin::StreamOffer::Ready(s)
            | jellyfin::StreamOffer::ConversionRequired { stream: s, .. } => s,
        };
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let mut room = WatchTogether::connect(server.clone(), group, socket);
                room.playlist_item_id = "pl-1".into();
                room.playing_item_id = Some("movie-1".into());
                v.watch_together.room = Some(room);
                v.watch.identity = Some((server_id, "movie-1".into()));
                v.watch
                    .retry
                    .capture(&server, &movie, &source, &stream, None);
                v.watch.engine = Some(crate::player::Player::open(
                    "http://127.0.0.1:1/unused.mp4".into(),
                    String::new(),
                    0.,
                ));
                v.watch.state.duration = 0.;
                v.watch.state.seekable = false;
                v.watch.state.position = 0.;
                v.watch.state.paused = true;

                // 1. Seek(300.) arrives before duration is known -> WaitingForDuration + paused.
                v.apply_sync_directive(SyncDirective::Seek(300.), w, cx);
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForDuration { target, .. })
                        if (target - 300.).abs() < 0.01
                ));
                assert_eq!(v.watch.pending_switch_paused, Some(true));

                // 2. Authoritative Unpause arrives while still WaitingForDuration.
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Unpause,
                        position_secs: Some(300.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert!(v.watch_together.room.as_ref().unwrap().has_scheduled_play());

                // 3. Duration arrives on a non-seekable transcode: flush_pending_sync_seek
                //    queues pending_transcode_seek(300.) and MUST preserve scheduled_play.
                v.watch.state.duration = 5400.;
                v.flush_pending_sync_seek();
                assert_eq!(v.watch.pending_transcode_seek, Some(300.));
                assert!(v.watch_together.room.as_ref().unwrap().has_scheduled_play());

                v.watch.engine = None;
                v.leave_watch_together_group(cx);
            });
        });
        let _ = worker.join();
    }

    #[gpui::test]
    fn same_poll_load_item_followed_by_seek_or_unpause_does_not_overwrite_target(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::jellyfin::socket::SocketEvent;
        use crate::jellyfin::syncplay::{
            CommandKind, GroupUpdate, PlayQueueItem, PlayQueueUpdate, SyncPlayCommand,
        };
        let (view, vcx) = crate::tests::setup(cx);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        let worker = std::thread::spawn(move || {
            loop {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buf = [0u8; 4096];
                let n = std::io::Read::read(&mut stream, &mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let (status, body) = if first_line.contains("AuthenticateByName") {
                    (
                        "200 OK",
                        r#"{"User":{"Id":"u1","Name":"Alex"},"ServerId":"s1","AccessToken":"tok"}"#,
                    )
                } else if first_line.contains("/System/Info") {
                    ("200 OK", r#"{"Id":"s1","ServerName":"Home"}"#)
                } else if first_line.contains("/PlaybackInfo") {
                    (
                        "200 OK",
                        r#"{"PlaySessionId":"ps1","MediaSources":[{"Id":"src-1","SupportsDirectPlay":false,"SupportsDirectStream":false,"SupportsTranscoding":true,"TranscodingUrl":"/Videos/movie-1/stream.ts?PlaySessionId=ps1&VideoCodec=h264","Container":"mkv"}]}"#,
                    )
                } else {
                    ("204 No Content", "")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = std::io::Write::write_all(&mut stream, resp.as_bytes());
                if first_line.contains("/SyncPlay/Leave") {
                    break;
                }
            }
        });
        let server = jellyfin::Server::login(&addr, "Alex", "pw").unwrap();
        let server_id = server.id.clone();
        let movie_meta = jellyfin::Movie::parse(
            &serde_json::json!({
                "Id": "movie-1",
                "Type": "Movie",
                "Name": "Film",
                "RunTimeTicks": 54_000_000_000u64,
                "MediaSources": [{"Id": "src-1", "Name": "1080p", "Container": "mkv"}]
            }),
            &server.id,
        )
        .unwrap();
        let movie_source = movie_meta.sources[0].clone();
        let transcode_stream = match server
            .negotiate_stream(
                &movie_meta,
                &movie_source,
                jellyfin::StreamRequest {
                    mode: jellyfin::QualityMode::Auto,
                    max_bitrate_bps: None,
                    allow_conversion: true,
                },
            )
            .unwrap()
        {
            jellyfin::StreamOffer::Ready(s)
            | jellyfin::StreamOffer::ConversionRequired { stream: s, .. } => s,
        };
        let (socket, sock_tx) = SyncSocket::test_channel();
        let group = SyncPlayGroup {
            group_id: "g1".into(),
            group_name: "Movie Night".into(),
            state: GroupState::Waiting,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        };
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let mut room = WatchTogether::connect(server.clone(), group, socket);
                room.connected = true;
                room.playlist_item_id = "pl-1".into();
                room.playing_item_id = Some("movie-1".into());
                v.watch_together.room = Some(room);
                v.watch.identity = Some((server_id, "movie-1".into()));
                v.watch.engine = Some(crate::player::Player::open(
                    "http://127.0.0.1:1/unused.mp4".into(),
                    String::new(),
                    0.,
                ));
                v.watch.state.duration = 5400.;
                v.watch.state.seekable = true;
                v.watch.state.position = 0.;
                v.watch.state.paused = true;

                // Subcase A: LoadItem(300.) followed by Seek(600.) in the same poll.
                // LoadItem must NOT overwrite the room's 600s confirmation target with 300s.
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                            reason: "SetCurrentItem".into(),
                            playing_item_index: Some(0),
                            start_position_secs: 300.,
                            is_playing: false,
                            playlist: vec![PlayQueueItem {
                                item_id: "movie-1".into(),
                                playlist_item_id: "pl-1".into(),
                            }],
                        }),
                    })
                    .unwrap();
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Seek,
                        position_secs: Some(600.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert_eq!(
                    v.watch_together.room.as_ref().unwrap().seek_wait_target(),
                    Some(600.)
                );
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForConfirm { target, .. })
                        if (target - 600.).abs() < 0.01
                ));

                // Subcase B: LoadItem(300.) followed by Unpause(600.) in the same poll.
                // LoadItem must NOT dispatch a stale seek to 300s or resurrect seek_wait.
                v.watch.pending_sync_seek = None;
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                            reason: "SetCurrentItem".into(),
                            playing_item_index: Some(0),
                            start_position_secs: 300.,
                            is_playing: true,
                            playlist: vec![PlayQueueItem {
                                item_id: "movie-1".into(),
                                playlist_item_id: "pl-1".into(),
                            }],
                        }),
                    })
                    .unwrap();
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Unpause,
                        position_secs: Some(600.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert!(v.watch.pending_sync_seek.is_none());
                assert!(v.watch.pending_transcode_seek.is_none());
                let room = v.watch_together.room.as_ref().unwrap();
                assert!(room.has_scheduled_play());
                assert!(!room.has_pending_seek_wait());

                // Subcase C: [LoadItem(0.), PauseAt(0.)] with an outstanding dispatched seek
                // to 1800s while snapshot is still 0s must preserve the outstanding target for
                // PauseAt(0.) so PauseAt dispatches a corrective seek back to 0s and tracks
                // its seek_seq confirmation.
                v.watch.pending_sync_seek = Some(PendingSyncSeek::WaitingForConfirm {
                    target: 1800.,
                    seq: 0,
                    since: Instant::now(),
                });
                v.watch.last_seek = None;
                v.watch.state.position = 0.;
                v.watch.state.seek_seq = v.watch.engine.as_ref().unwrap().seek_seq();
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                            reason: "SetCurrentItem".into(),
                            playing_item_index: Some(0),
                            start_position_secs: 0.,
                            is_playing: false,
                            playlist: vec![PlayQueueItem {
                                item_id: "movie-1".into(),
                                playlist_item_id: "pl-1".into(),
                            }],
                        }),
                    })
                    .unwrap();
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Pause,
                        position_secs: Some(0.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert!(
                    v.watch.last_seek.is_some(),
                    "PauseAt(0.) must dispatch corrective seek after LoadItem(0.) preserved WaitingForConfirm(1800.)"
                );
                let corrective_seq = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForConfirm { target, seq, .. })
                        if target == 0. && seq == corrective_seq
                ));
                v.watch.state.seek_seq = corrective_seq;
                v.flush_pending_sync_seek();
                assert!(v.watch.pending_sync_seek.is_none());

                // Subcase D: [Pause(300.), Unpause(600., future)] and [Seek(300.), Unpause(600.)]
                // on an actively playing engine must PAUSE playback until the scheduled start
                // while NOT dispatching a stale seek to 300s.
                let future_utc_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_millis() as i64
                    + 5_000;
                v.watch.pending_sync_seek = None;
                v.watch.last_seek = None;
                v.watch.state.paused = false;
                v.watch.pending_switch_paused = None;
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Pause,
                        position_secs: Some(300.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Unpause,
                        position_secs: Some(600.),
                        when_utc_ms: Some(future_utc_ms),
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert!(v.watch.pending_sync_seek.is_none());
                assert!(v.watch.last_seek.is_none());
                assert_eq!(v.watch.pending_switch_paused, Some(true));
                assert!(v.watch_together.room.as_ref().unwrap().has_scheduled_play());

                v.watch.pending_switch_paused = None;
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Seek,
                        position_secs: Some(300.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Unpause,
                        position_secs: Some(600.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert!(v.watch.pending_sync_seek.is_none());
                assert!(v.watch.last_seek.is_none());
                assert_eq!(v.watch.pending_switch_paused, Some(true));
                assert!(v.watch_together.room.as_ref().unwrap().has_scheduled_play());

                // Subcase E: [LoadItem(0.), Unpause(0.)] with an outstanding dispatched seek
                // to 1800s and a stale 0s snapshot must preserve the 1800s target in
                // superseded_sync_seek (without blocking PlayAt) and consume it when PlayAt fires.
                v.watch.state.seek_seq = v.watch.engine.as_ref().unwrap().seek_seq();
                v.watch.pending_sync_seek = Some(PendingSyncSeek::WaitingForConfirm {
                    target: 1800.,
                    seq: 0,
                    since: Instant::now(),
                });
                v.watch.state.position = 0.;
                v.watch.state.paused = true;
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                            reason: "SetCurrentItem".into(),
                            playing_item_index: Some(0),
                            start_position_secs: 0.,
                            is_playing: true,
                            playlist: vec![PlayQueueItem {
                                item_id: "movie-1".into(),
                                playlist_item_id: "pl-1".into(),
                            }],
                        }),
                    })
                    .unwrap();
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Unpause,
                        position_secs: Some(0.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert!(v.watch.pending_sync_seek.is_none());
                assert_eq!(
                    v.watch.superseded_sync_seek.map(|(t, _)| t),
                    Some(1800.)
                );
                assert!(v.watch_together.room.as_ref().unwrap().has_scheduled_play());
                // Next poll fires PlayAt(0.), which consumes superseded_sync_seek(1800.)
                // so a corrective seek to 0s is issued before resuming.
                v.poll_watch_together_once(w, cx);
                assert_eq!(v.watch.superseded_sync_seek, None);
                assert_eq!(v.watch.pending_switch_paused, Some(false));

                // Subcase E2: Direct PlayAt(1800.) followed immediately by PauseAt(0.) before
                // the player snapshot advances from 0s must record the dispatched PlayAt target
                // so PauseAt(0.) dispatches a corrective seek back to 0s.
                v.watch.state.position = 0.;
                v.watch.last_seek = None;
                v.apply_sync_directive(
                    SyncDirective::PlayAt {
                        position_secs: 1800.,
                        delay: Duration::ZERO,
                    },
                    w,
                    cx,
                );
                assert_eq!(
                    v.watch.superseded_sync_seek.map(|(t, _)| t),
                    Some(1800.)
                );
                v.apply_sync_directive(SyncDirective::PauseAt(0.), w, cx);
                assert!(
                    v.watch.last_seek.is_some(),
                    "PauseAt(0.) must dispatch corrective seek after PlayAt(1800.) while snapshot is still 0s"
                );
                assert_eq!(v.watch.superseded_sync_seek, None);

                // Subcase G: Restarting the same movie from 0s during/past an Ice Cream Break
                // must recalculate the break mark from 0s and keep it unarmed via monotonic
                // `Player::seek_seq` (plus deferred/transcode guards) across every stale or
                // superseded snapshot until the final seek completes, whereas an ordinary
                // reconnect keeps an explicitly dismissed break suppressed.
                let tick_snap =
                    |v: &mut Session, pos: f64, dur: f64, paused: bool, seq: u64, cx: &mut Context<Session>| {
                        let snap = Snapshot {
                            position: pos,
                            duration: dur,
                            paused,
                            seekable: v.watch.state.seekable,
                            seek_seq: seq,
                            ..Default::default()
                        };
                        v.watch.intermission_tick(&snap, cx);
                        v.watch.state.position = snap.position;
                        v.watch.state.duration = snap.duration;
                        v.watch.state.paused = snap.paused;
                        v.watch.state.seek_seq = snap.seek_seq;
                    };
                let reset_subcase = |v: &mut Session, pos: f64, paused: bool, cx: &mut Context<Session>| {
                    let cur_seq = v.watch.engine.as_ref().unwrap().seek_seq();
                    v.watch.pending_sync_seek = None;
                    v.watch.pending_transcode_seek = None;
                    v.watch.superseded_sync_seek = None;
                    v.watch.last_seek = None;
                    v.watch.state.seekable = true;
                    v.watch.state.duration = 5400.;
                    v.watch.state.position = pos;
                    v.watch.state.paused = paused;
                    v.watch.state.seek_seq = cur_seq;
                    v.watch
                        .screening
                        .set_metadata_intermission_for_test(5400., Some(2700.));
                    v.watch.align_screening_for_watch_together_at(0., true, cx);
                    cur_seq
                };

                // 1. Direct-play restart during active break at 2700s.
                let s0 = reset_subcase(v, 2700., true, cx);
                v.watch.enter_group_intermission(2700., cx);
                assert!(v.watch.screening.in_break());
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                            reason: "SetCurrentItem".into(),
                            playing_item_index: Some(0),
                            start_position_secs: 0.,
                            is_playing: false,
                            playlist: vec![PlayQueueItem {
                                item_id: "movie-1".into(),
                                playlist_item_id: "pl-1".into(),
                            }],
                        }),
                    })
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                let s1 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s1 > s0);
                assert!(!v.watch.screening.in_break());
                assert!(!v.watch.screening.is_break_dismissed());
                assert_eq!(v.watch.screening.intermission_mark(), None);
                for stale_pos in [2700., 3000.] {
                    tick_snap(v, stale_pos, 5400., true, s0, cx);
                    assert!(!v.watch.screening.is_break_dismissed());
                    assert!(!v.watch.screening.in_break());
                }
                // Even if playback resumes briefly before snapshot catches up, stale 2700.5s
                // poll must NOT trigger EnterIntermission.
                v.watch.state.position = 2700.5;
                v.watch.state.paused = false;
                v.watch.state.buffering = false;
                v.watch.pending_sync_seek = None;
                v.poll_watch_together_once(w, cx);
                assert!(!v.watch.screening.in_break());
                // Once seek `s1` completes at 0s, the guard clears and the 2700s break arms.
                tick_snap(v, 0., 5400., false, s1, cx);
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));
                // Crossing 2700s later triggers the Ice Cream Break normally.
                v.watch.state.position = 2699.2;
                v.watch.last_seek = None;
                tick_snap(v, 2700.5, 5400., false, s1, cx);
                assert!(v.watch.screening.in_break());
                v.watch.finish_break_immediately(cx);

                // 2. Same-poll [SetCurrentItem(0.), Unpause(0.)] while past the break (3000s):
                // Poll 1 defers seek to Poll 2's PlayAt(0.), holding stale 3000s ticks unarmed.
                let s0 = reset_subcase(v, 3000., true, cx);
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                            reason: "SetCurrentItem".into(),
                            playing_item_index: Some(0),
                            start_position_secs: 0.,
                            is_playing: true,
                            playlist: vec![PlayQueueItem {
                                item_id: "movie-1".into(),
                                playlist_item_id: "pl-1".into(),
                            }],
                        }),
                    })
                    .unwrap();
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Unpause,
                        position_secs: Some(0.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert!(v.watch.pending_sync_seek.is_none());
                assert!(!v.watch.screening.is_break_dismissed());
                assert_eq!(v.watch.screening.intermission_mark(), None);
                tick_snap(v, 3000., 5400., true, s0, cx);
                assert!(!v.watch.screening.is_break_dismissed());
                // Poll 2 dispatches PlayAt(0.) -> engine.seek(0.) advances seek_seq -> s1.
                v.poll_watch_together_once(w, cx);
                let s1 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s1 > s0);
                tick_snap(v, 3000., 5400., false, s0, cx);
                assert!(!v.watch.screening.is_break_dismissed());
                tick_snap(v, 0., 5400., false, s1, cx);
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));

                // 3. Non-seekable transcode restart at 3000s with an active retry target:
                // queues pending_transcode_seek(0.) and survives stale 3000s ticks until
                // seamless replacement (or cancellation) clears the transcode guard.
                let s0 = reset_subcase(v, 3000., true, cx);
                v.watch.retry.capture(
                    &server,
                    &movie_meta,
                    &movie_source,
                    &transcode_stream,
                    None,
                );
                v.watch.state.seekable = false;
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                            reason: "SetCurrentItem".into(),
                            playing_item_index: Some(0),
                            start_position_secs: 0.,
                            is_playing: false,
                            playlist: vec![PlayQueueItem {
                                item_id: "movie-1".into(),
                                playlist_item_id: "pl-1".into(),
                            }],
                        }),
                    })
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert_eq!(v.watch.pending_transcode_seek, Some(0.));
                tick_snap(v, 3000., 5400., true, s0, cx);
                assert!(!v.watch.screening.is_break_dismissed());
                assert_eq!(v.watch.screening.intermission_mark(), None);
                v.watch.pending_transcode_seek = None;
                v.watch.screening.clear_transcode_break_guard();
                v.watch.state.seekable = true;
                tick_snap(v, 0., 5400., true, s0, cx);
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));

                // 4. Outstanding dispatched seek to 3000s while snapshot still reads 0s:
                // fresh restart to 0s advances seek_seq -> s2; pre-jump (s0) and transient
                // 3000s (s1) snapshots stay unarmed, and corrective 0s (s2) arms 2700s.
                let s0 = reset_subcase(v, 0., true, cx);
                v.apply_sync_directive(SyncDirective::Seek(3000.), w, cx);
                let s1 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s1 > s0);
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                            reason: "SetCurrentItem".into(),
                            playing_item_index: Some(0),
                            start_position_secs: 0.,
                            is_playing: false,
                            playlist: vec![PlayQueueItem {
                                item_id: "movie-1".into(),
                                playlist_item_id: "pl-1".into(),
                            }],
                        }),
                    })
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                let s2 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s2 > s1);
                tick_snap(v, 0.02, 5400., true, s0, cx);
                assert_eq!(v.watch.screening.intermission_mark(), None);
                tick_snap(v, 3000., 5400., true, s1, cx);
                assert!(!v.watch.screening.is_break_dismissed());
                assert!(!v.watch.screening.in_break());
                assert_eq!(v.watch.screening.intermission_mark(), None);
                tick_snap(v, 0., 5400., true, s2, cx);
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));

                // 5. Same-poll [SetCurrentItem(0.), Seek(2697.)] and [SetCurrentItem(0.), Unpause(2697.)]
                // at 2696s (including with an outstanding 2700.2s seek): no stranded guard,
                // and normal crossing at 2700.5s enters intermission cleanly.
                let s0 = reset_subcase(v, 2696., false, cx);
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                            reason: "SetCurrentItem".into(),
                            playing_item_index: Some(0),
                            start_position_secs: 0.,
                            is_playing: false,
                            playlist: vec![PlayQueueItem {
                                item_id: "movie-1".into(),
                                playlist_item_id: "pl-1".into(),
                            }],
                        }),
                    })
                    .unwrap();
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Seek,
                        position_secs: Some(2697.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                let s1 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s1 > s0);
                tick_snap(v, 2697., 5400., true, s1, cx);
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));
                v.watch.state.position = 2699.2;
                v.watch.last_seek = None;
                tick_snap(v, 2700.5, 5400., false, s1, cx);
                assert!(v.watch.screening.in_break());
                v.watch.finish_break_immediately(cx);

                // [SetCurrentItem(0.), Unpause(2697.)] at 2696s with pending 2700.2s seek:
                // Poll 1 holds stale 2700.2s (s1), Poll 2 PlayAt(2697.) advances to s2,
                // landing at 2697.6s (s2) clears immediately without any phantom duplicate.
                let s0 = reset_subcase(v, 2696., true, cx);
                v.apply_sync_directive(SyncDirective::Seek(2700.2), w, cx);
                let s1 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s1 > s0);
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                            reason: "SetCurrentItem".into(),
                            playing_item_index: Some(0),
                            start_position_secs: 0.,
                            is_playing: true,
                            playlist: vec![PlayQueueItem {
                                item_id: "movie-1".into(),
                                playlist_item_id: "pl-1".into(),
                            }],
                        }),
                    })
                    .unwrap();
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Unpause,
                        position_secs: Some(2697.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                tick_snap(v, 2700.2, 5400., true, s1, cx);
                assert!(!v.watch.screening.is_break_dismissed());
                assert_eq!(v.watch.screening.intermission_mark(), None);
                v.poll_watch_together_once(w, cx);
                let s2 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s2 > s1);
                tick_snap(v, 2697.6, 5400., false, s2, cx);
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));
                v.watch.state.position = 2699.2;
                v.watch.last_seek = None;
                tick_snap(v, 2700.5, 5400., false, s2, cx);
                assert!(v.watch.screening.in_break());
                v.watch.finish_break_immediately(cx);

                // 6. Drift correction crossing the break right after superseded 3000s -> PlayAt(2697.):
                let s0 = reset_subcase(v, 0., false, cx);
                v.apply_sync_directive(SyncDirective::Seek(3000.), w, cx);
                let s1 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s1 > s0);
                v.apply_sync_directive(
                    SyncDirective::PlayAt {
                        position_secs: 2697.,
                        delay: Duration::ZERO,
                    },
                    w,
                    cx,
                );
                let s2 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s2 > s1);
                tick_snap(v, 2697., 5400., false, s2, cx);
                v.watch.state.position = 2698.9;
                v.watch.last_seek = None;
                v.apply_sync_directive(SyncDirective::DriftSeek(2702.), w, cx);
                let s3 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s3 > s2);
                assert!(v.watch.last_seek.is_none());
                // libmpv reports 2702s while still seeking (at old seek_seq s2) before
                // playback restarts at s3; held tick replaces self.state.position = 2702
                // yet preserving crossing_origin (2698.9) lets the s3 tick enter break.
                tick_snap(v, 2702., 5400., false, s2, cx);
                assert!(!v.watch.screening.is_break_dismissed());
                assert!(!v.watch.screening.in_break());
                tick_snap(v, 2702., 5400., false, s3, cx);
                assert!(v.watch.screening.in_break());
                assert_eq!(v.watch.screening.take_intermission_entered(), Some(2700.));
                v.watch.finish_break_immediately(cx);

                // Deferred PlayAt across the break while duration is initially unknown:
                // PlayAt(2702.) from 2698.9s must preserve automatic crossing intent through
                // WaitingForDuration -> flush_pending_sync_seek -> held 2702s -> landed 2702s.
                let s0 = reset_subcase(v, 2698.9, true, cx);
                v.watch.state.duration = 0.;
                v.watch.last_seek = None;
                v.apply_sync_directive(
                    SyncDirective::PlayAt {
                        position_secs: 2702.,
                        delay: Duration::ZERO,
                    },
                    w,
                    cx,
                );
                assert!(v.watch.last_seek.is_none());
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForDuration {
                        record_user_seek: false,
                        ..
                    })
                ));
                tick_snap(v, 2698.9, 5400., true, s0, cx);
                v.flush_pending_sync_seek();
                let s1 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s1 > s0);
                assert!(v.watch.last_seek.is_none());
                tick_snap(v, 2702., 5400., false, s0, cx);
                assert!(!v.watch.screening.is_break_dismissed());
                assert!(!v.watch.screening.in_break());
                tick_snap(v, 2702., 5400., false, s1, cx);
                assert!(v.watch.screening.in_break());
                assert_eq!(v.watch.screening.take_intermission_entered(), Some(2700.));
                v.watch.finish_break_immediately(cx);
                v.watch_together.room.as_mut().unwrap().clear_deferred_play();

                // If an explicit PauseAt supersedes that deferred PlayAt at the same target
                // before duration arrives (so intermission_mark is still pending duration),
                // it upgrades the deferred seek to a member seek so landing at 2702s
                // dismisses the break instead of entering it.
                let s0 = reset_subcase(v, 2698.9, true, cx);
                v.watch.state.duration = 0.;
                v.watch.screening.set_metadata_intermission_for_test(0., None);
                v.watch.align_screening_for_watch_together_at(0., true, cx);
                v.watch.last_seek = None;
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::StateUpdate {
                            state: GroupState::Playing,
                            reason: "Unpause".into(),
                        },
                    })
                    .unwrap();
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Unpause,
                        position_secs: Some(2702.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForDuration {
                        target,
                        record_user_seek: false,
                        ..
                    }) if (target - 2702.).abs() < 0.01
                ));
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Pause,
                        position_secs: Some(2702.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForDuration {
                        target,
                        record_user_seek: true,
                        ..
                    }) if (target - 2702.).abs() < 0.01
                ));
                assert!(
                    v.watch_together
                        .room
                        .as_ref()
                        .unwrap()
                        .has_pending_seek_wait()
                );
                tick_snap(v, 2698.9, 5400., true, s0, cx);
                v.flush_pending_sync_seek();
                let s1 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s1 > s0);
                // Even if >2s elapsed before landing, suppress_crossing_until_seq still
                // suppresses break entry for the upgraded explicit PauseAt seek.
                v.watch.last_seek = None;
                tick_snap(v, 2702., 5400., true, s1, cx);
                assert!(!v.watch.screening.in_break());
                assert!(v.watch.screening.is_break_dismissed());

                // Window A: deferred PlayAt(2702.) flushes into WaitingForConfirm first, THEN
                // matching PauseAt(2702.) arrives before s1 completes -> must upgrade the
                // in-flight automatic seek to explicit suppression so landing paused dismisses.
                let s0 = reset_subcase(v, 2698.9, true, cx);
                v.watch.state.duration = 0.;
                v.watch.last_seek = None;
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::StateUpdate {
                            state: GroupState::Playing,
                            reason: "Unpause".into(),
                        },
                    })
                    .unwrap();
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Unpause,
                        position_secs: Some(2702.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForDuration {
                        target,
                        record_user_seek: false,
                        ..
                    }) if (target - 2702.).abs() < 0.01
                ));
                tick_snap(v, 2698.9, 5400., true, s0, cx);
                v.flush_pending_sync_seek();
                let s1 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s1 > s0);
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForConfirm { target, seq, .. })
                        if (target - 2702.).abs() < 0.01 && seq == s1
                ));
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Pause,
                        position_secs: Some(2702.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                v.watch.last_seek = None;
                tick_snap(v, 2702., 5400., true, s1, cx);
                assert!(!v.watch.screening.in_break());
                assert!(v.watch.screening.is_break_dismissed());

                // Window B: direct PlayAt(2702.) dispatches s1 and libmpv reports a held
                // 2702s snapshot @ s0 before PauseAt(2702.) arrives -> PauseAt must still
                // upgrade s1 to explicit suppression so landing paused dismisses the break.
                let s0 = reset_subcase(v, 2698.9, false, cx);
                v.apply_sync_directive(
                    SyncDirective::PlayAt {
                        position_secs: 2702.,
                        delay: Duration::ZERO,
                    },
                    w,
                    cx,
                );
                let s1 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s1 > s0);
                tick_snap(v, 2702., 5400., false, s0, cx);
                assert!(!v.watch.screening.in_break());
                assert!(!v.watch.screening.is_break_dismissed());
                v.apply_sync_directive(SyncDirective::PauseAt(2702.), w, cx);
                v.watch.last_seek = None;
                tick_snap(v, 2702., 5400., true, s1, cx);
                assert!(!v.watch.screening.in_break());
                assert!(v.watch.screening.is_break_dismissed());

                // Non-seekable transcode PlayAt(2702.) from 2698.9s must capture
                // pending_transcode_crossing AND keep intermission_mark() guarded while
                // negotiating so a socket Pause(2702.) routes through PauseAt (not peer
                // EnterIntermission), clears pending_transcode_crossing, keeps the
                // matching switch alive, and arms room.expect_seek_confirmation across
                // multiple polls.
                let s0 = reset_subcase(v, 2698.9, false, cx);
                v.watch.state.seekable = false;
                v.watch.retry.capture(
                    &server,
                    &movie_meta,
                    &movie_source,
                    &transcode_stream,
                    None,
                );
                v.apply_sync_directive(
                    SyncDirective::PlayAt {
                        position_secs: 2702.,
                        delay: Duration::ZERO,
                    },
                    w,
                    cx,
                );
                assert_eq!(v.watch.pending_transcode_seek, Some(2702.));
                assert_eq!(v.watch.pending_transcode_crossing, Some((2700., 2698.9)));
                assert_eq!(v.watch.screening.intermission_mark(), None);
                // Simulate monitor_player starting quality switch negotiation at 2702s.
                v.watch.pending_transcode_seek = None;
                v.media.switching_quality = true;
                v.media.switch_target_secs = Some(2702.);
                v.watch_together.room.as_mut().unwrap().clear_seek_wait_for_test();
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Pause,
                        position_secs: Some(2702.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert!(!v.watch.screening.in_break());
                assert!(v.media.switching_quality);
                assert_eq!(v.watch.pending_transcode_crossing, None);
                assert_eq!(v.watch.screening.intermission_mark(), None);
                assert_eq!(
                    v.watch_together.room.as_ref().unwrap().seek_wait_target(),
                    Some(2702.)
                );
                // A second poll while still negotiating must also stay guarded (no late
                // peer-break takeover via pending_break_pause).
                v.poll_watch_together_once(w, cx);
                assert!(!v.watch.screening.in_break());
                assert!(v.media.switching_quality);
                // If negotiation fails within 2s (media.rs error path: clear guard +
                // abort_seek_wait), the consumed Pause(2702.) candidate must NOT trigger
                // a delayed false peer intermission on the next poll.
                v.media.switching_quality = false;
                v.media.switch_target_secs = None;
                let _ = v.watch.screening.clear_transcode_break_guard();
                v.watch_together.room.as_mut().unwrap().abort_seek_wait();
                v.poll_watch_together_once(w, cx);
                assert!(!v.watch.screening.in_break());
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));

                // Preloading replacement at 2702s (preserved_crossing = (2700., 2698.9)):
                // (a) Superseding socket Pause(0.) even on a 0s/buffering preload snapshot
                //     must still see pending_replacement_target(2702.), queue replacement at
                //     0s, clear crossing_origin, preserve at=2700., and stay guarded.
                let break_opts = crate::cinema::Options {
                    breaks: true,
                    threshold: 60,
                    ..Default::default()
                };
                let mut repl_movie = movie_meta.clone();
                repl_movie.resume = 2702.;
                v.prepare_screening(
                    server.clone(),
                    repl_movie.clone(),
                    None,
                    break_opts.clone(),
                    screening::ScreeningStart::Feature {
                        preserve_break_dismissed: false,
                        seamless_switch: true,
                        preserved_crossing: Some((2700., 2698.9)),
                    },
                    cx,
                );
                v.watch.state.seekable = false;
                v.watch.state.position = 0.;
                v.watch.state.duration = 5400.;
                v.watch.state.buffering = true;
                v.watch.pending_transcode_seek = None;
                v.watch_together.room.as_mut().unwrap().clear_seek_wait_for_test();
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Pause,
                        position_secs: Some(0.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert_eq!(v.watch.pending_transcode_seek, Some(0.));
                assert!(!v.watch.screening.is_break_dismissed());
                assert_eq!(v.watch.screening.crossing_origin_pos(), None);
                assert_eq!(v.watch.screening.intermission_mark(), None);
                assert_eq!(
                    v.watch_together.room.as_ref().unwrap().seek_wait_target(),
                    Some(0.)
                );
                v.watch.pending_transcode_seek = None;

                // (b) Matching socket Pause(2702.) during preload at 2702s must NOT queue
                //     a redundant replacement and must dismiss the preserved break.
                v.prepare_screening(
                    server.clone(),
                    repl_movie.clone(),
                    None,
                    break_opts.clone(),
                    screening::ScreeningStart::Feature {
                        preserve_break_dismissed: false,
                        seamless_switch: true,
                        preserved_crossing: Some((2700., 2698.9)),
                    },
                    cx,
                );
                v.watch.state.seekable = false;
                v.watch.state.position = 2702.;
                v.watch.state.duration = 5400.;
                v.watch.state.buffering = true;
                v.watch.pending_transcode_seek = None;
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Pause,
                        position_secs: Some(2702.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert_eq!(v.watch.pending_transcode_seek, None);
                assert!(v.watch.screening.is_break_dismissed());
                assert!(!v.watch.screening.in_break());
                v.watch.last_seek = Some(Instant::now() - Duration::from_secs(5));
                tick_snap(v, 2702., 5400., true, s0, cx);
                assert!(!v.watch.screening.in_break());

                // (c) Explicit socket Seek(2702.) during preload (duration == 0.) must also
                //     upgrade/dismiss the preserved crossing so >2s startup never enters break.
                v.prepare_screening(
                    server.clone(),
                    repl_movie.clone(),
                    None,
                    break_opts.clone(),
                    screening::ScreeningStart::Feature {
                        preserve_break_dismissed: false,
                        seamless_switch: true,
                        preserved_crossing: Some((2700., 2698.9)),
                    },
                    cx,
                );
                v.watch.state.seekable = false;
                v.watch.state.position = 2702.;
                v.watch.state.duration = 0.;
                v.watch.state.buffering = true;
                v.watch.pending_sync_seek = None;
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Seek,
                        position_secs: Some(2702.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert!(v.watch.screening.is_break_dismissed());
                assert!(!v.watch.screening.in_break());
                v.watch.last_seek = Some(Instant::now() - Duration::from_secs(5));
                tick_snap(v, 2702., 5400., true, s0, cx);
                assert!(!v.watch.screening.in_break());
                assert!(v.watch.screening.is_break_dismissed());
                v.watch.pending_sync_seek = None;

                // (d) Fresh LoadItem(0.) during 2702s preload must clear crossing_origin
                //     (so pending_replacement_target() does not report 0s), and if the old
                //     stream publishes an unpaused/unbuffered 2702s snapshot before pause
                //     and the 0s replacement fails, polling WatchTogether before the next
                //     player tick must NOT enter a false room-level intermission (even if
                //     the group is in Playing state).
                for is_playing in [false, true] {
                    v.prepare_screening(
                        server.clone(),
                        repl_movie.clone(),
                        None,
                        break_opts.clone(),
                        screening::ScreeningStart::Feature {
                            preserve_break_dismissed: false,
                            seamless_switch: true,
                            preserved_crossing: Some((2700., 2698.9)),
                        },
                        cx,
                    );
                    v.watch.state.seekable = false;
                    v.watch.state.position = 2702.;
                    v.watch.state.duration = 5400.;
                    v.watch.state.buffering = true;
                    v.watch.pending_transcode_seek = None;
                    sock_tx
                        .send(SocketEvent::GroupUpdate {
                            group_id: Some("g1".into()),
                            update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                                reason: "SetCurrentItem".into(),
                                playing_item_index: Some(0),
                                start_position_secs: 0.,
                                is_playing,
                                playlist: vec![PlayQueueItem {
                                    item_id: "movie-1".into(),
                                    playlist_item_id: "pl-1".into(),
                                }],
                            }),
                        })
                        .unwrap();
                    let expected_state = if is_playing {
                        GroupState::Playing
                    } else {
                        GroupState::Paused
                    };
                    sock_tx
                        .send(SocketEvent::GroupUpdate {
                            group_id: Some("g1".into()),
                            update: GroupUpdate::StateUpdate {
                                state: expected_state,
                                reason: if is_playing { "Unpause" } else { "Pause" }.into(),
                            },
                        })
                        .unwrap();
                    v.poll_watch_together_once(w, cx);
                    assert_eq!(v.watch.pending_transcode_seek, Some(0.));
                    assert_eq!(v.watch.screening.crossing_origin_pos(), None);
                    assert_eq!(v.watch.screening.pending_replacement_target(), None);
                    // While replacement negotiation is pending, the old stream publishes an
                    // unpaused, unbuffered 2702s snapshot before processing the async pause.
                    tick_snap(v, 2702., 5400., false, s0, cx);
                    v.watch.state.buffering = false;
                    assert!(!v.watch.screening.in_break());
                    assert_eq!(v.watch.screening.intermission_mark(), None);
                    // Simulate failed 0s replacement negotiation, then poll WatchTogether
                    // BEFORE another player tick runs.
                    v.watch.pending_transcode_seek = None;
                    let had_guard = v.watch.screening.clear_transcode_break_guard();
                    assert!(had_guard);
                    let room = v.watch_together.room.as_mut().unwrap();
                    assert!(room.has_pending_seek_wait());
                    room.abort_seek_wait();
                    assert_eq!(room.group.state, expected_state);
                    assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));
                    v.poll_watch_together_once(w, cx);
                    assert!(!v.watch.screening.in_break());
                    // Subsequent player tick at stale 2702s must also dismiss without entering.
                    v.watch.last_seek = Some(Instant::now() - Duration::from_secs(5));
                    tick_snap(v, 2702., 5400., false, s0, cx);
                    assert!(!v.watch.screening.in_break());
                }

                // (d2) Same-poll [SetCurrentItem(0., is_playing: true), Unpause(0.)] ->
                //      PlayAt(0.) on a non-seekable transcode does NOT arm SeekWait::Player,
                //      while group.state == Playing. If that guarded transcode negotiation
                //      fails after an unpaused/unbuffered 2702s snapshot, mark_seek_failed
                //      must still suppress a false room-level break on the pre-tick poll.
                v.prepare_screening(
                    server.clone(),
                    repl_movie.clone(),
                    None,
                    break_opts.clone(),
                    screening::ScreeningStart::Feature {
                        preserve_break_dismissed: false,
                        seamless_switch: true,
                        preserved_crossing: Some((2700., 2698.9)),
                    },
                    cx,
                );
                v.watch.state.seekable = false;
                v.watch.state.position = 2702.;
                v.watch.state.duration = 5400.;
                v.watch.state.paused = false;
                v.watch.state.buffering = false;
                v.watch.pending_transcode_seek = None;
                v.watch.pending_sync_seek = None;
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                            reason: "SetCurrentItem".into(),
                            playing_item_index: Some(0),
                            start_position_secs: 0.,
                            is_playing: true,
                            playlist: vec![PlayQueueItem {
                                item_id: "movie-1".into(),
                                playlist_item_id: "pl-1".into(),
                            }],
                        }),
                    })
                    .unwrap();
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Unpause,
                        position_secs: Some(0.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::StateUpdate {
                            state: GroupState::Playing,
                            reason: "Unpause".into(),
                        },
                    })
                    .unwrap();
                // Poll 1: LoadItem defers seek to scheduled PlayAt(0.).
                v.poll_watch_together_once(w, cx);
                assert!(v.watch_together.room.as_ref().unwrap().has_scheduled_play());
                // Poll 2: PlayAt(0.) queues pending_transcode_seek(~0.) with no SeekWait::Player.
                v.poll_watch_together_once(w, cx);
                assert!(v.watch.pending_transcode_seek.is_some_and(|t| t < 1.0));
                assert!(!v.watch_together.room.as_ref().unwrap().has_pending_seek_wait());
                assert_eq!(v.watch.screening.intermission_mark(), None);
                // Old stream publishes unpaused/unbuffered 2702s snapshot while negotiating.
                tick_snap(v, 2702., 5400., false, s0, cx);
                v.watch.state.buffering = false;
                // Negotiation fails: clear_transcode_break_guard returns true -> mark_seek_failed.
                v.watch.pending_transcode_seek = None;
                let had_guard = v.watch.screening.clear_transcode_break_guard();
                assert!(had_guard);
                let room = v.watch_together.room.as_mut().unwrap();
                room.abort_seek_wait();
                room.mark_seek_failed();
                assert_eq!(room.group.state, GroupState::Playing);
                assert!(!room.has_pending_seek_wait());
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));
                v.poll_watch_together_once(w, cx);
                assert!(!v.watch.screening.in_break());
                v.watch.last_seek = Some(Instant::now() - Duration::from_secs(5));
                tick_snap(v, 2702., 5400., false, s0, cx);
                assert!(!v.watch.screening.in_break());

                // (e) Non-fresh LoadItem(2705., autoplay: false) during duration==0 preload
                //     (unknown metadata + playback duration) must upgrade/dismiss the
                //     preserved crossing so >2s startup never enters.
                repl_movie.duration = 0.;
                v.prepare_screening(
                    server.clone(),
                    repl_movie,
                    None,
                    break_opts,
                    screening::ScreeningStart::Feature {
                        preserve_break_dismissed: false,
                        seamless_switch: true,
                        preserved_crossing: Some((2700., 2698.9)),
                    },
                    cx,
                );
                v.watch.state.seekable = false;
                v.watch.state.position = 2702.;
                v.watch.state.duration = 0.;
                v.watch.state.buffering = true;
                v.watch.pending_sync_seek = None;
                v.apply_sync_directive(
                    SyncDirective::LoadItem {
                        item_id: "movie-1".into(),
                        start_position_secs: 2705.,
                        autoplay: false,
                    },
                    w,
                    cx,
                );
                assert!(v.watch.screening.is_break_dismissed());
                assert_eq!(v.watch.screening.intermission_mark(), None);
                assert_eq!(v.watch.screening.crossing_origin_pos(), None);
                v.watch.last_seek = Some(Instant::now() - Duration::from_secs(5));
                tick_snap(v, 2702., 5400., true, s0, cx);
                assert!(!v.watch.screening.in_break());
                v.watch.pending_sync_seek = None;
                v.watch.retry.clear();
                let _ = s0;

                // Superseded DriftSeek(110.) -> PauseAt(100.) while snapshot still reads
                // 100s must record the dispatched drift target, dispatch a corrective seek
                // back to 100s, and arm WaitingForConfirm on the new seek_seq.
                let s0 = reset_subcase(v, 100., false, cx);
                v.apply_sync_directive(SyncDirective::DriftSeek(110.), w, cx);
                let s1 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s1 > s0);
                assert_eq!(v.watch.superseded_sync_seek.map(|(t, _)| t), Some(110.));
                v.watch.last_seek = None;
                v.apply_sync_directive(SyncDirective::PauseAt(100.), w, cx);
                let s2 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s2 > s1);
                assert!(v.watch.last_seek.is_some());
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForConfirm { target, seq, .. })
                        if (target - 100.).abs() < 0.01 && seq == s2
                ));
                v.watch.state.seek_seq = s2;
                v.flush_pending_sync_seek();
                assert!(v.watch.pending_sync_seek.is_none());

                // 7. Arbitrary multi-seek bursts (overlapping targets, boundary straddling,
                // intermediate pre-break targets, repeated targets with 3000.6s drift,
                // and coalesced bursts): every snapshot with seek_seq < final_seq is held,
                // and landing on final_seq immediately arms the break with zero leftovers.
                let s0 = reset_subcase(v, 2696., true, cx);
                let mut seqs = Vec::new();
                for target in [2697.9, 2600., 3000., 2698.6, 2697.] {
                    sock_tx
                        .send(SocketEvent::Command(SyncPlayCommand {
                            group_id: "g1".into(),
                            playlist_item_id: Some("pl-1".into()),
                            command: CommandKind::Seek,
                            position_secs: Some(target),
                            when_utc_ms: None,
                            emitted_at_ms: None,
                        }))
                        .unwrap();
                    v.poll_watch_together_once(w, cx);
                    seqs.push(v.watch.engine.as_ref().unwrap().seek_seq());
                }
                assert!(seqs[0] > s0);
                let final_seq = *seqs.last().unwrap();
                for (&pos, &seq) in [2697.9, 2600., 3000., 2698.6].iter().zip(&seqs[..4]) {
                    tick_snap(v, pos, 5400., true, seq, cx);
                    assert!(!v.watch.screening.is_break_dismissed());
                    assert!(!v.watch.screening.in_break());
                    assert_eq!(v.watch.screening.intermission_mark(), None);
                }
                tick_snap(v, 2697., 5400., false, final_seq, cx);
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));
                v.watch.state.position = 2699.2;
                v.watch.last_seek = None;
                tick_snap(v, 2700.5, 5400., false, final_seq, cx);
                assert!(v.watch.screening.in_break());
                v.watch.finish_break_immediately(cx);

                // PlayAt(3000) -> PlayAt(2699.8) -> PlayAt(2697): intermediate unpaused
                // 2699.8 -> 2700.05 tick (older seek_seq) must NOT prematurely enter break.
                let _ = reset_subcase(v, 2600., false, cx);
                v.apply_sync_directive(
                    SyncDirective::PlayAt {
                        position_secs: 3000.,
                        delay: Duration::ZERO,
                    },
                    w,
                    cx,
                );
                let s1 = v.watch.engine.as_ref().unwrap().seek_seq();
                v.apply_sync_directive(
                    SyncDirective::PlayAt {
                        position_secs: 2699.8,
                        delay: Duration::ZERO,
                    },
                    w,
                    cx,
                );
                let s2 = v.watch.engine.as_ref().unwrap().seek_seq();
                v.apply_sync_directive(
                    SyncDirective::PlayAt {
                        position_secs: 2697.,
                        delay: Duration::ZERO,
                    },
                    w,
                    cx,
                );
                let s3 = v.watch.engine.as_ref().unwrap().seek_seq();
                for (pos, seq) in [(3000., s1), (2699.8, s2), (2700.05, s2)] {
                    tick_snap(v, pos, 5400., false, seq, cx);
                    assert!(!v.watch.screening.is_break_dismissed());
                    assert!(!v.watch.screening.in_break());
                    assert_eq!(v.watch.screening.intermission_mark(), None);
                }
                tick_snap(v, 2697., 5400., false, s3, cx);
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));

                // Coalesced Seek(2700.2) -> Seek(2697) where libmpv skips 2700.2 entirely
                // and publishes only 2697 at final_seq: crossing 2700.5s enters break cleanly.
                let _ = reset_subcase(v, 2696., true, cx);
                for target in [2700.2, 2697.] {
                    v.apply_sync_directive(SyncDirective::Seek(target), w, cx);
                }
                let final_seq = v.watch.engine.as_ref().unwrap().seek_seq();
                tick_snap(v, 2697., 5400., false, final_seq, cx);
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));
                v.watch.state.position = 2699.2;
                v.watch.last_seek = None;
                tick_snap(v, 2700.5, 5400., false, final_seq, cx);
                assert!(v.watch.screening.in_break());
                v.watch.finish_break_immediately(cx);

                // Repeated burst Seek(3000) -> Seek(2600) -> Seek(3000) -> Seek(2697)
                // with 3000.6s forward drift tick on the first 3000: second 3000 still held.
                let _ = reset_subcase(v, 2696., true, cx);
                let mut burst_seqs = Vec::new();
                for target in [3000., 2600., 3000., 2697.] {
                    v.apply_sync_directive(SyncDirective::Seek(target), w, cx);
                    burst_seqs.push(v.watch.engine.as_ref().unwrap().seek_seq());
                }
                let final_seq = burst_seqs[3];
                for (pos, seq) in [
                    (3000., burst_seqs[0]),
                    (3000.6, burst_seqs[0]),
                    (2600., burst_seqs[1]),
                    (3000., burst_seqs[2]),
                ] {
                    tick_snap(v, pos, 5400., false, seq, cx);
                    assert!(!v.watch.screening.is_break_dismissed());
                    assert!(!v.watch.screening.in_break());
                }
                tick_snap(v, 2697., 5400., false, final_seq, cx);
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));

                // 8. Unknown duration on restart at 3000s: PendingDuration resolves from
                // section_start (0s) when duration arrives, flush_pending_sync_seek dispatches
                // the seek (advancing seek_seq), and landing at 0s arms 2700s.
                let s0 = reset_subcase(v, 3000., true, cx);
                v.watch
                    .screening
                    .set_metadata_intermission_for_test(0., None);
                v.watch.state.duration = 0.;
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                            reason: "SetCurrentItem".into(),
                            playing_item_index: Some(0),
                            start_position_secs: 0.,
                            is_playing: false,
                            playlist: vec![PlayQueueItem {
                                item_id: "movie-1".into(),
                                playlist_item_id: "pl-1".into(),
                            }],
                        }),
                    })
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                tick_snap(v, 3000., 5400., true, s0, cx);
                assert!(!v.watch.screening.is_break_dismissed());
                assert_eq!(v.watch.screening.intermission_mark(), None);
                v.flush_pending_sync_seek();
                let s1 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s1 > s0);
                tick_snap(v, 3000., 5400., true, s0, cx);
                assert!(!v.watch.screening.is_break_dismissed());
                tick_snap(v, 0., 5400., true, s1, cx);
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));

                // 9. Restart right before the break mark (2699.6s) while playing: stale
                // pre-seek snapshots crossing 2700.2s at s0 must NOT dismiss or enter break.
                let s0 = reset_subcase(v, 2699.6, false, cx);
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                            reason: "SetCurrentItem".into(),
                            playing_item_index: Some(0),
                            start_position_secs: 0.,
                            is_playing: false,
                            playlist: vec![PlayQueueItem {
                                item_id: "movie-1".into(),
                                playlist_item_id: "pl-1".into(),
                            }],
                        }),
                    })
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                let s1 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s1 > s0);
                assert_eq!(v.watch.screening.intermission_mark(), None);
                for stale_pos in [2699.8, 2700.2] {
                    tick_snap(v, stale_pos, 5400., false, s0, cx);
                    assert!(!v.watch.screening.is_break_dismissed());
                    assert!(!v.watch.screening.in_break());
                }
                tick_snap(v, 0., 5400., true, s1, cx);
                assert_eq!(v.watch.screening.intermission_mark(), Some(2700.));

                // Skip break, then simulate an ordinary same-playlist reconnect: dismissal persists.
                v.watch.dismiss_intermission(cx);
                assert!(v.watch.screening.is_break_dismissed());
                v.watch_together
                    .room
                    .as_mut()
                    .unwrap()
                    .force_reconcile_for_test();
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                            reason: "Rejoin".into(),
                            playing_item_index: Some(0),
                            start_position_secs: 600.,
                            is_playing: false,
                            playlist: vec![PlayQueueItem {
                                item_id: "movie-1".into(),
                                playlist_item_id: "pl-1".into(),
                            }],
                        }),
                    })
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert!(v.watch.screening.is_break_dismissed());
                assert_eq!(v.watch.screening.intermission_mark(), None);

                // Subcase F: [SetCurrentItem(0.), Seek(300.)] while pre_show() is active must
                // preserve the 300s target across restoring the trailer hold so finishing
                // trailers seeks to 300s instead of reporting Ready(0s).
                v.watch.screening.enter_opening_for_test();
                assert!(v.watch.screening.pre_show());
                v.watch.state.position = 0.;
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::PlayQueue(PlayQueueUpdate {
                            reason: "SetCurrentItem".into(),
                            playing_item_index: Some(0),
                            start_position_secs: 0.,
                            is_playing: false,
                            playlist: vec![PlayQueueItem {
                                item_id: "movie-1".into(),
                                playlist_item_id: "pl-1".into(),
                            }],
                        }),
                    })
                    .unwrap();
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Seek,
                        position_secs: Some(300.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                let room = v.watch_together.room.as_mut().unwrap();
                assert_eq!(room.trailer_hold, syncplay::TrailerHold::PlayingTrailers);
                assert_eq!(room.finish_trailers_or_seek(0.), Some(300.));

                v.watch.engine = None;
                v.leave_watch_together_group(cx);
            });
        });
        let _ = worker.join();
    }

    #[gpui::test]
    fn same_poll_multiple_pauses_and_peer_break_keep_final_target_and_ready_payload(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::jellyfin::socket::SocketEvent;
        use crate::jellyfin::syncplay::{CommandKind, GroupUpdate, SyncPlayCommand};
        let (view, vcx) = crate::tests::setup(cx);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = format!("http://{}", listener.local_addr().unwrap());
        let (sent_tx, sent_rx) = std::sync::mpsc::channel::<(String, serde_json::Value)>();
        let worker = std::thread::spawn(move || {
            use std::io::{BufRead, BufReader, Read, Write};
            loop {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let mut first_line = String::new();
                let _ = reader.read_line(&mut first_line);
                let first_line = first_line.trim_end().to_owned();
                let mut content_length = 0usize;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0
                        || line == "\r\n"
                        || line == "\n"
                    {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        content_length = value.trim().parse().unwrap_or(0);
                    }
                }
                let mut body_buf = vec![0u8; content_length];
                if content_length > 0 {
                    let _ = reader.read_exact(&mut body_buf);
                }
                let json: serde_json::Value =
                    serde_json::from_slice(&body_buf).unwrap_or(serde_json::Value::Null);
                let _ = sent_tx.send((first_line.clone(), json));
                let (status, body) = if first_line.contains("AuthenticateByName") {
                    (
                        "200 OK",
                        r#"{"User":{"Id":"u1","Name":"Alex"},"ServerId":"s1","AccessToken":"tok"}"#,
                    )
                } else if first_line.contains("/System/Info") {
                    ("200 OK", r#"{"Id":"s1","ServerName":"Home"}"#)
                } else {
                    ("204 No Content", "")
                };
                let resp = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let mut stream = reader.into_inner();
                let _ = stream.write_all(resp.as_bytes());
                if first_line.contains("/SyncPlay/Leave") {
                    break;
                }
            }
        });
        let server = jellyfin::Server::login(&addr, "Alex", "pw").unwrap();
        let server_id = server.id.clone();
        let (socket, sock_tx) = SyncSocket::test_channel();
        let group = SyncPlayGroup {
            group_id: "g1".into(),
            group_name: "Movie Night".into(),
            state: GroupState::Waiting,
            participants: vec!["Alex".into()],
            last_updated_at: None,
        };
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let mut room = WatchTogether::connect(server, group, socket);
                room.connected = true;
                room.playlist_item_id = "pl-1".into();
                room.playing_item_id = Some("movie-1".into());
                v.watch_together.room = Some(room);
                v.watch.identity = Some((server_id, "movie-1".into()));
                v.watch.engine = Some(crate::player::Player::open(
                    "http://127.0.0.1:1/unused.mp4".into(),
                    String::new(),
                    0.,
                ));
                v.watch.state.duration = 5400.;
                v.watch.state.seekable = true;
                v.watch.state.position = 0.;
                v.watch.state.paused = true;
                v.watch.state.buffering = false;

                // Subcase A: PauseAt(300.) followed by PauseAt(600.) in one poll.
                // Both player seek and room confirmation target must be 600s, not 300s.
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Pause,
                        position_secs: Some(300.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Pause,
                        position_secs: Some(600.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert_eq!(
                    v.watch_together.room.as_ref().unwrap().seek_wait_target(),
                    Some(600.)
                );
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForConfirm { target, .. })
                        if (target - 600.).abs() < 0.01
                ));

                // Land at 600s -> outgoing Ready MUST report 600s (6_000_000_000 ticks).
                v.watch.state.position = 600.;
                v.watch.state.seek_seq = v.watch.engine.as_ref().unwrap().seek_seq();
                v.flush_pending_sync_seek();
                assert_eq!(v.watch.pending_sync_seek, None);
                v.poll_watch_together_once(w, cx);
            });
        });

        // Deterministically wait for the mock server to receive Ready before continuing.
        let mut ready_ticks = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok((req, body)) = sent_rx.recv_timeout(Duration::from_millis(100))
                && req.contains("/SyncPlay/Ready")
            {
                ready_ticks = body["PositionTicks"].as_i64();
                break;
            }
        }
        assert_eq!(
            ready_ticks,
            Some(6_000_000_000_i64),
            "expected Ready at 600s after superseded PauseAt(300) -> PauseAt(600)"
        );

        // Subcase A2: Superseding seeks Seek(600.) -> Seek(0.) while paused snapshot stays
        // at 0s must NOT send premature Ready(0) while seek_seq < s2; Ready(0) must wait
        // until the player confirms seek_seq == s2.
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let s0 = v.watch.engine.as_ref().unwrap().seek_seq();
                v.watch.state.position = 0.;
                v.watch.state.paused = true;
                v.watch.state.buffering = false;
                v.watch.state.seeking = false;
                v.watch.state.seek_seq = s0;
                v.watch.pending_sync_seek = None;
                let room = v.watch_together.room.as_mut().unwrap();
                room.group.state = GroupState::Waiting;
                room.local_buffering = false;
                room.clear_seek_wait_for_test();
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Seek,
                        position_secs: Some(600.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                let s1 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s1 > s0);
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Seek,
                        position_secs: Some(0.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                let s2 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s2 > s1);
                assert!(matches!(
                    v.watch.pending_sync_seek,
                    Some(PendingSyncSeek::WaitingForConfirm { target, seq, .. })
                        if target == 0. && seq == s2
                ));
                // Another poll with stale 0s @ s0 and even 600s @ s1 must keep buffering
                // true and withhold Ready.
                v.poll_watch_together_once(w, cx);
                assert!(v.watch_together.room.as_ref().unwrap().local_buffering);
                assert!(v.watch.pending_sync_seek.is_some());
                v.watch.state.position = 600.;
                v.watch.state.seek_seq = s1;
                v.poll_watch_together_once(w, cx);
                assert!(v.watch_together.room.as_ref().unwrap().local_buffering);
                assert!(v.watch.pending_sync_seek.is_some());
            });
        });
        let no_ready_until = Instant::now() + Duration::from_millis(150);
        while let Some(rem) = no_ready_until.checked_duration_since(Instant::now()) {
            match sent_rx.recv_timeout(rem) {
                Ok((req, _)) => assert!(
                    !req.contains("/SyncPlay/Ready"),
                    "Ready(0) must not fire while superseding seek s2 is still in flight (got {req})"
                ),
                Err(_) => break,
            }
        }
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let s2 = v.watch.engine.as_ref().unwrap().seek_seq();
                v.watch.state.position = 0.;
                v.watch.state.seek_seq = s2;
                v.poll_watch_together_once(w, cx);
                assert!(v.watch.pending_sync_seek.is_none());
            });
        });
        let mut ready_zero = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok((req, body)) = sent_rx.recv_timeout(Duration::from_millis(100))
                && req.contains("/SyncPlay/Ready")
            {
                ready_zero = body["PositionTicks"].as_i64();
                break;
            }
        }
        assert_eq!(
            ready_zero,
            Some(0),
            "expected Ready at 0s once superseding seek s2 confirms"
        );

        // Subcase A3: Automatic playing seeks (PlayAt >0.5s off from paused and DriftSeek
        // during Playing) must NOT report `/SyncPlay/Buffering` or wipe `expected_anchor`
        // while `engine.seek_seq() > state.seek_seq`.
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let s0 = v.watch.engine.as_ref().unwrap().seek_seq();
                v.watch.state.position = 100.;
                v.watch.state.paused = true;
                v.watch.state.buffering = false;
                v.watch.state.seeking = false;
                v.watch.state.seek_seq = s0;
                v.watch.pending_sync_seek = None;
                v.watch.pending_switch_paused = Some(true);
                let room = v.watch_together.room.as_mut().unwrap();
                room.group.state = GroupState::Playing;
                room.local_buffering = false;
                room.clear_seek_wait_for_test();

                // 1) Unpause at 120s while paused at 100s -> PlayAt dispatches seek + resume;
                // next poll while state.paused is still stale true and seek_seq < s1 must NOT
                // flip local_buffering or wipe expected_anchor.
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Unpause,
                        position_secs: Some(120.),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                let s1 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s1 > s0);
                assert_eq!(v.watch.pending_switch_paused, Some(false));
                assert!(
                    v.watch_together
                        .room
                        .as_ref()
                        .unwrap()
                        .has_expected_anchor()
                );
                v.poll_watch_together_once(w, cx);
                assert!(!v.watch_together.room.as_ref().unwrap().local_buffering);
                assert!(
                    v.watch_together
                        .room
                        .as_ref()
                        .unwrap()
                        .has_expected_anchor()
                );

                // 2) DriftSeek during Playing (state.paused = false) -> next poll while
                // seek_seq < s2 must NOT flip local_buffering or wipe expected_anchor.
                v.watch.state.paused = false;
                v.watch.state.position = 120.;
                v.watch.state.seek_seq = s1;
                v.apply_sync_directive(SyncDirective::DriftSeek(125.), w, cx);
                let s2 = v.watch.engine.as_ref().unwrap().seek_seq();
                assert!(s2 > s1);
                v.poll_watch_together_once(w, cx);
                assert!(!v.watch_together.room.as_ref().unwrap().local_buffering);
                assert!(
                    v.watch_together
                        .room
                        .as_ref()
                        .unwrap()
                        .has_expected_anchor()
                );
                // Align seek_seq before Subcase B.
                v.watch.state.seek_seq = s2;
            });
        });
        let no_buf_until = Instant::now() + Duration::from_millis(150);
        while let Some(rem) = no_buf_until.checked_duration_since(Instant::now()) {
            match sent_rx.recv_timeout(rem) {
                Ok((req, _)) => assert!(
                    !req.contains("/SyncPlay/Buffering"),
                    "automatic PlayAt/DriftSeek must not send /SyncPlay/Buffering (got {req})"
                ),
                Err(_) => break,
            }
        }

        // Subcase B: Same-poll peer Ice Cream Break [PauseAt(at + 1.0), EnterIntermission(at)]
        // while local playback is >0.5s away must NOT orphan seek_wait or local_buffering.
        vcx.update(|w, app| {
            view.update(app, |v, cx| {
                let at = 2700.;
                v.watch
                    .screening
                    .set_metadata_intermission_for_test(5400., Some(at));
                v.watch.state.position = at - 2.0;
                v.watch.state.paused = false;
                v.watch.state.buffering = false;
                v.watch.pending_sync_seek = None;
                let room = v.watch_together.room.as_mut().unwrap();
                room.group.state = GroupState::Playing;
                room.local_buffering = false;
                // Clear SeekWait::Group from Subcase A via StateUpdate(Paused) alongside peer pause.
                sock_tx
                    .send(SocketEvent::Command(SyncPlayCommand {
                        group_id: "g1".into(),
                        playlist_item_id: Some("pl-1".into()),
                        command: CommandKind::Pause,
                        position_secs: Some(at + 1.0),
                        when_utc_ms: None,
                        emitted_at_ms: None,
                    }))
                    .unwrap();
                sock_tx
                    .send(SocketEvent::GroupUpdate {
                        group_id: Some("g1".into()),
                        update: GroupUpdate::StateUpdate {
                            state: GroupState::Paused,
                            reason: "Pause".into(),
                        },
                    })
                    .unwrap();
                v.poll_watch_together_once(w, cx);
                assert!(v.watch.screening.in_break());
                let room = v.watch_together.room.as_ref().unwrap();
                assert!(!room.has_pending_seek_wait());
                assert!(!room.local_buffering);

                v.watch.engine = None;
                v.leave_watch_together_group(cx);
            });
        });
        worker.join().unwrap();
    }
}

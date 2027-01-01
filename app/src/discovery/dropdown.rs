//! Filter dialog for Discovery and Library, plus a compact anchored popover for
//! filmography credits on Details.
use super::*;
use genre::Choice;
use gpui::{
    Bounds, HoverListenerMode, KeyDownEvent, Pixels, Role, ScrollHandle, anchored, canvas,
    deferred, size,
};
use hik_gpui::foundation::{
    focus::FocusTrap,
    overlay::{Layer, OverlayKind, Panel},
    positioning::Anchor,
};
use std::{cell::Cell, rc::Rc};

pub(super) struct FilterMenu {
    pub(super) trigger: FocusHandle,
    panel: FocusHandle,
    anchor: Rc<Cell<Bounds<Pixels>>>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    scroll: ScrollHandle,
    open: Cell<bool>,
    leave: Cell<u64>,
    // Centered modal state for Discovery and Library.
    layer: std::rc::Weak<()>,
    modal_page: Option<PageId>,
    committed: bool,
    pub(super) mode_control: Entity<HikSegmentedControl>,
    pub(super) media_control: Entity<HikSegmentedControl>,
    pub(super) close_focus: FocusHandle,
    pub(super) genre_focus: [FocusHandle; 24],
    pub(super) network_focus: [FocusHandle; 6],
    pub(super) reset_focus: FocusHandle,
    pub(super) cancel_focus: FocusHandle,
    pub(super) spin_focus: FocusHandle,
    pub(super) apply_focus: FocusHandle,
}

impl FilterMenu {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Session>) -> Self {
        let mode_control = cx.new(|cx| {
            HikSegmentedControl::new(
                "genre-mode",
                "Add genres as",
                [
                    ("any", "✓ Any of"),
                    ("must", "★ Must have"),
                    ("exclude", "× Exclude"),
                ]
                .into_iter()
                .map(|(id, label)| SegmentedItem {
                    id: id.into(),
                    label: label.into(),
                    elem_id: format!("genre-mode-{id}").into(),
                    width: None,
                })
                .collect(),
                "any",
                cx,
            )
            .role(SegmentedRole::ValueSelection)
        });
        cx.subscribe_in(
            &mode_control,
            window,
            |_, _, _: &SegmentedChanged, _, cx| {
                cx.notify();
            },
        )
        .detach();

        let media_control = cx.new(|cx| {
            HikSegmentedControl::new(
                "filter-media-scope",
                "Media scope",
                [
                    ("any", "Movies & TV"),
                    ("movie", "Movies"),
                    ("tv", "TV shows"),
                    ("person", "Actors"),
                ]
                .into_iter()
                .map(|(id, label)| SegmentedItem {
                    id: id.into(),
                    label: label.into(),
                    elem_id: format!("filter-media-{id}").into(),
                    width: None,
                })
                .collect(),
                "any",
                cx,
            )
            .role(SegmentedRole::ValueSelection)
        });
        cx.subscribe_in(
            &media_control,
            window,
            |v, _, event: &SegmentedChanged, _, cx| {
                let value = event.id.as_ref();
                if value != "tv" {
                    v.discovery.controls.network = None;
                }
                v.discovery.controls.selectors[0]
                    .1
                    .update(cx, |s, cx| s.set_by_value(value, cx));
                v.error = None;
                cx.notify();
            },
        )
        .detach();

        let genre_focus = std::array::from_fn(|_| cx.focus_handle().tab_stop(true));
        let network_focus = std::array::from_fn(|_| cx.focus_handle().tab_stop(true));
        Self {
            trigger: cx.focus_handle().tab_stop(true),
            panel: cx.focus_handle(),
            anchor: Rc::default(),
            bounds: Rc::default(),
            scroll: ScrollHandle::new(),
            open: Cell::default(),
            leave: Cell::default(),
            layer: std::rc::Weak::new(),
            modal_page: None,
            committed: false,
            mode_control,
            media_control,
            close_focus: cx.focus_handle().tab_stop(true),
            genre_focus,
            network_focus,
            reset_focus: cx.focus_handle().tab_stop(true),
            cancel_focus: cx.focus_handle().tab_stop(true),
            spin_focus: cx.focus_handle().tab_stop(true),
            apply_focus: cx.focus_handle().tab_stop(true),
        }
    }

    pub(super) fn active_genre_mode(&self, cx: &App) -> Choice {
        match self.mode_control.read(cx).selected() {
            "must" => Choice::Must,
            "exclude" => Choice::Exclude,
            _ => Choice::Can,
        }
    }

    pub(super) fn sync_media_control(&self, value: &str, cx: &mut Context<Session>) {
        let id = match value {
            "movie" | "tv" | "person" => value,
            _ => "any",
        };
        self.media_control.update(cx, |seg, cx| {
            if seg.selected() != id {
                seg.set_selected(id, cx);
            }
        });
    }

    pub(super) fn modal_alive(&self) -> bool {
        self.layer.strong_count() > 0
    }

    fn cancel_leave(&self) -> u64 {
        let id = self.leave.get().wrapping_add(1);
        self.leave.set(id);
        id
    }

    fn contains_pointer(&self, w: &Window) -> bool {
        let p = w.mouse_position();
        self.bounds.get().contains(&p) || self.anchor.get().contains(&p)
    }
}

impl Session {
    pub(super) fn filters_open(&self) -> bool {
        match self.page {
            PageId::Details => self.discovery.local_editing,
            PageId::Library => self.discovery.local_editing || self.discovery.menu.modal_alive(),
            PageId::Discovery => self.discovery.editing || self.discovery.menu.modal_alive(),
            _ => false,
        }
    }

    pub(crate) fn sync_filter_modal_dismissal(&mut self, cx: &mut Context<Self>) {
        if self.discovery.menu.modal_page.is_some() && !self.discovery.menu.modal_alive() {
            let page = self.discovery.menu.modal_page.take();
            let committed = std::mem::take(&mut self.discovery.menu.committed);
            if !committed {
                match page {
                    Some(PageId::Library) => {
                        let applied = self.discovery.local_filters.clone();
                        self.discovery.local_controls.sync_from(&applied, cx);
                    }
                    Some(PageId::Discovery) => {
                        let applied = self.discovery.applied.clone();
                        self.discovery.controls.sync_from(&applied, cx);
                        self.discovery.menu.sync_media_control(
                            if applied.kind.is_empty() {
                                "any"
                            } else {
                                &applied.kind
                            },
                            cx,
                        );
                    }
                    _ => {}
                }
            }
            self.discovery.local_editing = false;
            self.discovery.editing = false;
            self.error = None;
            cx.notify();
        }
    }

    pub(crate) fn open_filter_modal(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        self.sync_filter_modal_dismissal(cx);
        if self.discovery.menu.modal_alive() {
            self.dismiss_filter_modal(false, w, cx);
            return;
        }
        let local = self.page == PageId::Library;
        if !local && self.page != PageId::Discovery {
            return;
        }
        if local {
            let applied = self.discovery.local_filters.clone();
            self.discovery.local_controls.sync_from(&applied, cx);
            self.discovery.local_editing = true;
        } else {
            let applied = self.discovery.applied.clone();
            self.discovery.controls.sync_from(&applied, cx);
            self.discovery.menu.sync_media_control(
                if applied.kind.is_empty() {
                    "any"
                } else {
                    &applied.kind
                },
                cx,
            );
            self.discovery.editing = true;
            self.discovery_art(cx);
        }
        self.discovery
            .menu
            .mode_control
            .update(cx, |seg, cx| seg.set_selected("any", cx));
        self.discovery.menu.scroll.set_offset(Default::default());
        self.discovery.menu.committed = false;
        self.discovery.menu.modal_page = Some(self.page);
        self.error = None;

        let initial_focus = self
            .discovery
            .menu
            .mode_control
            .read(cx)
            .selected_focus()
            .unwrap_or_else(|| self.discovery.menu.apply_focus.clone());
        let restore = Some(self.discovery.menu.trigger.clone());
        let token = Rc::new(());
        self.discovery.menu.layer = Rc::downgrade(&token);
        self.shell.overlays().clone().present(
            Layer::new(OverlayKind::Dialog, initial_focus, restore),
            w,
            cx,
            move |v, _, w, cx| {
                let _keep_alive = &token;
                v.filter_modal_panel(local, w, cx)
            },
        );
        cx.notify();
    }

    pub(super) fn dismiss_filter_modal(
        &mut self,
        committed: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.discovery.menu.committed = committed;
        if self.discovery.menu.modal_alive() && self.shell.overlays().is_open(cx.entity_id(), cx) {
            self.shell.overlays().dismiss(w, cx);
        }
        self.discovery.menu.layer = std::rc::Weak::new();
        self.sync_filter_modal_dismissal(cx);
    }

    pub(crate) fn close_filter_menu(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if self.discovery.menu.modal_alive() {
            self.dismiss_filter_modal(false, w, cx);
            return;
        }
        if !self.filters_open() || self.shell.overlays().top(cx).is_some() {
            return;
        }
        let menu = &self.discovery.menu;
        menu.cancel_leave();
        if menu.panel.contains_focused(w, cx) {
            w.focus(&menu.trigger, cx);
        }
        self.discovery.local_editing = false;
        self.discovery.editing = false;
        cx.notify();
    }

    fn filter_modal_panel(&self, local: bool, w: &Window, cx: &Context<Self>) -> Panel {
        let ui = HikUiState::window_snapshot(w, cx);
        let t = &ui.theme;
        let menu = &self.discovery.menu;
        let time = !local && self.discovery.machine.active();
        let vp = w.viewport_size();
        let card_w = (f32::from(vp.width) - 36.).clamp(320., 700.);
        let body_max_h = (f32::from(vp.height) - 172.).clamp(160., 600.);
        let bg = crate::appearance::panel_background(t);

        let (body, footer, mut stops) = self.filters_modal_sections(local, time, t, cx);
        stops.push(menu.close_focus.clone());

        let header = div()
            .w_full()
            .flex()
            .items_start()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16.))
                            .text_color(t.text_primary)
                            .child("Genres and filters"),
                    )
                    .child(
                        div()
                            .text_size(px(12.))
                            .text_color(t.text_secondary)
                            .child(if local {
                                "Filter your connected Jellyfin libraries. Apply or press Enter; Escape discards changes."
                            } else {
                                "Edit freely, then Apply — Escape discards changes. Right-click any chip to exclude."
                            }),
                    ),
            )
            .child(
                HikButton::new("filters-close", "Close")
                    .icon(include_bytes!("../../../artwork/phosphor/x.svg"))
                    .tooltip(HikTooltip::new("Cancel (Esc)"))
                    .track_focus(&menu.close_focus)
                    .on_click(cx.listener(|v, _, w, cx| v.dismiss_filter_modal(false, w, cx))),
            );

        let card = div()
            .id("filter-modal")
            .debug_selector(|| "filter-modal".into())
            .role(Role::Dialog)
            .aria_label("Genres and filters")
            .w(px(card_w))
            .max_w(px(card_w))
            .occlude()
            .overflow_hidden()
            .rounded(px(16.))
            .shadow(t.float_shadows())
            .bg(bg)
            .border_1()
            .border_color(t.border_strong)
            .text_color(t.text_primary)
            .flex()
            .flex_col()
            .on_key_down(cx.listener(|v, event: &KeyDownEvent, w, cx| {
                if event.keystroke.key == "enter"
                    && !event.keystroke.modifiers.modified()
                    && v.shell
                        .overlays()
                        .top(cx)
                        .is_none_or(|top| top == OverlayKind::Dialog)
                    && matches!(v.page, PageId::Library | PageId::Discovery)
                {
                    v.apply_from_menu(false, w, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .px(px(18.))
                    .py(px(14.))
                    .border_b_1()
                    .border_color(t.border_subtle)
                    .child(header),
            )
            .child(
                HikScrollArea::new("filters-scroll", &menu.scroll)
                    .max_height(px(body_max_h))
                    .consume_boundary_scroll(true)
                    .content(body),
            )
            .child(
                div()
                    .px(px(18.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(t.border_subtle)
                    .bg(t.bg_well)
                    .child(footer),
            );

        Panel::new(card, FocusTrap::new(stops))
    }

    // Moving between the button and its menu crosses a small anchor gap.
    // Used only by the compact Details filmography filter popover.
    fn filter_hover(&mut self, inside: &bool, w: &mut Window, cx: &mut Context<Self>) {
        if self.page != PageId::Details {
            return;
        }
        let id = self.discovery.menu.cancel_leave();
        if *inside || !self.filters_open() || self.shell.overlays().top(cx).is_some() {
            return;
        }
        let delay = cx.background_executor().timer(Duration::from_millis(210));
        cx.spawn_in(w, async move |this, cx| {
            delay.await;
            let _ = cx.update(|w, cx| {
                this.update(cx, |v, cx| {
                    let menu = &v.discovery.menu;
                    if v.page == PageId::Details
                        && menu.leave.get() == id
                        && !menu.contains_pointer(w)
                    {
                        v.close_filter_menu(w, cx);
                    }
                })
            });
        })
        .detach();
    }

    fn filter_key(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if self.page != PageId::Details
            || !self.filters_open()
            || self.shell.overlays().top(cx).is_some()
        {
            return;
        }
        let key = &event.keystroke;
        let menu = &self.discovery.menu;
        match key.key.as_str() {
            "escape" => self.close_filter_menu(w, cx),
            "down" | "tab"
                if !key.modifiers.modified()
                    && menu.trigger.is_focused(w)
                    && menu.panel.is_rendered(w) =>
            {
                w.focus(&menu.panel, cx);
                w.focus_next(cx);
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    pub(crate) fn filter_trigger(
        &self,
        button: HikButton,
        t: &HikTheme,
        w: &Window,
        cx: &Context<Self>,
    ) -> impl IntoElement + use<> {
        let menu = &self.discovery.menu;
        let profile = self.page == PageId::Details;
        let open = self.filters_open();
        let changed = menu.open.replace(open) != open;
        if changed {
            menu.cancel_leave();
            if profile {
                menu.scroll.set_offset(Default::default());
            }
        }
        let trigger = button
            .track_focus(&menu.trigger)
            .track_bounds(menu.anchor.clone())
            .aria_expanded(open);
        let root = div()
            .id("filter-anchor")
            .flex_none()
            .relative()
            .when(profile, |el| {
                el.hover_listener_mode(HoverListenerMode::InputModalityIndependent)
                    .on_hover(cx.listener(Self::filter_hover))
                    .on_key_down(cx.listener(Self::filter_key))
            })
            .child(trigger);
        if !profile || !open || self.shell.overlays().has_modal(cx) {
            return root;
        }
        let anchor = Anchor::Trigger(menu.anchor.clone());
        let desired = size(px(296.), px(376.));
        let Some(place) = anchor.place(w.viewport_size(), desired) else {
            if changed {
                w.request_animation_frame();
            }
            return root;
        };
        let bounds = menu.bounds.clone();
        let card = div()
            .id("filter-popover")
            .debug_selector(|| "filter-popover".into())
            .role(Role::Group)
            .aria_label("Filter and sort filmography")
            .tab_group()
            .tab_index(0)
            .tab_stop(false)
            .track_focus(&menu.panel)
            .relative()
            .w(place.size.width)
            .max_h(place.size.height)
            .occlude()
            .overflow_hidden()
            .rounded(px(12.))
            .shadow(t.float_shadows())
            .bg(t.bg_card)
            .border_1()
            .border_color(t.border_strong)
            .text_color(t.text_primary)
            .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
            .on_hover(cx.listener(Self::filter_hover))
            .on_mouse_down_out(cx.listener(|v, _, w, cx| {
                if !v.discovery.menu.anchor.get().contains(&w.mouse_position()) {
                    v.close_filter_menu(w, cx);
                }
            }))
            .child(
                HikScrollArea::new("filters-scroll", &menu.scroll)
                    .max_height((place.size.height - px(2.)).max(px(1.)))
                    .corner_radius(px(12.))
                    .consume_boundary_scroll(true)
                    .content(self.credit_filters_panel(t, cx)),
            )
            .child(
                canvas(
                    move |b, w, _| {
                        bounds.set(b);
                        if anchor.place(w.viewport_size(), desired) != Some(place) {
                            w.request_animation_frame();
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .inset_0(),
            );
        let popup = if place.above {
            anchored()
                .anchor(gpui::Anchor::BottomLeft)
                .position(gpui::point(
                    place.origin.x,
                    place.origin.y + place.size.height,
                ))
        } else {
            anchored().position(place.origin)
        };
        root.child(deferred(popup.snap_to_window().child(card)).with_priority(4))
    }

    pub(super) fn apply_from_menu(&mut self, spin: bool, w: &mut Window, cx: &mut Context<Self>) {
        let page = self.page;
        self.apply_filters(spin, w, cx);
        if self.page == page && !self.filters_open() {
            w.focus(&self.discovery.menu.trigger, cx);
        }
    }
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use super::*;
    use gpui::{MouseButton, TestAppContext, VisualTestContext};

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|w, app| w.draw(app).clear(app));
    }
    fn click(cx: &mut VisualTestContext, id: &'static str) {
        let p = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("Missing {id}"))
            .center();
        cx.simulate_click(p, Default::default());
        draw(cx);
    }
    fn setup(cx: &mut TestAppContext) -> (Entity<Session>, &mut VisualTestContext) {
        let (view, cx) = crate::tests::setup(cx);
        cx.simulate_resize(WindowSpec::DESKTOP_SIZE);
        cx.update(|_, app| view.update(app, |v, cx| v.go(PageId::Library, cx)));
        draw(cx);
        click(cx, "library-filters");
        (view, cx)
    }

    #[gpui::test]
    fn network_buttons_choose_tv_swap_and_clear(cx: &mut TestAppContext) {
        let (view, cx) = super::super::tests::populated(cx);
        draw(cx);
        click(cx, "discovery-filters");
        draw(cx);
        assert!(cx.debug_bounds("filter-modal").is_some());
        click(cx, "network-2739");
        let filters = view.read_with(cx, |v, app| v.discovery.controls.read(app).unwrap());
        assert_eq!(filters.kind, "tv");
        assert!(filters.query(false, 1).is_none());
        assert_eq!(filters.query(true, 2).unwrap().network, Some(2739));
        assert!(filters.summary().contains("Disney+"));
        click(cx, "network-2552");
        assert_eq!(
            view.read_with(cx, |v, _| v.discovery.controls.network),
            Some(2552)
        );
        click(cx, "network-2552");
        assert_eq!(
            view.read_with(cx, |v, _| v.discovery.controls.network),
            None
        );
    }

    #[gpui::test]
    fn modal_edits_stay_draft_until_apply_and_escape_discards(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        assert!(cx.debug_bounds("filter-modal").is_some());
        let p = cx.debug_bounds("genre-10").unwrap().center();
        cx.simulate_mouse_down(p, MouseButton::Right, Default::default());
        cx.simulate_mouse_up(p, MouseButton::Right, Default::default());
        draw(cx);
        assert_eq!(
            view.read_with(cx, |v, _| v.discovery.local_controls.genres[10]),
            genre::Choice::Exclude
        );
        // Draft has NOT applied yet.
        assert_eq!(
            view.read_with(cx, |v, _| v.discovery.local_filters.genres[10]),
            genre::Choice::Off
        );
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.discovery.local_controls.rating.set("6.25", cx)
            })
        });
        click(cx, "discover-rating-plus");
        assert!(view.read_with(cx, |v, app| v.filters_open()
            && v.discovery.local_controls.read(app).unwrap().rating == Some(725)));
        click(cx, "discover-rating-minus");
        assert_eq!(
            view.read_with(cx, |v, app| v
                .discovery
                .local_controls
                .read(app)
                .unwrap()
                .rating),
            Some(625)
        );
        // Escape discards draft and restores focus to the trigger.
        cx.simulate_keystrokes("escape");
        draw(cx);
        draw(cx);
        cx.update(|w, app| {
            let v = view.read(app);
            assert!(!v.filters_open());
            assert_eq!(v.discovery.local_filters.genres[10], genre::Choice::Off);
            assert_eq!(v.discovery.local_controls.genres[10], genre::Choice::Off);
            assert!(v.discovery.menu.trigger.is_focused(w));
        });
    }

    #[gpui::test]
    fn applied_filter_buttons_expose_overflow_and_clear_on_narrow_screens(cx: &mut TestAppContext) {
        use hik_gpui::testing::{
            NamedBounds, assert_children_fit_parent, assert_no_sibling_overlaps,
        };
        let (view, cx) = crate::tests::setup(cx);
        cx.simulate_resize(gpui::size(px(760.), px(680.)));
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.go(PageId::Library, cx);
                v.discovery.local_filters.genres[..4].fill(genre::Choice::Must);
                cx.notify();
            });
        });
        draw(cx);
        let mut bounds = |id| NamedBounds::new(id, cx.debug_bounds(id).unwrap());
        let container = bounds("browse-search-container");
        let buttons = [
            "applied-chip-0",
            "applied-filters-more",
            "applied-filters-clear",
        ]
        .map(bounds);
        assert_children_fit_parent(&container, &buttons);
        assert_no_sibling_overlaps(&buttons);
        cx.update(|w, _| {
            let tree = w.debug_a11y_tree_json().unwrap();
            for label in ["Remove Action", "more active filters", "Clear all filters"] {
                assert!(tree.contains(label), "{label}");
            }
        });
        click(cx, "applied-filters-more");
        assert!(view.read_with(cx, |v, _| v.filters_open()));
        cx.simulate_keystrokes("escape");
        draw(cx);
        click(cx, "applied-filters-clear");
        assert!(view.read_with(cx, |v, _| v.discovery.local_filters.chips().is_empty()));
        assert!(cx.debug_bounds("applied-filter-strip").is_none());
    }

    #[gpui::test]
    fn modal_apply_shows_removable_chips_inside_search_area(cx: &mut TestAppContext) {
        let (view, cx) = super::super::tests::populated(cx);
        draw(cx);
        click(cx, "discovery-filters");
        draw(cx);
        assert!(cx.debug_bounds("filter-modal").is_some());

        // Assign Must have -> Action, then Any of -> Drama.
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.discovery
                    .menu
                    .mode_control
                    .update(cx, |seg, cx| seg.set_selected("must", cx));
            });
        });
        draw(cx);
        click(cx, "genre-0");
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.discovery
                    .menu
                    .mode_control
                    .update(cx, |seg, cx| seg.set_selected("any", cx));
            });
        });
        draw(cx);
        click(cx, "genre-6");

        // Nothing applied until clicking Apply filters.
        assert_eq!(
            view.read_with(cx, |v, _| v.discovery.applied.genres[0]),
            genre::Choice::Off
        );

        click(cx, "apply-filters");
        draw(cx);
        assert!(!view.read_with(cx, |v, _| v.filters_open()));
        assert_eq!(
            view.read_with(cx, |v, _| v.discovery.applied.genres[0]),
            genre::Choice::Must
        );
        assert_eq!(
            view.read_with(cx, |v, _| v.discovery.applied.genres[6]),
            genre::Choice::Can
        );

        // Applied chips live inside browse-search-container and remove individually.
        let container = cx.debug_bounds("browse-search-container").unwrap();
        let chip0 = cx.debug_bounds("applied-chip-0").unwrap();
        assert!(chip0.left() >= container.left() && chip0.right() <= container.right());
        click(cx, "applied-chip-0");
        draw(cx);
        assert_eq!(
            view.read_with(cx, |v, _| v.discovery.applied.genres[0]),
            genre::Choice::Off
        );
        assert_eq!(
            view.read_with(cx, |v, _| v.discovery.applied.genres[6]),
            genre::Choice::Can
        );
    }
}

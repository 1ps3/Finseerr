//! A pinned toolbar's non-modal filter panel. The shell's transient slot
//! stays available for the selectors inside the panel.
use super::*;
use gpui::{
    Bounds, HoverListenerMode, KeyDownEvent, Pixels, Role, ScrollHandle, Toggled, anchored, canvas,
    deferred, size,
};
use hik_gpui::foundation::positioning::Anchor;
use std::{cell::Cell, rc::Rc};

pub(super) struct FilterMenu {
    trigger: FocusHandle,
    panel: FocusHandle,
    anchor: Rc<Cell<Bounds<Pixels>>>,
    bounds: Rc<Cell<Bounds<Pixels>>>,
    scroll: ScrollHandle,
    open: Cell<bool>,
    leave: Cell<u64>,
    auto_apply: Cell<u64>,
    auto_apply_pending: Cell<bool>,
}

impl FilterMenu {
    pub(super) fn new(cx: &mut Context<Session>) -> Self {
        Self {
            trigger: cx.focus_handle().tab_stop(true),
            panel: cx.focus_handle(),
            anchor: Rc::default(),
            bounds: Rc::default(),
            scroll: ScrollHandle::new(),
            open: Cell::default(),
            leave: Cell::default(),
            auto_apply: Cell::default(),
            auto_apply_pending: Cell::default(),
        }
    }

    pub(super) fn bump_auto_apply(&self) -> u64 {
        let id = self.auto_apply.get().wrapping_add(1);
        self.auto_apply.set(id);
        self.auto_apply_pending.set(true);
        id
    }

    pub(super) fn cancel_auto_apply(&self) {
        self.auto_apply.set(self.auto_apply.get().wrapping_add(1));
        self.auto_apply_pending.set(false);
    }

    pub(super) fn has_pending_auto_apply(&self) -> bool {
        self.auto_apply_pending.get()
    }

    pub(super) fn auto_apply_seq(&self) -> u64 {
        self.auto_apply.get()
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
            PageId::Library | PageId::Details => self.discovery.local_editing,
            PageId::Discovery => self.discovery.editing,
            _ => false,
        }
    }

    pub(crate) fn close_filter_menu(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if !self.filters_open() || self.shell.overlays().top(cx).is_some() {
            return;
        }
        if matches!(self.page, PageId::Library | PageId::Discovery) {
            self.apply_filters_in_place(false, w, cx);
        }
        let menu = &self.discovery.menu;
        menu.cancel_leave();
        menu.cancel_auto_apply();
        if menu.panel.contains_focused(w, cx) {
            w.focus(&menu.trigger, cx);
        }
        self.discovery.local_editing = false;
        self.discovery.editing = false;
        cx.notify();
    }

    // Moving between the button and its menu crosses a small anchor gap.
    // Never arm a timer while a nested HIK selector owns the pointer.
    fn filter_hover(&mut self, inside: &bool, w: &mut Window, cx: &mut Context<Self>) {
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
                    if menu.leave.get() == id && !menu.contains_pointer(w) {
                        v.close_filter_menu(w, cx);
                    }
                })
            });
        })
        .detach();
    }

    fn filter_key(&mut self, event: &KeyDownEvent, w: &mut Window, cx: &mut Context<Self>) {
        if !self.filters_open() || self.shell.overlays().top(cx).is_some() {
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
        let open = self.filters_open();
        let changed = menu.open.replace(open) != open;
        if changed {
            menu.cancel_leave();
            menu.scroll.set_offset(Default::default());
        }
        let trigger = button
            .track_focus(&menu.trigger)
            .track_bounds(menu.anchor.clone())
            .aria_toggled(if open { Toggled::True } else { Toggled::False });
        let root = div()
            .id("filter-anchor")
            .flex_none()
            .relative()
            .hover_listener_mode(HoverListenerMode::InputModalityIndependent)
            .on_hover(cx.listener(Self::filter_hover))
            .on_key_down(cx.listener(Self::filter_key))
            .child(trigger);
        if !open || self.shell.overlays().has_modal(cx) {
            return root;
        }
        let anchor = Anchor::Trigger(menu.anchor.clone());
        let profile = self.page == PageId::Details;
        let desired = if profile {
            size(px(296.), px(376.))
        } else {
            size(px(594.), px(650.))
        };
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
            .aria_label(if profile {
                "Filter and sort filmography"
            } else {
                "Genres and filters"
            })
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
            .on_mouse_down(
                gpui::MouseButton::Left,
                cx.listener(|v, _, w, cx| {
                    if v.discovery.menu.has_pending_auto_apply() {
                        v.schedule_filter_auto_apply(w, cx);
                    }
                }),
            )
            .on_mouse_down(
                gpui::MouseButton::Right,
                cx.listener(|v, _, w, cx| {
                    if v.discovery.menu.has_pending_auto_apply() {
                        v.schedule_filter_auto_apply(w, cx);
                    }
                }),
            )
            .on_key_down(cx.listener(|v, event: &KeyDownEvent, w, cx| {
                if event.keystroke.key == "enter"
                    && !event.keystroke.modifiers.modified()
                    && v.shell.overlays().top(cx).is_none()
                    && matches!(v.page, PageId::Library | PageId::Discovery)
                {
                    v.apply_filters_in_place(true, w, cx);
                    cx.stop_propagation();
                }
            }))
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
                    .content(if profile {
                        self.credit_filters_panel(t, cx)
                    } else {
                        self.filters_panel(t, cx)
                    }),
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
    use gpui::{MouseButton, TestAppContext, VisualTestContext, point};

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
    fn wait(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.background_executor
            .advance_clock(Duration::from_millis(260));
        cx.run_until_parked();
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
    fn genre_and_decimal_stepper_actions_keep_the_panel_open(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let p = cx.debug_bounds("genre-10").unwrap().center();
        cx.simulate_mouse_down(p, MouseButton::Right, Default::default());
        cx.simulate_mouse_up(p, MouseButton::Right, Default::default());
        draw(cx);
        assert_eq!(
            view.read_with(cx, |v, _| v.discovery.local_controls.genres[10]),
            genre::Choice::Exclude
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
        cx.simulate_keystrokes("escape");
        draw(cx);
        cx.update(|w, app| {
            assert!(!view.read(app).filters_open());
            assert!(view.read(app).discovery.menu.trigger.is_focused(w));
        });
    }

    #[gpui::test]
    fn panel_tracks_trigger_and_dismisses_only_after_leaving(cx: &mut TestAppContext) {
        let (view, cx) = setup(cx);
        let panel = cx.debug_bounds("filter-popover").unwrap();
        let trigger = cx.debug_bounds("library-filters").unwrap();
        assert!(panel.top() >= trigger.bottom());
        assert!(panel.right() <= WindowSpec::DESKTOP_SIZE.width);
        assert!(panel.bottom() <= WindowSpec::DESKTOP_SIZE.height);
        let outside = point(px(12.), trigger.center().y);
        cx.simulate_mouse_move(panel.center(), None, Default::default());
        cx.simulate_mouse_move(outside, None, Default::default());
        cx.simulate_mouse_move(panel.center(), None, Default::default());
        wait(cx);
        assert!(view.read_with(cx, |v, _| v.filters_open()));
        cx.simulate_mouse_move(outside, None, Default::default());
        wait(cx);
        assert!(!view.read_with(cx, |v, _| v.filters_open()));
        click(cx, "library-filters");
        cx.simulate_click(outside, Default::default());
        draw(cx);
        assert!(!view.read_with(cx, |v, _| v.filters_open()));
    }

    #[gpui::test]
    fn filter_clicks_debounce_for_two_seconds_and_keep_dropdown_open(cx: &mut TestAppContext) {
        let (view, cx) = super::super::tests::populated(cx);
        draw(cx);
        click(cx, "discovery-filters");
        draw(cx);
        let panel = cx.debug_bounds("filter-popover").unwrap();
        cx.simulate_mouse_move(panel.center(), None, Default::default());
        draw(cx);

        // Click Action; after 1.2s nothing has applied yet.
        click(cx, "genre-0");
        cx.run_until_parked();
        cx.background_executor
            .advance_clock(Duration::from_millis(1200));
        cx.run_until_parked();
        draw(cx);
        assert_eq!(
            view.read_with(cx, |v, _| v.discovery.applied.genres[0]),
            genre::Choice::Off
        );
        assert!(view.read_with(cx, |v, _| v.filters_open()));

        // Click Horror; resets the 2s grace period so after 1.5s still not applied.
        click(cx, "genre-10");
        cx.run_until_parked();
        cx.background_executor
            .advance_clock(Duration::from_millis(1500));
        cx.run_until_parked();
        draw(cx);
        assert_eq!(
            view.read_with(cx, |v, _| v.discovery.applied.genres[0]),
            genre::Choice::Off
        );
        assert_eq!(
            view.read_with(cx, |v, _| v.discovery.applied.genres[10]),
            genre::Choice::Off
        );

        // After the remaining 0.6s (2.1s since last click), both filters apply
        // and the dropdown stays open because the mouse is still on it.
        cx.background_executor
            .advance_clock(Duration::from_millis(600));
        cx.run_until_parked();
        draw(cx);
        assert_eq!(
            view.read_with(cx, |v, _| v.discovery.applied.genres[0]),
            genre::Choice::Can
        );
        assert_eq!(
            view.read_with(cx, |v, _| v.discovery.applied.genres[10]),
            genre::Choice::Can
        );
        assert!(view.read_with(cx, |v, _| v.filters_open()));

        // Moving the mouse off the popover dismisses it.
        let trigger = cx.debug_bounds("discovery-filters").unwrap();
        let outside = point(px(12.), trigger.center().y);
        cx.simulate_mouse_move(outside, None, Default::default());
        wait(cx);
        assert!(!view.read_with(cx, |v, _| v.filters_open()));
    }
}

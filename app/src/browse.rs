//! Keep the browsing controls in the HIK canvas, outside the scrolling grid.
//! The shell still owns the title bar, navigation, sidebar and overlay host.
use super::*;
use gpui::{Div, ScrollHandle, SharedString};
use hik_gpui::layout::ShellLayout;

pub(crate) fn dynamic_grid(
    width: f32,
    target_width: f32,
    min_width: f32,
    max_width: f32,
    gap: f32,
) -> (usize, f32) {
    if !width.is_finite() || width <= 0.0 {
        return (1, target_width);
    }
    let cols = if width <= target_width {
        1
    } else {
        (((width + gap) / (target_width + gap)).floor() as usize).max(1)
    };
    let total_gaps = cols.saturating_sub(1) as f32 * gap;
    let raw = (width - total_gaps) / cols as f32;
    let card_width = if raw.is_finite() {
        raw.floor().clamp(min_width, max_width)
    } else {
        target_width
    };
    (cols, card_width)
}

pub(crate) fn loading_bar(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    t: &HikTheme,
) -> Div {
    loading_bar_sized(id, label, t, 160., 32.)
}

pub(crate) fn loading_bar_compact(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    t: &HikTheme,
) -> Div {
    loading_bar_sized(id, label, t, 64., 14.)
}

fn loading_bar_sized(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    t: &HikTheme,
    min_h: f32,
    pad_y: f32,
) -> Div {
    let label = label.into();
    div()
        .w_full()
        .min_h(px(min_h))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(10.))
        .py(px(pad_y))
        .child(
            div()
                .w(px(240.))
                .max_w_full()
                .child(HikProgressBar::new(id, label.clone()).indeterminate(true)),
        )
        .child(
            div()
                .text_size(px(12.5))
                .text_color(t.text_secondary)
                .child(label),
        )
}

pub(crate) fn canvas_inset(compact: bool, width: f32) -> f32 {
    if compact {
        12.
    } else if width < 610. {
        16.
    } else {
        24.
    }
}

pub(crate) struct ToolbarLayout {
    pub stacked: bool,
    top: f32,
    bottom: f32,
    pub height: f32,
}

impl Session {
    // The controls and the content beneath them must switch rows together.
    pub(crate) fn browse_toolbar_layout(&self) -> ToolbarLayout {
        let page = self.displayed_page();
        let showdown = page == PageId::Discovery && self.discovery.showdown_active();
        let stack_at = match page {
            PageId::Details => 390.,
            PageId::Discovery if showdown => 555.,
            PageId::Discovery if self.catalog.connections.len() > 1 => 830.,
            PageId::Discovery => 710.,
            _ => 730.,
        };
        let stacked = self.discovery.width < stack_at;
        let (top, bottom) = if self.shell.is_compact() {
            (4., 6.)
        } else {
            (15., 14.)
        };
        let rows = if stacked { 36. * 2. + 9. } else { 36. };
        let machine = page == PageId::Discovery && !showdown && self.discovery.machine_active();
        ToolbarLayout {
            stacked,
            top,
            bottom,
            height: top + rows + bottom + if machine { 44. } else { 0. },
        }
    }

    pub(super) fn browse_frame(
        &self,
        body: Div,
        scroll: Option<&ScrollHandle>,
        opacity: f32,
        t: &HikTheme,
        w: &Window,
        cx: &Context<Self>,
    ) -> ShellContent<'static> {
        let layout = ShellLayout::for_theme(t.id);
        let compact = self.shell.is_compact();
        // HIK extends shell-scrolled pages under the Glass toolbar. A grid
        // owns its viewport and already starts below that toolbar.
        let glass_toolbar = layout.glass && !compact;
        let covered = if scroll.is_none() && glass_toolbar {
            layout.toolbar
        } else {
            0.
        };
        let inset = canvas_inset(compact, self.discovery.width);
        let tools = self.browse_toolbar_layout();
        let owner = cx.weak_entity();
        let size = (self.discovery.width, self.discovery.height);
        let measure = gpui::canvas(
            move |bounds, w, cx| {
                let width = bounds.size.width.as_f32();
                let height = (bounds.size.height.as_f32() - covered).max(0.);
                if width > 100.
                    && height > 60.
                    && ((size.0 - width).abs() > 0.5 || (size.1 - height).abs() > 0.5)
                {
                    w.defer(cx, move |_, cx| {
                        let _ = owner.update(cx, |v, cx| {
                            if matches!(
                                v.page,
                                PageId::Library | PageId::Discovery | PageId::Details
                            ) {
                                v.discovery.width = width;
                                v.discovery.height = height;
                                if v.page == PageId::Discovery {
                                    v.discovery_art(cx);
                                }
                                cx.notify();
                            }
                        });
                    });
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .inset_0();
        let stage = div()
            .opacity(opacity)
            .absolute()
            .inset_0()
            .debug_selector(|| "browse-canvas".into())
            .overflow_hidden()
            .text_color(t.text_primary)
            .child(measure);
        let profile = self.displayed_page() == PageId::Details;
        let toolbar = if profile {
            self.credit_toolbar(t, w, cx)
        } else {
            self.browse_toolbar(t, w, cx)
        };
        let mut header = div()
            .relative()
            .flex_none()
            .w_full()
            .px(px(inset))
            .pt(px(tools.top))
            .pb(px(tools.bottom))
            .debug_selector(|| "browse-tools".into())
            .child(toolbar);
        let status = if profile {
            self.credit_status()
        } else {
            self.browse_status()
        };
        if let Some(message) = status {
            header = header.child(
                gpui::deferred(
                    div()
                        .absolute()
                        .right(px(inset))
                        .top(gpui::relative(1.))
                        .debug_selector(|| "search-message".into())
                        .rounded(px(9.))
                        .bg(t.bg_well)
                        .border_1()
                        .border_color(t.border)
                        .text_size(px(12.))
                        .px(px(11.))
                        .py(px(6.))
                        .child(message),
                )
                .with_priority(1),
            );
        }
        let header = header.absolute().top(px(covered)).left_0().right_0();
        let Some(scroll) = scroll else {
            return ShellContent::new(stage.child(body).child(header));
        };

        // Wide profiles place the portrait beside the controls. All other grids
        // start below the controls and scroll behind them to the canvas edge.
        let start = if profile && !compact && self.discovery.width >= 640. {
            inset
        } else {
            tools.height + 10.
        };
        let grid = HikScrollArea::new("browse-results", scroll)
            .corner_radius(px(layout.canvas_radius))
            .padding_trbl(px(start), px(inset), px(24.), px(inset))
            .when(!glass_toolbar, |grid| grid.fade_bg(t.bg_canvas))
            .content(body);
        ShellContent::viewport(stage.child(grid).child(header), scroll)
    }
}

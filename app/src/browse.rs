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

impl Session {
    pub(super) fn browse_frame(
        &self,
        body: Div,
        scroll: Option<&ScrollHandle>,
        t: &HikTheme,
        w: &Window,
        cx: &Context<Self>,
    ) -> Div {
        let layout = ShellLayout::for_theme(t.id);
        let compact = self.shell.is_compact();
        let covered = if layout.glass && !compact {
            layout.toolbar
        } else {
            0.
        };
        let inset = if compact {
            12.
        } else if self.discovery.width < 610. {
            16.
        } else {
            24.
        };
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
        let mut stage = div()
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
            .pt(px(if compact { 4. } else { 15. }))
            .pb(px(if compact { 6. } else { 14. }))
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
        if let Some(scroll) = scroll {
            let page = self.displayed_page();
            let floating = matches!(page, PageId::Library | PageId::Discovery | PageId::Details);
            let glass_scroll = floating && layout.glass && !compact;
            let surface = div()
                .absolute()
                .inset_0()
                .when(!glass_scroll, |el| el.top(px(covered)))
                .flex()
                .flex_col();
            let stack_at = if page == PageId::Discovery {
                if self.discovery.showdown_active() {
                    555.
                } else if self.catalog.connections.len() > 1 {
                    830.
                } else {
                    710.
                }
            } else if page == PageId::Details {
                390.
            } else {
                730.
            };
            let extra_row = if page == PageId::Discovery
                && !self.discovery.showdown_active()
                && self.discovery.machine_active()
            {
                44.
            } else {
                0.
            };
            let toolbar_height =
                if page == PageId::Details && !compact && self.discovery.width >= 640. {
                    (inset - 10.).max(0.)
                } else {
                    let base = if self.discovery.width < stack_at {
                        81.
                    } else {
                        36.
                    };
                    base + extra_row + if compact { 10. } else { 29. }
                };
            let grid = HikScrollArea::new("browse-results", scroll)
                .corner_radius(px(layout.canvas_radius))
                .map(|area| {
                    if glass_scroll {
                        area.covered_edges(px(covered), px(0.)).padding_trbl(
                            px(covered + 10. + toolbar_height),
                            px(inset),
                            px(24.),
                            px(inset),
                        )
                    } else {
                        area.fade_bg(t.bg_canvas).padding_trbl(
                            px(10. + if floating { toolbar_height } else { 0. }),
                            px(inset),
                            px(24.),
                            px(inset),
                        )
                    }
                })
                .content(body);
            if floating {
                let mut surface = surface.child(grid);
                if glass_scroll {
                    let browse_scroll = scroll.clone();
                    let shell_scroll = self.shell.canvas_scroll().clone();
                    surface = surface.child(
                        gpui::canvas(
                            |_, _, _| (),
                            move |_, _, _, _| {
                                let y = browse_scroll.offset().y;
                                if shell_scroll.offset().y != y {
                                    shell_scroll.set_offset(gpui::point(px(0.), y));
                                }
                            },
                        )
                        .absolute()
                        .size_0(),
                    );
                }
                return stage.child(
                    surface.child(
                        header
                            .absolute()
                            .top(px(if glass_scroll { covered } else { 0. }))
                            .left_0()
                            .right_0(),
                    ),
                );
            }
            stage = stage.child(
                surface
                    .child(header)
                    .child(div().relative().min_h_0().flex_1().child(grid)),
            );
        } else {
            stage = stage.child(body).child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .top(px(covered))
                    .child(header),
            );
        }
        stage
    }
}

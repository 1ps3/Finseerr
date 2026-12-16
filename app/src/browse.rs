//! Keep the browsing controls in the HIK canvas, outside the scrolling grid.
//! The shell still owns the title bar, navigation, sidebar and overlay host.
use super::*;
use gpui::{Div, ScrollHandle};
use hik_gpui::layout::ShellLayout;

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
        let surface = div()
            .absolute()
            .inset_0()
            .top(px(covered))
            .flex()
            .flex_col();
        if let Some(scroll) = scroll {
            let library = self.displayed_page() == PageId::Library;
            let toolbar_height = if self.discovery.width < 730. {
                81.
            } else {
                36.
            } + if compact { 10. } else { 29. };
            let grid = HikScrollArea::new("browse-results", scroll)
                .fade_bg(t.bg_canvas)
                .corner_radius(px(layout.canvas_radius))
                .padding_trbl(
                    px(10. + if library { toolbar_height } else { 0. }),
                    px(inset),
                    px(24.),
                    px(inset),
                )
                .content(body);
            if library {
                return stage.child(
                    surface
                        .child(grid)
                        .child(header.absolute().top_0().left_0().right_0()),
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

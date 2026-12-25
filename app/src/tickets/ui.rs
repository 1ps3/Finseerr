use super::*;
use gpui::{Bounds, Hsla, PathBuilder, Pixels, TextAlign, TextRun, canvas, font, point, rgb};
use hik_gpui::foundation::{
    focus::FocusTrap,
    overlay::{Layer, OverlayKind, Panel},
};
use std::collections::HashMap;

const WHITE: u32 = 0xfff0cc;
const GOLD: u32 = 0xe7c78c;
const GOLDEN_GLOW: u32 = 0xffcf5c;
const STAMP_RED: u32 = 0xd94848;
const COMMENT_ICON: &[u8] = include_bytes!("../../../artwork/phosphor/chats.svg");

/// Subtle warm bulb-lit Box Office marquee framing for welcome & empty states.
pub(crate) fn box_office_marquee(
    eyebrow: impl Into<gpui::SharedString>,
    title: impl Into<gpui::SharedString>,
    subtitle: Option<gpui::SharedString>,
    t: &HikTheme,
) -> gpui::Div {
    let is_light = t.id.is_light();
    let frame_bg = if is_light {
        t.bg_well
    } else {
        Hsla::from(rgb(0x16120c)).opacity(0.86)
    };
    let border_col = Hsla::from(rgb(GOLD)).opacity(if is_light { 0.45 } else { 0.34 });
    let bulb_row = |offset: usize| {
        let mut row = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .px(px(6.));
        for i in 0..15usize {
            let bright = (i + offset).is_multiple_of(2);
            let bulb = Hsla::from(rgb(if bright { 0xffe49e } else { 0xe7b95c }))
                .opacity(if bright { 0.85 } else { 0.45 });
            row = row.child(div().size(px(3.5)).rounded_full().bg(bulb));
        }
        row
    };
    div()
        .w_full()
        .rounded(px(12.))
        .bg(frame_bg)
        .border_1()
        .border_color(border_col)
        .px(px(14.))
        .py(px(10.))
        .flex()
        .flex_col()
        .gap(px(8.))
        .child(bulb_row(0))
        .child(
            div()
                .w_full()
                .px(px(6.))
                .py(px(4.))
                .flex()
                .flex_col()
                .items_center()
                .gap(px(4.))
                .child(
                    div()
                        .text_role(TextRole::Eyebrow, t)
                        .text_color(rgb(if is_light { 0x8a611b } else { GOLD }))
                        .child(eyebrow.into()),
                )
                .child(
                    div()
                        .text_role(TextRole::Title, t)
                        .text_center()
                        .child(title.into()),
                )
                .when_some(subtitle, |el, sub| {
                    el.child(
                        div()
                            .max_w(px(380.))
                            .text_role(TextRole::Secondary, t)
                            .text_center()
                            .child(sub),
                    )
                }),
        )
        .child(bulb_row(1))
}

// Decode off the UI thread and retain plates in Book's persistent cache so
// opening/closing modals or toggling filters never flickers or drops images.
#[derive(gpui::IntoElement)]
struct TicketPlate {
    path: Option<PathBuf>,
    serial: usize,
    cinema: bool,
    torn: bool,
    stamps: Vec<StampKind>,
    stamp_seed: u64,
    cache: Rc<std::cell::RefCell<PlateCache>>,
}

fn stamps_bitmask(stamps: &[StampKind]) -> u8 {
    let mut mask = 0u8;
    for &s in stamps {
        mask |= 1u8 << (s as u8);
    }
    mask
}

impl RenderOnce for TicketPlate {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let key = PlateKey {
            serial: self.serial,
            torn: self.torn,
            stamps_mask: stamps_bitmask(&self.stamps),
            has_file: self.path.is_some(),
        };
        let cached = self.cache.borrow().images.get(&key).cloned();
        if cached.is_none() {
            let should_spawn = self.cache.borrow_mut().in_flight.insert(key.clone());
            if should_spawn {
                let cache = self.cache.clone();
                let path = self.path;
                let serial = self.serial;
                let cinema = self.cinema;
                let torn = self.torn;
                let stamps = self.stamps;
                let stamp_seed = self.stamp_seed;
                let work = cx.background_executor().spawn(async move {
                    if torn {
                        plate::load_torn(path.as_deref(), serial, cinema, &stamps, stamp_seed)
                    } else if let Some(path) = path {
                        plate::load(&path, serial, cinema)
                    } else {
                        plate::load_torn(None, serial, cinema, &stamps, stamp_seed)
                    }
                });
                window
                    .spawn(cx, async move |cx| {
                        let image = work.await;
                        let _ = cx.update(|window, _| {
                            let mut c = cache.borrow_mut();
                            c.in_flight.remove(&key);
                            c.images.insert(key, image);
                            window.refresh();
                        });
                    })
                    .detach();
            }
        }
        div()
            .absolute()
            .inset_0()
            .when_some(cached, |el, art| el.child(img(art).size_full()))
    }
}

impl Ticket {
    pub(super) fn caption(&self) -> String {
        format!(
            "{}, {} cinema {:02}, screening {}, {} at {}, {}, ticket {:05}",
            self.title,
            if self.golden {
                "Golden Cinema Edition"
            } else if self.cinema {
                "Cinema Edition"
            } else {
                "standard"
            },
            self.display_cinema_number(),
            self.screening,
            self.date,
            self.time,
            self.quality,
            self.serial
        )
    }

    fn paint(
        &self,
        bounds: Bounds<Pixels>,
        shimmer: f32,
        torn: bool,
        w: &mut Window,
        cx: &mut App,
    ) {
        let (canvas_w, canvas_h) = if torn {
            (plate::TORN_W, plate::TORN_H)
        } else {
            (plate::TICKET_W, plate::TICKET_H)
        };
        let scale =
            (bounds.size.width.as_f32() / canvas_w).min(bounds.size.height.as_f32() / canvas_h);
        if scale <= 0. {
            return;
        }
        let pose = torn.then(|| plate::TearPose::for_ticket(self.serial));
        let offset = point(
            bounds.origin.x + px((bounds.size.width.as_f32() - canvas_w * scale) * 0.5),
            bounds.origin.y + px((bounds.size.height.as_f32() - canvas_h * scale) * 0.5),
        );
        self.paint_piece(None, offset, scale, pose, shimmer, w, cx);
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_piece(
        &self,
        only: Option<plate::Piece>,
        offset: gpui::Point<Pixels>,
        scale: f32,
        pose: Option<plate::TearPose>,
        shimmer: f32,
        w: &mut Window,
        cx: &mut App,
    ) {
        if scale <= 0. {
            return;
        }
        let mut label = |text: &str,
                         x: f32,
                         y: f32,
                         size: f32,
                         max: f32,
                         serif: bool,
                         color: u32,
                         left: bool| {
            let piece = if x < plate::TEAR_X {
                plate::Piece::Main
            } else {
                plate::Piece::Stub
            };
            if let Some(filter) = only
                && filter != piece
            {
                return;
            }
            let text: gpui::SharedString = text.replace(['\n', '\r'], " ").into();
            let hsla: Hsla = rgb(color).into();
            let run = TextRun {
                len: text.len(),
                font: font(if serif { "Georgia" } else { "Arial" }).bold(),
                color: hsla,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let runs = [run];
            let mut height = size * scale;
            let mut line = w
                .text_system()
                .shape_line(text.clone(), px(height), &runs, None);
            let limit = max * scale;
            if line.width.as_f32() > limit {
                height *= limit / line.width.as_f32();
                line = w.text_system().shape_line(text, px(height), &runs, None);
            }
            let width = line.width.as_f32();
            let origin = if let Some(pose) = pose {
                let width_logical = width / scale;
                let anchor_x = if left { x + width_logical * 0.5 } else { x };
                let (ax, ay) = pose.map_point(piece, anchor_x, y);
                offset + point(px(ax * scale - width * 0.5), px(ay * scale - height * 0.65))
            } else {
                offset
                    + point(
                        px(if left {
                            x * scale
                        } else {
                            x * scale - width * 0.5
                        }),
                        px(y * scale - height * 0.65),
                    )
            };
            let _ = line.paint(origin, px(height * 1.30), TextAlign::Left, None, w, cx);
        };
        let cinema_num = format!("{:02}", self.display_cinema_number());
        if self.cinema {
            label(
                if self.golden {
                    "G O L D E N   E D I T I O N"
                } else {
                    "C I N E M A   E D I T I O N"
                },
                270.,
                45.,
                13.,
                184.,
                false,
                if self.golden { 0xffdf78 } else { WHITE },
                false,
            );
            label(
                &self.title.to_uppercase(),
                270.,
                117.,
                44.,
                418.,
                true,
                WHITE,
                false,
            );
            label(
                &format!("{}     ✦     {}", self.date, self.time),
                270.,
                193.,
                15.,
                381.,
                false,
                WHITE,
                false,
            );
            label("CINEMA", 628., 49., 13., 108., false, GOLD, false);
            label(&cinema_num, 628., 83., 52., 103., true, WHITE, false);
            label("✦", 628., 121., 17., 28., false, GOLD, false);
            label("TICKET", 628., 148., 13., 100., false, GOLD, false);
            label(
                &format!("{:05}", self.serial),
                628.,
                168.,
                21.,
                105.,
                false,
                WHITE,
                false,
            );
            label(&self.quality, 628., 199., 14., 100., false, GOLD, false);
        } else {
            label(&self.title, 31., 87., 48., 386., true, 0xffffff, true);
            label(&self.quality, 33., 134., 17., 229., false, 0xdce4ef, true);
            label(
                &format!("{}     {}", self.date, self.time),
                33.,
                193.,
                18.,
                328.,
                false,
                0xffffff,
                true,
            );
            label("CINEMA", 630., 39., 14., 127., false, 0xe4dcd2, false);
            label(&cinema_num, 630., 91., 74., 130., false, 0xffffff, false);
            label(
                &format!("Nº  {:05}", self.serial),
                630.,
                201.,
                16.,
                138.,
                false,
                0xffffff,
                false,
            );
        }
        if self.golden {
            self.paint_sparkles(only, offset, scale, pose, shimmer, w);
        }
    }

    fn paint_sparkles(
        &self,
        only: Option<plate::Piece>,
        offset: gpui::Point<Pixels>,
        scale: f32,
        pose: Option<plate::TearPose>,
        shimmer: f32,
        w: &mut Window,
    ) {
        if scale <= 0. {
            return;
        }
        let shimmer = if shimmer.is_finite() {
            shimmer.max(0.)
        } else {
            0.
        };
        // Scatter woven 4-point gold sparkles across the ticket body and stub,
        // matching the golden curtains while keeping clear of the ticket notches and tear.
        let star_scale = ((plate::TICKET_W * scale) / 420.).clamp(0.42, 1.25);
        let seed = (self.serial as u32).wrapping_mul(0x9e37_79b9);
        for idx in 0..18usize {
            let h1 = ((idx as u32).wrapping_mul(2_654_435_761) ^ seed) as f32 / u32::MAX as f32;
            let h2 = ((idx as u32).wrapping_mul(2_246_822_519) ^ seed.rotate_left(13)) as f32
                / u32::MAX as f32;
            let mut u = 0.055 + 0.89 * ((idx as f32 * 0.618_034 + h1 * 0.27).fract());
            let v = 0.12 + 0.76 * ((idx as f32 * 0.381_966 + h2 * 0.31).fract());
            // Keep clear of the perforation tear line around x = 540/720 (0.75).
            if (u - 0.75).abs() < 0.036 {
                u = if u < 0.75 { 0.705 } else { 0.795 };
            }
            // Keep clear of the left/right side semicircular notches around y = 0.5.
            if !(0.065..=0.935).contains(&u) && (v - 0.5).abs() < 0.16 {
                u = if u < 0.5 { 0.085 } else { 0.915 };
            }
            let sx = plate::TICKET_W * u;
            let sy = plate::TICKET_H * v;
            let piece = if sx < plate::TEAR_X {
                plate::Piece::Main
            } else {
                plate::Piece::Stub
            };
            if let Some(filter) = only
                && filter != piece
            {
                continue;
            }
            let speed = 1.6 + 1.8 * h1;
            let phase = self.serial as f32 * 1.37 + idx as f32 * 2.13;
            let twinkle = if shimmer <= 0. {
                0.55 + 0.35 * (idx as f32 * 1.9 + self.serial as f32).sin().abs()
            } else {
                let wave = (shimmer * speed + phase).sin() * 0.5 + 0.5;
                wave * wave * wave
            };
            let alpha = (twinkle * 0.92).clamp(0., 0.94);
            if alpha < 0.04 {
                continue;
            }
            let (tx, ty, rot) = if let Some(pose) = pose {
                let (mx, my) = pose.map_point(piece, sx, sy);
                (mx, my, pose.angle(piece))
            } else {
                (sx, sy, 0.)
            };
            let center = offset + point(px(tx * scale), px(ty * scale));
            let arm = (3.4 + 4.8 * twinkle) * star_scale;
            let waist = arm * 0.22;
            let (cr, sr) = (rot.cos(), rot.sin());
            let pt = |dx: f32, dy: f32| {
                point(
                    center.x + px(dx * cr - dy * sr),
                    center.y + px(dx * sr + dy * cr),
                )
            };
            let mut star = PathBuilder::fill();
            star.move_to(pt(0., -arm));
            star.line_to(pt(waist, -waist));
            star.line_to(pt(arm, 0.));
            star.line_to(pt(waist, waist));
            star.line_to(pt(0., arm));
            star.line_to(pt(-waist, waist));
            star.line_to(pt(-arm, 0.));
            star.line_to(pt(-waist, -waist));
            star.close();
            if let Ok(path) = star.build() {
                let tint = if idx % 3 == 0 { 0xfffbe0 } else { 0xffdf78 };
                w.paint_path(path, Hsla::from(rgb(tint)).opacity(alpha));
            }
            let core = px((1.0 + 1.1 * twinkle) * star_scale);
            w.paint_quad(gpui::fill(
                Bounds::new(
                    point(center.x - core, center.y - core),
                    gpui::size(core * 2., core * 2.),
                ),
                Hsla::from(rgb(0xffffff)).opacity(alpha * 0.9),
            ));
        }
    }

    pub(super) fn element(
        &self,
        dir: Option<&Path>,
        sparkle_epoch: Instant,
        cache: Rc<std::cell::RefCell<PlateCache>>,
    ) -> impl IntoElement + use<> {
        let stamps: Vec<StampKind> = self.stamps(1).into_iter().map(|s| s.kind).collect();
        self.render_ticket(dir, sparkle_epoch, false, stamps, cache)
    }

    pub(super) fn torn_element(
        &self,
        dir: Option<&Path>,
        sparkle_epoch: Instant,
        stamps: Vec<StampKind>,
        cache: Rc<std::cell::RefCell<PlateCache>>,
    ) -> impl IntoElement + use<> {
        self.render_ticket(dir, sparkle_epoch, true, stamps, cache)
    }

    fn render_ticket(
        &self,
        dir: Option<&Path>,
        sparkle_epoch: Instant,
        torn: bool,
        stamps: Vec<StampKind>,
        cache: Rc<std::cell::RefCell<PlateCache>>,
    ) -> impl IntoElement + use<> {
        let ticket = self.clone();
        let path = dir.map(|d| plate::path(d, self.serial));
        let stamp_seed = self.effective_stamp_seed();
        let surface = div()
            .id(("ticket", self.serial))
            .role(gpui::Role::Group)
            .aria_label(self.caption())
            .relative()
            .w_full()
            .max_w(px(if torn { plate::TORN_W } else { plate::TICKET_W }))
            .aspect_ratio(if torn {
                plate::TORN_W / plate::TORN_H
            } else {
                3.
            })
            .flex_none()
            .when(!torn, |el| {
                el.child(
                    div()
                        .absolute()
                        .inset(px(8.))
                        .bg(rgb(if self.cinema { 0x091e20 } else { 0x0b1726 }))
                        .rounded(px(6.)),
                )
            });
        surface
            .when(torn || path.is_some(), |el| {
                el.child(TicketPlate {
                    path,
                    serial: ticket.serial,
                    cinema: ticket.cinema,
                    torn,
                    stamps,
                    stamp_seed,
                    cache,
                })
            })
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, cx| {
                        let reduced = HikUiState::window_snapshot(w, cx).reduced_motion;
                        let shimmer = if ticket.golden && !reduced {
                            sparkle_epoch.elapsed().as_secs_f32()
                        } else {
                            0.
                        };
                        ticket.paint(bounds, shimmer, torn, w, cx);
                        if ticket.golden
                            && !reduced
                            && w.is_visible()
                            && !hik_gpui::backend::system::resident(cx)
                        {
                            w.request_animation_frame();
                        }
                    },
                )
                .absolute()
                .inset_0(),
            )
    }
}

#[derive(gpui::IntoElement)]
struct RipTicketElement {
    preview: RipPreview,
    card_opacity: f32,
    rip_progress: f32,
    stub_dx: f32,
    stub_dy: f32,
    stub_opacity: f32,
    reduced_motion: bool,
}

impl RenderOnce for RipTicketElement {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let serial = self.preview.ticket.serial;
        let cinema = self.preview.ticket.cinema;
        let art = self.preview.art.clone();
        let art_rev = self.preview.art_revision;
        let rip_stamps: Vec<StampKind> = self
            .preview
            .ticket
            .stamps(1)
            .into_iter()
            .map(|s| s.kind)
            .collect();
        let rip_seed = self.preview.ticket.effective_stamp_seed();
        let key = gpui::SharedString::from(format!("ticket-rip-halves-{serial}-{art_rev}"));
        let halves = window.use_keyed_state(
            key,
            cx,
            |window, cx: &mut Context<Option<plate::RipHalves>>| {
                let work = cx.background_executor().spawn(async move {
                    plate::render_rip_halves(serial, cinema, art.as_ref(), &rip_stamps, rip_seed)
                });
                cx.spawn_in(window, async move |this, cx| {
                    let rendered = work.await;
                    let _ = cx.update(|window, cx| {
                        let _ = this.update(cx, |slot, cx| {
                            *slot = Some(rendered);
                            cx.notify();
                        });
                        window.refresh();
                    });
                })
                .detach();
                cx.on_release(|slot, cx| {
                    if let Some(h) = slot.take() {
                        cx.drop_image(h.main, None);
                        cx.drop_image(h.stub, None);
                    }
                })
                .detach();
                None
            },
        );
        let scale = 378. / plate::TICKET_W;
        let total_w = plate::RIP_TOTAL_W * scale;
        let total_h = plate::RIP_TOTAL_H * scale;
        let main_w = plate::RIP_MAIN_W * scale;
        let stub_left = plate::RIP_STUB_LEFT * scale;
        let stub_w = plate::RIP_STUB_W * scale;
        let pad = plate::RIP_PAD * scale;
        let slide_y = if self.reduced_motion {
            0.
        } else {
            (1. - self.card_opacity) * 14.
        };
        let main_art = halves.read(cx).as_ref().map(|h| h.main.clone());
        let stub_art = halves.read(cx).as_ref().map(|h| h.stub.clone());
        let main_ticket = self.preview.ticket.clone();
        let stub_ticket = self.preview.ticket.clone();
        let epoch = self.preview.sparkle_epoch;
        let reduced = self.reduced_motion;
        let rip_progress = self.rip_progress;

        let main_layer = div()
            .absolute()
            .left_0()
            .top_0()
            .w(px(main_w))
            .h(px(total_h))
            .opacity(self.card_opacity)
            .when_some(main_art, |el, art| el.child(img(art).size_full()))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, cx| {
                        let shimmer = if main_ticket.golden && !reduced {
                            epoch.elapsed().as_secs_f32()
                        } else {
                            0.
                        };
                        let origin = bounds.origin + point(px(pad), px(pad));
                        main_ticket.paint_piece(
                            Some(plate::Piece::Main),
                            origin,
                            scale,
                            None,
                            shimmer,
                            w,
                            cx,
                        );
                        // Subtle warm gold spark zipping down the real jagged perforation as it rips.
                        if rip_progress > 0.02 && rip_progress < 0.96 {
                            let seam_glow = (rip_progress * std::f32::consts::PI).sin();
                            let y_rip = rip_progress * plate::TICKET_H;
                            let x_rip = plate::tear_x(main_ticket.serial, y_rip);
                            let center = origin + point(px(x_rip * scale), px(y_rip * scale));
                            let arm = px(6.5 * seam_glow);
                            let waist = arm * 0.28;
                            let mut spark = PathBuilder::fill();
                            spark.move_to(point(center.x, center.y - arm));
                            spark.line_to(point(center.x + waist, center.y - waist));
                            spark.line_to(point(center.x + arm, center.y));
                            spark.line_to(point(center.x + waist, center.y + waist));
                            spark.line_to(point(center.x, center.y + arm));
                            spark.line_to(point(center.x - waist, center.y + waist));
                            spark.line_to(point(center.x - arm, center.y));
                            spark.line_to(point(center.x - waist, center.y - waist));
                            spark.close();
                            if let Ok(path) = spark.build() {
                                w.paint_path(
                                    path,
                                    Hsla::from(rgb(0xffe082)).opacity(0.92 * seam_glow),
                                );
                            }
                        }
                    },
                )
                .absolute()
                .inset_0(),
            );

        let stub_layer = div()
            .absolute()
            .left(px(stub_left + self.stub_dx))
            .top(px(self.stub_dy))
            .w(px(stub_w))
            .h(px(total_h))
            .opacity(self.stub_opacity)
            .when_some(stub_art, |el, art| el.child(img(art).size_full()))
            .child(
                canvas(
                    |_, _, _| (),
                    move |bounds, _, w, cx| {
                        let shimmer = if stub_ticket.golden && !reduced {
                            epoch.elapsed().as_secs_f32()
                        } else {
                            0.
                        };
                        let origin = bounds.origin + point(px(pad - stub_left), px(pad));
                        stub_ticket.paint_piece(
                            Some(plate::Piece::Stub),
                            origin,
                            scale,
                            None,
                            shimmer,
                            w,
                            cx,
                        );
                    },
                )
                .absolute()
                .inset_0(),
            );

        div()
            .debug_selector(|| "cinema-ticket-rip".into())
            .absolute()
            .bottom(px(48.))
            .left_0()
            .right_0()
            .mt(px(slide_y))
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .relative()
                    .w(px(total_w))
                    .h(px(total_h))
                    .child(main_layer)
                    .child(stub_layer),
            )
    }
}

/// Render the actual earned Cinema Edition ticket tearing cleanly along its
/// real jagged perforation at the start of a Cinema Mode screening.
pub(crate) fn rip_overlay(
    preview: RipPreview,
    card_opacity: f32,
    rip_progress: f32,
    stub_dx: f32,
    stub_dy: f32,
    stub_opacity: f32,
    reduced_motion: bool,
) -> gpui::Div {
    div().absolute().inset_0().child(RipTicketElement {
        preview,
        card_opacity,
        rip_progress,
        stub_dx,
        stub_dy,
        stub_opacity,
        reduced_motion,
    })
}

impl Session {
    pub(crate) fn sidebar_ticket_section(
        &self,
        width: f32,
        t: &HikTheme,
        cx: &Context<Self>,
    ) -> Option<gpui::Div> {
        if !self.preferences.snapshot().sidebar_ticket {
            return None;
        }
        let book = &self.tickets;
        let accounts = self.library.servers();
        let ticket = book
            .ledger
            .issued
            .iter()
            .rev()
            .find(|ticket| accounts.iter().any(|s| s.id == ticket.account))?;
        let writing = book.writer.as_ref().is_some_and(|j| !j.is_finished());
        let dir = book
            .dir
            .as_deref()
            .filter(|d| !writing || plate::path(d, ticket.serial).is_file());
        let height = (width / 3.0).round().max(54.);
        let glow: gpui::Hsla = if ticket.golden {
            rgb(GOLDEN_GLOW).into()
        } else if ticket.cinema {
            rgb(GOLD).into()
        } else {
            t.slider_accent
        };
        let card = HikInteractiveCard::new(format!("rail-ticket-{}", ticket.serial), px(width))
            .height(px(height))
            .radius(px(8.))
            .border(false)
            .tint(CardTint::Off)
            .glow_accent(glow)
            .aria_label(format!("Latest ticket: {}", ticket.caption()))
            .media(
                CardMedia::element(ticket.element(dir, book.sparkle_epoch, book.plates.clone()))
                    .height(px(height))
                    .inset(px(0.))
                    .radius(px(8.))
                    .fade(0.),
            )
            .on_click(cx.listener(|v, _, _, cx| {
                v.discovery
                    .nav
                    .update(cx, |nav, cx| nav.set_selected("tickets", cx));
                v.go(PageId::Tickets, cx);
                cx.notify();
            }));
        Some(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(px(6.))
                .debug_selector(|| "rail-ticket".into())
                .child(hik_divider(t))
                .child(
                    HikDisclosure::section("rail-ticket-section", "Latest ticket")
                        .open(self.rail_ticket_open.open)
                        .on_toggle(cx.listener(|v, _, _, cx| {
                            v.rail_ticket_open.toggle();
                            cx.notify();
                        }))
                        .content(div().pt(px(6.)).child(card)),
                ),
        )
    }

    pub(crate) fn ticket_screen(
        &mut self,
        t: &HikTheme,
        w: &Window,
        cx: &Context<Self>,
    ) -> ShellContent<'static> {
        let reduced = HikUiState::window_snapshot(w, cx).reduced_motion;
        let now = Instant::now();
        let dt = now
            .saturating_duration_since(self.tickets.hover_last)
            .as_secs_f32()
            .clamp(0.0, 0.05);
        self.tickets.hover_last = now;
        let hovered = self.tickets.hovered_serial;
        let mut animating = false;
        if let Some(serial) = hovered {
            self.tickets.hover_t.entry(serial).or_insert(0.0);
        }
        let speed = 7.5_f32;
        self.tickets.hover_t.retain(|&serial, value| {
            let target = if hovered == Some(serial) { 1.0 } else { 0.0 };
            if reduced {
                *value = target;
            } else if (*value - target).abs() > 0.005 {
                if *value < target {
                    *value = (*value + dt * speed).min(1.0);
                } else {
                    *value = (*value - dt * speed).max(0.0);
                }
                animating = true;
            } else {
                *value = target;
            }
            *value > 0.001 || hovered == Some(serial)
        });
        let writing = self
            .tickets
            .writer
            .as_ref()
            .is_some_and(|j| !j.is_finished());
        if (writing || animating) && w.is_visible() && !hik_gpui::backend::system::resident(cx) {
            let owner = cx.weak_entity();
            w.on_next_frame(move |_, cx| {
                let _ = owner.update(cx, |_, cx| cx.notify());
            });
        }
        ShellContent::new(self.ticket_body(t, cx))
    }

    fn open_ticket_modal(
        &mut self,
        serial: usize,
        same_day_count: usize,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(existing_note) = self
            .tickets
            .ledger
            .issued
            .iter()
            .find(|t| t.serial == serial)
            .map(|t| t.note.clone())
        else {
            return;
        };
        let restore = w.focused(cx);
        let note_input = cx.new(|cx| {
            HikTextInput::new(
                "ticket-note-input",
                "Screening note",
                existing_note,
                "Add a short memory or note from this screening…",
                cx,
            )
        });
        cx.subscribe(&note_input, move |v, input, _: &TextInputChanged, cx| {
            let text = input.read(cx).text().to_owned();
            v.tickets.set_annotation(serial, None, Some(text));
            cx.notify();
        })
        .detach();
        let flip_focus = cx.focus_handle().tab_stop(true);
        let close_focus = cx.focus_handle().tab_stop(true);
        let star_focus = std::array::from_fn(|_| cx.focus_handle().tab_stop(true));
        self.tickets.inspect = Some(InspectState {
            serial,
            flipped: true,
            same_day_count,
            note_input,
            flip_focus: flip_focus.clone(),
            close_focus: close_focus.clone(),
            star_focus,
        });
        self.shell.overlays().clone().present(
            Layer::new(OverlayKind::Dialog, close_focus, restore),
            w,
            cx,
            |v, _, w, cx| v.ticket_modal_panel(w, cx),
        );
        cx.notify();
    }

    fn ticket_modal_panel(&mut self, w: &mut Window, cx: &mut Context<Self>) -> Panel {
        let t = HikUiState::window_snapshot(w, cx).theme;
        let Some(state) = &self.tickets.inspect else {
            return Panel::new(div().id("ticket-modal-empty"), FocusTrap::new([]));
        };
        let serial = state.serial;
        let flipped = state.flipped;
        let same_day_count = state.same_day_count;
        let flip_focus = state.flip_focus.clone();
        let close_focus = state.close_focus.clone();
        let note_input = state.note_input.clone();
        let star_focus = state.star_focus.clone();

        let Some(ticket) = self
            .tickets
            .ledger
            .issued
            .iter()
            .find(|t| t.serial == serial)
            .cloned()
        else {
            return Panel::new(div().id("ticket-modal-missing"), FocusTrap::new([]));
        };
        let stamps = ticket.stamps(same_day_count);
        let stamp_kinds: Vec<StampKind> = stamps.iter().map(|s| s.kind).collect();
        let writing = self
            .tickets
            .writer
            .as_ref()
            .is_some_and(|j| !j.is_finished());
        let dir = self
            .tickets
            .dir
            .as_deref()
            .filter(|d| !writing || plate::path(d, ticket.serial).is_file());

        let modal_w = (w.viewport_size().width.as_f32() - 48.).clamp(320., 620.);
        let ticket_w = modal_w - 36.;
        let ticket_h = (ticket_w * (plate::TORN_H / plate::TORN_W)).round();
        let is_light = t.id.is_light();

        let mut ring = vec![flip_focus.clone()];
        let stage = if flipped {
            for sf in &star_focus {
                ring.push(sf.clone());
            }
            ring.push(note_input.focus_handle(cx));
            let card_bg = if is_light {
                rgb(0xf4ecdc)
            } else {
                rgb(0x1b1712)
            };
            let card_ink = if is_light {
                rgb(0x2c241b)
            } else {
                rgb(0xf2e6d0)
            };
            let card_muted = if is_light {
                rgb(0x6c5c49)
            } else {
                rgb(0xb8a88e)
            };
            let mut stars_row = div().flex().items_center().gap(px(6.));
            for star in 1u8..=5 {
                let active = ticket.rating >= star;
                let s_focus = star_focus[(star - 1) as usize].clone();
                let next_rating = if ticket.rating == star { 0 } else { star };
                stars_row = stars_row.child(
                    HikButton::new(
                        format!("ticket-star-{star}"),
                        if active { "★" } else { "☆" },
                    )
                    .small(true)
                    .track_focus(&s_focus)
                    .variant(if active {
                        ButtonVariant::DangerSoft
                    } else {
                        ButtonVariant::Default
                    })
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.tickets.set_annotation(serial, Some(next_rating), None);
                        cx.notify();
                    })),
                );
            }
            let stamp_display_h = 64.0_f32;
            let stamp_phys_h = (stamp_display_h * w.scale_factor()).round().max(32.) as u32;
            let mut stamp_chips = div().flex().flex_wrap().items_center().gap(px(14.));
            for stamp in &stamps {
                let art = plate::stamp_render_image(stamp.kind, stamp_phys_h);
                stamp_chips = stamp_chips.child(
                    div().h(px(stamp_display_h)).flex().items_center().child(
                        img(art)
                            .h(px(stamp_display_h))
                            .object_fit(gpui::ObjectFit::Contain),
                    ),
                );
            }
            div()
                .id("ticket-back-face")
                .debug_selector(|| "ticket-back-face".into())
                .w_full()
                .min_h(px(ticket_h.max(210.)))
                .rounded(px(10.))
                .bg(card_bg)
                .border_1()
                .border_dashed()
                .border_color(Hsla::from(rgb(GOLD)).opacity(0.45))
                .p(px(18.))
                .flex()
                .flex_col()
                .justify_between()
                .gap(px(14.))
                .child(
                    div()
                        .flex()
                        .items_start()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_role(TextRole::Eyebrow, &t)
                                        .text_color(card_muted)
                                        .child(format!(
                                            "CINEMA {:02}  ·  TICKET Nº {:05}  ·  SCREENING #{}",
                                            ticket.display_cinema_number(),
                                            ticket.serial,
                                            ticket.screening
                                        )),
                                )
                                .child(
                                    div()
                                        .text_role(TextRole::Subheading, &t)
                                        .text_color(card_ink)
                                        .child(ticket.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_role(TextRole::Caption, &t)
                                        .text_color(card_muted)
                                        .child(format!(
                                            "{}  ·  {}  ·  {}",
                                            ticket.date, ticket.time, ticket.quality
                                        )),
                                ),
                        )
                        .when(ticket.rating > 0, |el| {
                            el.child(
                                div()
                                    .px(px(8.))
                                    .py(px(4.))
                                    .rounded(px(5.))
                                    .border_1()
                                    .border_color(Hsla::from(rgb(STAMP_RED)).opacity(0.75))
                                    .text_role(TextRole::Caption, &t)
                                    .text_color(rgb(STAMP_RED))
                                    .child(format!("{} / 5 ★", ticket.rating)),
                            )
                        }),
                )
                .when(!stamps.is_empty(), |el| el.child(stamp_chips))
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .text_role(TextRole::Caption, &t)
                                        .text_color(card_muted)
                                        .child("Stamp rating"),
                                )
                                .child(stars_row),
                        )
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(
                                    div()
                                        .text_role(TextRole::Caption, &t)
                                        .text_color(card_muted)
                                        .child("Stub note"),
                                )
                                .child(note_input),
                        ),
                )
        } else {
            div()
                .id("ticket-front-face")
                .debug_selector(|| "ticket-front-face".into())
                .w_full()
                .h(px(ticket_h))
                .flex()
                .items_center()
                .justify_center()
                .child(ticket.torn_element(
                    dir,
                    self.tickets.sparkle_epoch,
                    stamp_kinds,
                    self.tickets.plates.clone(),
                ))
        };
        ring.push(close_focus.clone());

        let flip_btn = HikButton::new(
            "ticket-flip-btn",
            if flipped { "Show front" } else { "Show back" },
        )
        .track_focus(&flip_focus)
        .on_click(cx.listener(|v, _, _, cx| {
            if let Some(st) = v.tickets.inspect.as_mut() {
                st.flipped = !st.flipped;
            }
            cx.notify();
        }));
        let close_btn = HikButton::new("ticket-modal-close", "Close")
            .variant(ButtonVariant::PrimaryCta)
            .track_focus(&close_focus)
            .on_click(cx.listener(|v, _, w, cx| {
                v.tickets.inspect = None;
                v.shell.overlays().dismiss(w, cx);
                cx.notify();
            }));

        let card = div()
            .id("ticket-inspect-modal")
            .debug_selector(|| "ticket-inspect-modal".into())
            .role(gpui::Role::Dialog)
            .aria_label(ticket.caption())
            .w(px(modal_w))
            .max_w_full()
            .rounded(px(14.))
            .bg(t.bg_panel)
            .border_1()
            .border_color(t.border_strong)
            .shadow(t.float_shadows())
            .p(px(18.))
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(stage)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_role(TextRole::Secondary, &t)
                            .child(if !flipped && !ticket.note.is_empty() {
                                format!("“{}”", ticket.note)
                            } else if !flipped && ticket.rating > 0 {
                                format!("Rated {} / 5 ★", ticket.rating)
                            } else {
                                "Flip the stub to stamp a rating or save a note.".into()
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(flip_btn)
                            .child(close_btn),
                    ),
            );

        Panel::new(card, FocusTrap::new(ring))
    }

    pub(crate) fn ticket_body(&self, t: &HikTheme, cx: &Context<Self>) -> impl IntoElement + use<> {
        let book = &self.tickets;
        let accounts = self.library.servers();
        let mut same_day_counts: HashMap<&str, usize> = HashMap::new();
        let mut total_count = 0usize;
        let mut cinema_count = 0usize;
        let mut golden_count = 0usize;
        let mut all_groups: Vec<Vec<&Ticket>> = vec![];
        let mut index = HashMap::new();
        for ticket in book.ledger.issued.iter().rev() {
            if !accounts.iter().any(|s| s.id == ticket.account) {
                continue;
            }
            total_count += 1;
            if ticket.cinema {
                cinema_count += 1;
            }
            if ticket.golden {
                golden_count += 1;
            }
            *same_day_counts.entry(ticket.date.as_str()).or_insert(0) += 1;
            let group = *index
                .entry((&ticket.account, &ticket.key))
                .or_insert_with(|| {
                    all_groups.push(Vec::new());
                    all_groups.len() - 1
                });
            all_groups[group].push(ticket);
        }

        let groups: Vec<Vec<&Ticket>> = all_groups
            .into_iter()
            .filter_map(|group| {
                let filtered: Vec<&Ticket> = group
                    .into_iter()
                    .filter(|ticket| {
                        let edition_ok = match book.filter {
                            TicketFilter::All => true,
                            TicketFilter::Cinema => ticket.cinema,
                            TicketFilter::Golden => ticket.golden,
                            TicketFilter::Standard => !ticket.cinema,
                        };
                        let query_ok = book.query.is_empty()
                            || ticket.title.to_lowercase().contains(&book.query)
                            || ticket.date.to_lowercase().contains(&book.query)
                            || ticket.quality.to_lowercase().contains(&book.query)
                            || ticket.note.to_lowercase().contains(&book.query);
                        edition_ok && query_ok
                    })
                    .collect();
                (!filtered.is_empty()).then_some(filtered)
            })
            .collect();

        let owner = cx.weak_entity();
        let current_width = book.canvas_width;
        let measure = gpui::canvas(
            move |bounds, w, cx| {
                let width = bounds.size.width.as_f32();
                if width > 180. && (width - current_width).abs() > 2. {
                    let owner = owner.clone();
                    w.defer(cx, move |_, cx| {
                        let _ = owner.update(cx, |v, cx| {
                            if (v.tickets.canvas_width - width).abs() > 2. {
                                v.tickets.canvas_width = width;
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
            .id("ticket-book")
            .role(gpui::Role::Group)
            .aria_label("Ticket Book")
            .relative()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(16.))
            .text_color(t.text_primary)
            .child(measure);

        if book.edition_control.is_some() || book.search_control.is_some() {
            let mut controls = Page::row().min_h(px(36.)).justify_between();
            if let Some(edition) = &book.edition_control {
                controls = controls.child(edition.clone());
            }
            if let Some(search) = &book.search_control {
                controls = controls.child(div().w(px(210.)).max_w_full().child(search.clone()));
            }
            root = root.child(controls);
        }

        if book.failed.load(Ordering::Acquire) {
            root = root.child(
                HikBanner::new(
                    "ticket-warning",
                    "The Ticket Book could not read or save all local data. Check your profile folder and available disk space.",
                )
                .tone(BannerTone::Warn),
            );
        }

        if groups.is_empty() {
            if book.query.is_empty() && book.filter == TicketFilter::All {
                return root.child(
                    div().id("ticket-empty").max_w(px(540.)).child(
                        box_office_marquee(
                            "BOX OFFICE  ·  TICKET BOOK",
                            "Your First Ticket Awaits",
                            Some(
                                "Watch 90% of a movie in FinSeerr to collect a torn stub. Resume later and your watched portions still count."
                                    .into(),
                            ),
                            t,
                        ),
                    ),
                );
            }
            return root.child(
                HikEmptyState::new("ticket-empty-filtered", "No matching tickets")
                    .description("Try switching the edition filter or clearing the search box."),
            );
        }

        // Paper scrapbook container with a subtle stitched spine on the left.
        let inner_width = (current_width - 44.).max(240.);
        let writing = book.writer.as_ref().is_some_and(|j| !j.is_finished());
        let gap = 16.;
        let (cols, raw_card_w) = crate::browse::dynamic_grid(inner_width, 301., 240., 460., gap);
        let card_w = if cols == 1 && inner_width.is_finite() && inner_width > 0. {
            inner_width.floor().max(240.)
        } else {
            raw_card_w
        };
        let card_h = (card_w * (plate::TORN_H / plate::TORN_W)).round();

        // Group visible cards chronologically by Month Year.
        let mut month_sections: Vec<(String, Vec<gpui::AnyElement>)> = Vec::new();
        for group in groups {
            let latest = group[0];
            let key = (latest.account.clone(), latest.key.clone());
            let open = book.expanded.contains(&key);
            let total_screenings = group.len();
            for (idx, &ticket) in group
                .iter()
                .take(if open { total_screenings } else { 1 })
                .enumerate()
            {
                let same_day = same_day_counts
                    .get(ticket.date.as_str())
                    .copied()
                    .unwrap_or(1);
                let stamp_kinds: Vec<StampKind> = ticket
                    .stamps(same_day)
                    .into_iter()
                    .map(|s| s.kind)
                    .collect();
                let dir = book
                    .dir
                    .as_deref()
                    .filter(|d| !writing || plate::path(d, ticket.serial).is_file());
                let serial = ticket.serial;
                let hover_t = book.hover_t.get(&serial).copied().unwrap_or(0.0);
                let lift_y = -4.5 * hover_t;
                let glow_color = if ticket.golden {
                    Hsla::from(rgb(GOLDEN_GLOW))
                } else if ticket.cinema {
                    Hsla::from(rgb(GOLD))
                } else {
                    t.slider_accent
                };
                let mut slot = div()
                    .id(format!("ticket-card-{}", ticket.serial))
                    .relative()
                    .w(px(card_w))
                    .h(px(card_h))
                    .flex_shrink_0()
                    .cursor_pointer()
                    .on_hover(cx.listener(move |v, hovered: &bool, _, cx| {
                        if *hovered {
                            v.tickets.hovered_serial = Some(serial);
                            v.tickets.hover_last = Instant::now();
                        } else if v.tickets.hovered_serial == Some(serial) {
                            v.tickets.hovered_serial = None;
                            v.tickets.hover_last = Instant::now();
                        }
                        cx.notify();
                    }))
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.open_ticket_modal(serial, same_day, w, cx);
                    }))
                    .when(hover_t > 0.01, |el| {
                        el.child(
                            div()
                                .absolute()
                                .left(px(14.))
                                .right(px(14.))
                                .top(px(12.))
                                .bottom(px(12.))
                                .rounded(px(12.))
                                .bg(glow_color.opacity(0.11 * hover_t))
                                .border_1()
                                .border_color(glow_color.opacity(0.32 * hover_t)),
                        )
                    })
                    .child(div().relative().w_full().h_full().mt(px(lift_y)).child(
                        ticket.torn_element(
                            dir,
                            book.sparkle_epoch,
                            stamp_kinds,
                            book.plates.clone(),
                        ),
                    ));
                if ticket.rating > 0 {
                    slot = slot.child(
                        div()
                            .absolute()
                            .bottom(px(8. - lift_y))
                            .right(px(12.))
                            .px(px(6.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(gpui::black().opacity(0.68))
                            .border_1()
                            .border_color(Hsla::from(rgb(GOLD)).opacity(0.45))
                            .text_role(TextRole::Caption, t)
                            .text_color(rgb(GOLD))
                            .child(format!("★ {}", ticket.rating)),
                    );
                }
                if total_screenings > 1 && idx == 0 {
                    let badge_label = if open {
                        format!("{total_screenings}× · Hide")
                    } else {
                        format!("{total_screenings}×")
                    };
                    let toggle_key = key.clone();
                    slot = slot.child(
                        div()
                            .absolute()
                            .top(px(6.))
                            .left(px(6.))
                            .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .child(
                                HikButton::new(
                                    format!("ticket-stack-{}", ticket.serial),
                                    badge_label,
                                )
                                .small(true)
                                .on_click(cx.listener(
                                    move |v, _, _, cx| {
                                        if !v.tickets.expanded.remove(&toggle_key) {
                                            v.tickets.expanded.insert(toggle_key.clone());
                                        }
                                        cx.notify();
                                    },
                                )),
                            ),
                    );
                }
                let trimmed_note = ticket.note.trim();
                let card_item: gpui::AnyElement = if trimmed_note.is_empty() {
                    slot.into_any_element()
                } else {
                    let is_light = t.id.is_light();
                    let bubble_bg = if is_light {
                        rgb(0xebe3d3)
                    } else {
                        rgb(0x1f1b16)
                    };
                    let bubble_ink = if is_light {
                        rgb(0x3a2f22)
                    } else {
                        rgb(0xe8dcc6)
                    };
                    let icon_col = if is_light { rgb(0x8a611b) } else { rgb(GOLD) };
                    let note_text = trimmed_note.to_owned();
                    let bubble = HikTooltip::new(note_text.clone()).attach(
                        div()
                            .id(format!("ticket-note-bubble-{}", ticket.serial))
                            .debug_selector(|| "ticket-note-bubble".into())
                            .max_w(px(card_w - 20.))
                            .ml(px(12.))
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(10.))
                            .bg(bubble_bg)
                            .border_1()
                            .border_color(Hsla::from(rgb(GOLD)).opacity(if is_light {
                                0.38
                            } else {
                                0.28
                            }))
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                gpui::svg()
                                    .data(COMMENT_ICON)
                                    .flex_shrink_0()
                                    .size(px(12.))
                                    .text_color(icon_col),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_role(TextRole::Caption, t)
                                    .text_color(bubble_ink)
                                    .child(note_text),
                            ),
                    );
                    div()
                        .w(px(card_w))
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(slot)
                        .child(bubble)
                        .into_any_element()
                };
                let heading = ticket.month_year();
                if let Some(last) = month_sections.last_mut()
                    && last.0 == heading
                {
                    last.1.push(card_item);
                } else {
                    month_sections.push((heading, vec![card_item]));
                }
            }
        }

        let is_light = t.id.is_light();
        let paper_bg = if is_light {
            rgb(0xf5f0e6)
        } else {
            rgb(0x131110)
        };
        let spine_col = Hsla::from(rgb(GOLD)).opacity(if is_light { 0.28 } else { 0.16 });
        let mut stats = vec![format!(
            "{total_count} {}",
            if total_count == 1 {
                "ticket"
            } else {
                "tickets"
            }
        )];
        if cinema_count > 0 {
            stats.push(format!("{cinema_count} Cinema"));
        }
        if golden_count > 0 {
            stats.push(format!("✦ {golden_count} Golden"));
        }

        let mut pages = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(22.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .text_role(TextRole::Caption, t)
                            .text_color(t.text_secondary)
                            .child(stats.join("  ·  ")),
                    )
                    .child(
                        div()
                            .text_role(TextRole::Caption, t)
                            .text_color(t.text_muted)
                            .child("Click any stub for stamps, rating & notes"),
                    ),
            );

        for (heading, cards) in month_sections {
            let mut rows = div().w_full().min_w_0().flex().flex_col().gap(px(gap));
            let mut iter = cards.into_iter();
            loop {
                let batch: Vec<_> = iter.by_ref().take(cols).collect();
                if batch.is_empty() {
                    break;
                }
                rows = rows.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_start()
                        .gap(px(gap))
                        .children(batch),
                );
            }
            pages = pages.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_role(TextRole::Eyebrow, t)
                                    .text_color(t.text_secondary)
                                    .child(heading),
                            )
                            .child(div().flex_1().h(px(1.)).bg(t.border_subtle)),
                    )
                    .child(rows),
            );
        }

        let scrapbook = div()
            .relative()
            .w_full()
            .min_w_0()
            .rounded(px(14.))
            .bg(paper_bg)
            .border_1()
            .border_color(t.border_subtle)
            .pl(px(26.))
            .pr(px(18.))
            .py(px(18.))
            .child(
                div()
                    .absolute()
                    .left(px(10.))
                    .top(px(14.))
                    .bottom(px(14.))
                    .w(px(2.))
                    .border_l_1()
                    .border_dashed()
                    .border_color(spine_col),
            )
            .child(pages);

        root.child(scrapbook)
    }
}

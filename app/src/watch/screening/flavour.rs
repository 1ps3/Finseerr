//! Cinema Mode theatre flavour: varied Ice Cream Break animations, opening
//! perforated ticket rip, seat stub assignment, and 35mm reel changeover cue.
use gpui::{Div, Hsla, div, prelude::*, px, relative, rgb, rgba, white};
use hik_gpui::motion::Curve;
use std::f32::consts::TAU;

/// Intermission backdrop personality rolled once per screening.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum BreakTheme {
    /// Classic softly bobbing ice cream cones and sundaes.
    #[default]
    Floaters,
    /// Treats raining from the top and bouncing along the bottom edge.
    RainBounce,
    /// One large ice cream cone bouncing off all four walls like a DVD screensaver.
    DvdBounce,
    /// Drive-in snack carousel slowly orbiting the intermission card.
    SnackCarousel,
    /// Popcorn and scoops popping upward from the bottom edge like a kettle.
    PopcornKettle,
    /// Vintage cinema marquee lights with a snack parade marching along the bottom.
    LobbyMarquee,
}

impl BreakTheme {
    pub(super) const ALL: [Self; 6] = [
        Self::Floaters,
        Self::RainBounce,
        Self::DvdBounce,
        Self::SnackCarousel,
        Self::PopcornKettle,
        Self::LobbyMarquee,
    ];

    pub(super) fn from_roll(sample: u128) -> Self {
        Self::ALL[(sample % Self::ALL.len() as u128) as usize]
    }

    pub(super) fn random() -> Self {
        Self::from_roll(uuid::Uuid::new_v4().as_u128())
    }

    pub(super) fn eyebrow(self, golden: bool) -> &'static str {
        if golden {
            return "✦  GOLDEN SCREENING  ·  ICE CREAM BREAK 🍦";
        }
        match self {
            Self::Floaters => "●  INTERMISSION  ·  ICE CREAM BREAK 🍦",
            Self::RainBounce => "●  INTERMISSION  ·  ICE CREAM FORECAST 🍨",
            Self::DvdBounce => "●  INTERMISSION  ·  WATCH THE CORNERS 🍦",
            Self::SnackCarousel => "●  INTERMISSION  ·  SNACK BAR ORBIT 🍿",
            Self::PopcornKettle => "●  INTERMISSION  ·  FRESH FROM THE KETTLE 🍿",
            Self::LobbyMarquee => "●  INTERMISSION  ·  LET’S ALL GO TO THE LOBBY 🍦",
        }
    }
}

/// Theatre auditorium & seat assigned for one Cinema Mode screening.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct SeatStub {
    pub(crate) screen: u8,
    pub(super) row: char,
    pub(super) seat: u8,
    pub(super) golden: bool,
}

impl Default for SeatStub {
    fn default() -> Self {
        Self {
            screen: 1,
            row: 'G',
            seat: 12,
            golden: false,
        }
    }
}

impl SeatStub {
    pub(super) fn from_roll(sample: u128, golden: bool) -> Self {
        let screen = crate::tickets::roll_cinema_number(sample);
        let (row, seat) = crate::tickets::roll_seat(sample, golden);
        Self {
            screen,
            row,
            seat,
            golden,
        }
    }

    pub(super) fn random(golden: bool) -> Self {
        Self::from_roll(uuid::Uuid::new_v4().as_u128(), golden)
    }

    pub(super) fn seat_code(self) -> String {
        crate::tickets::format_seat(self.row, self.seat)
    }

    pub(super) fn label(self) -> String {
        if self.golden {
            format!("GOLD CLASS  ·  ROW {}  ·  SEAT {}", self.row, self.seat)
        } else {
            format!(
                "SCREEN {}  ·  ROW {}  ·  SEAT {}",
                self.screen, self.row, self.seat
            )
        }
    }
}

/// Gravity-driven vertical height (`0.0` = top, `floor` = resting floor) for a
/// falling treat that hits the floor and executes three damped bounces.
fn rain_drop_position(cycle_t: f32, floor: f32) -> (f32, f32) {
    // Normalize into [0, 1) cycle:
    //   0.00..0.44: free-fall from -0.08 to floor
    //   0.44..0.68: bounce 1 (height 0.22)
    //   0.68..0.84: bounce 2 (height 0.095)
    //   0.84..0.95: bounce 3 (height 0.036)
    //   0.95..1.00: settle & fade out
    let u = cycle_t.rem_euclid(1.);
    if u < 0.44 {
        let p = u / 0.44;
        let y = -0.08 + (floor + 0.08) * p * p;
        let alpha = (p * 4.).clamp(0., 1.);
        (y, alpha)
    } else if u < 0.68 {
        let p = (u - 0.44) / 0.24;
        let arc = 4. * p * (1. - p);
        (floor - 0.22 * arc, 1.)
    } else if u < 0.84 {
        let p = (u - 0.68) / 0.16;
        let arc = 4. * p * (1. - p);
        (floor - 0.095 * arc, 1.)
    } else if u < 0.95 {
        let p = (u - 0.84) / 0.11;
        let arc = 4. * p * (1. - p);
        (floor - 0.036 * arc, 1.)
    } else {
        let fade = 1. - ((u - 0.95) / 0.05).clamp(0., 1.);
        (floor, fade)
    }
}

/// Triangle-wave reflection on `[lo, hi]` plus the total number of wall hits.
fn reflect_axis(distance: f32, lo: f32, hi: f32) -> (f32, u32) {
    let span = (hi - lo).max(0.001);
    let steps = distance.max(0.) / span;
    let hits = steps.floor() as u32;
    let frac = steps.fract();
    let pos = if hits.is_multiple_of(2) {
        lo + frac * span
    } else {
        hi - frac * span
    };
    (pos, hits)
}

#[derive(Clone, Copy, Debug)]
pub(super) struct DvdState {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) bounces: u32,
    pub(super) corner_flash: f32,
}

pub(super) fn dvd_position(elapsed_secs: f32) -> DvdState {
    let t = if elapsed_secs.is_finite() {
        elapsed_secs.max(0.)
    } else {
        0.
    };
    let (lo_x, hi_x) = (0.04_f32, 0.90_f32);
    let (lo_y, hi_y) = (0.06_f32, 0.84_f32);
    // Slightly irrational velocity ratio so the cone sweeps every quadrant and
    // periodically threatens (and hits!) exact corners.
    let vx = 0.215;
    let vy = 0.167;
    let (x, hx) = reflect_axis(0.18 + t * vx, lo_x, hi_x);
    let (y, hy) = reflect_axis(0.24 + t * vy, lo_y, hi_y);
    let edge_dx = (x - lo_x).min(hi_x - x);
    let edge_dy = (y - lo_y).min(hi_y - y);
    let corner_dist = edge_dx.max(edge_dy);
    let corner_flash = if corner_dist < 0.045 {
        1. - (corner_dist / 0.045)
    } else {
        0.
    };
    DvdState {
        x,
        y,
        bounces: hx.saturating_add(hy),
        corner_flash,
    }
}

/// Render the chosen Ice Cream Break decorative layer behind the intermission card.
pub(super) fn paint_break_layer(
    mut layer: Div,
    theme: BreakTheme,
    elapsed_secs: f32,
    opacity: f32,
    reduced_motion: bool,
) -> Div {
    let t = if reduced_motion {
        0.0
    } else if elapsed_secs.is_finite() {
        elapsed_secs.max(0.0)
    } else {
        0.0
    };
    match theme {
        BreakTheme::Floaters => {
            let phase = t * 1.15;
            let floaters: [(&str, f32, f32, f32, f32, f32); 6] = [
                ("🍦", 0.14, 0.22, 30., 0.34, 0.0),
                ("🍨", 0.84, 0.20, 28., 0.30, 1.1),
                ("🍧", 0.10, 0.72, 26., 0.26, 2.2),
                ("🍦", 0.88, 0.70, 32., 0.32, 3.3),
                ("🍨", 0.24, 0.84, 22., 0.22, 4.4),
                ("🍧", 0.76, 0.82, 24., 0.24, 5.5),
            ];
            for (glyph, rx, ry, size, alpha, offset) in floaters {
                let bob = (phase + offset).sin() * 8.0;
                layer = layer.child(
                    div()
                        .absolute()
                        .left(relative(rx))
                        .top(relative(ry))
                        .mt(px(bob))
                        .text_size(px(size))
                        .opacity(alpha * opacity)
                        .child(glyph),
                );
            }
        }
        BreakTheme::RainBounce => {
            let drops: [(&str, f32, f32, f32, f32, f32); 14] = [
                ("🍦", 0.05, 0.23, 0.05, 28., 0.42),
                ("🍨", 0.12, 0.19, 0.41, 24., 0.36),
                ("🍧", 0.19, 0.25, 0.78, 26., 0.38),
                ("🧁", 0.27, 0.21, 0.22, 22., 0.32),
                ("🍦", 0.35, 0.24, 0.63, 25., 0.34),
                ("🍨", 0.44, 0.18, 0.11, 22., 0.26),
                ("🍧", 0.54, 0.22, 0.52, 24., 0.26),
                ("🍦", 0.63, 0.26, 0.87, 26., 0.34),
                ("🧁", 0.71, 0.20, 0.33, 24., 0.36),
                ("🍨", 0.79, 0.24, 0.69, 28., 0.40),
                ("🍦", 0.86, 0.21, 0.16, 30., 0.44),
                ("🍧", 0.92, 0.25, 0.58, 26., 0.38),
                ("🍨", 0.09, 0.17, 0.90, 22., 0.30),
                ("🍦", 0.82, 0.18, 0.47, 24., 0.32),
            ];
            let floor = 0.88;
            for (idx, (glyph, rx, speed, offset, size, alpha)) in drops.into_iter().enumerate() {
                let cycle = if reduced_motion {
                    // Calm frozen rain snapshot scattered across air and floor.
                    (offset + 0.31).fract()
                } else {
                    t * speed + offset
                };
                let (ry, drop_alpha) = rain_drop_position(cycle, floor);
                let drift = if reduced_motion {
                    0.
                } else {
                    (cycle * TAU + idx as f32).sin() * 6.
                };
                layer = layer.child(
                    div()
                        .absolute()
                        .left(relative(rx))
                        .top(relative(ry))
                        .ml(px(drift))
                        .text_size(px(size))
                        .opacity(alpha * drop_alpha * opacity)
                        .child(glyph),
                );
            }
        }
        BreakTheme::DvdBounce => {
            let dvd = dvd_position(if reduced_motion { 2.4 } else { t });
            let palette: [u32; 6] = [
                0xf6c453, // golden vanilla
                0xf472b6, // strawberry
                0x34d399, // mint choc
                0x38bdf8, // blue moon
                0xc084fc, // taro
                0xfb923c, // mango sorbet
            ];
            let glow_rgb = palette[(dvd.bounces as usize) % palette.len()];
            let glow = Hsla::from(rgb(glow_rgb));
            let halo = div()
                .absolute()
                .left(relative(dvd.x))
                .top(relative(dvd.y))
                .w(px(84.))
                .h(px(84.))
                .rounded_full()
                .bg(glow.opacity((0.18 + 0.26 * dvd.corner_flash) * opacity))
                .border_1()
                .border_color(glow.opacity((0.36 + 0.5 * dvd.corner_flash) * opacity))
                .flex()
                .items_center()
                .justify_center()
                .child(div().text_size(px(50.)).opacity(0.92 * opacity).child("🍦"));
            layer = layer.child(halo);
            if dvd.corner_flash > 0.05 {
                for (dx, dy) in [(-24., -20.), (66., -18.), (-22., 62.), (64., 60.)] {
                    layer = layer.child(
                        div()
                            .absolute()
                            .left(relative(dvd.x))
                            .top(relative(dvd.y))
                            .ml(px(dx))
                            .mt(px(dy))
                            .text_size(px(22.))
                            .opacity(dvd.corner_flash * opacity)
                            .child("✨"),
                    );
                }
            }
        }
        BreakTheme::SnackCarousel => {
            let snacks = ["🍦", "🍿", "🍨", "🥤", "🍧", "🍫", "🥨", "🧁"];
            let count = snacks.len() as f32;
            for (i, glyph) in snacks.into_iter().enumerate() {
                let angle = (i as f32 / count) * TAU + t * 0.36;
                let rx = 0.48 + 0.39 * angle.cos();
                let ry = 0.46 + 0.36 * angle.sin();
                let depth = 0.5 + 0.5 * angle.sin();
                let size = 24. + 12. * depth;
                let alpha = (0.24 + 0.24 * depth) * opacity;
                layer = layer.child(
                    div()
                        .absolute()
                        .left(relative(rx))
                        .top(relative(ry))
                        .text_size(px(size))
                        .opacity(alpha)
                        .child(glyph),
                );
            }
        }
        BreakTheme::PopcornKettle => {
            let kernels: [(&str, f32, f32, f32, f32, f32, f32); 12] = [
                ("🍿", 0.08, 0.05, 0.34, 0.02, 0.72, 26.),
                ("🍦", 0.16, 0.04, 0.28, 0.29, 0.64, 30.),
                ("🍿", 0.25, -0.06, 0.38, 0.55, 0.78, 24.),
                ("🍨", 0.33, -0.03, 0.30, 0.81, 0.60, 26.),
                ("🍿", 0.44, 0.06, 0.35, 0.17, 0.56, 22.),
                ("🍧", 0.56, -0.05, 0.31, 0.44, 0.58, 24.),
                ("🍿", 0.66, 0.04, 0.37, 0.71, 0.74, 26.),
                ("🍦", 0.74, -0.04, 0.29, 0.12, 0.68, 30.),
                ("🍿", 0.82, -0.07, 0.36, 0.38, 0.76, 26.),
                ("🍨", 0.89, -0.05, 0.32, 0.64, 0.66, 28.),
                ("🍿", 0.12, 0.07, 0.33, 0.86, 0.62, 22.),
                ("🍿", 0.86, -0.03, 0.39, 0.23, 0.64, 24.),
            ];
            for (glyph, start_x, drift_x, speed, offset, peak_h, size) in kernels {
                let u = if reduced_motion {
                    0.35 + (offset * 0.4)
                } else {
                    (t * speed + offset).rem_euclid(1.)
                };
                // Parabolic pop arc launching from y = 0.98 up to (0.98 - peak_h) and back.
                let arc = 4. * u * (1. - u);
                let ry = 0.98 - peak_h * arc;
                let rx = (start_x + drift_x * u).clamp(0.03, 0.93);
                let alpha = (arc * 1.8).clamp(0., 1.) * 0.42 * opacity;
                layer = layer.child(
                    div()
                        .absolute()
                        .left(relative(rx))
                        .top(relative(ry))
                        .text_size(px(size))
                        .opacity(alpha)
                        .child(glyph),
                );
            }
        }
        BreakTheme::LobbyMarquee => {
            // Chasing warm cinema marquee bulbs along top and bottom edges.
            let bulbs = 22usize;
            let step = if reduced_motion {
                0usize
            } else {
                (t * 3.5).floor() as usize
            };
            for row_y in [0.035_f32, 0.945_f32] {
                for i in 0..bulbs {
                    let rx = 0.04 + (i as f32 / (bulbs - 1) as f32) * 0.92;
                    let lit = (i + step).is_multiple_of(3);
                    let bulb_color = if lit { rgb(0xffe082) } else { rgb(0x8c6220) };
                    let bulb_alpha = if lit { 0.82 } else { 0.30 };
                    layer = layer.child(
                        div()
                            .absolute()
                            .left(relative(rx))
                            .top(relative(row_y))
                            .w(px(if lit { 7. } else { 5. }))
                            .h(px(if lit { 7. } else { 5. }))
                            .rounded_full()
                            .bg(Hsla::from(bulb_color).opacity(bulb_alpha * opacity)),
                    );
                }
            }
            // Cheerful parade of lobby treats marching left-to-right near the bottom.
            let parade = ["🍦", "🍿", "🍨", "🥤", "🍧", "🍫", "🥨", "🧁"];
            for (i, glyph) in parade.into_iter().enumerate() {
                let offset = i as f32 / parade.len() as f32;
                let rx = if reduced_motion {
                    0.08 + offset * 0.84
                } else {
                    (offset + t * 0.065).rem_euclid(1.12) - 0.06
                };
                let hop = if reduced_motion {
                    0.
                } else {
                    ((t * 5.2 + i as f32 * 0.9).sin().abs()) * -7.
                };
                let edge_fade = (rx / 0.08).min((1.02 - rx) / 0.08).clamp(0., 1.);
                layer = layer.child(
                    div()
                        .absolute()
                        .left(relative(rx))
                        .top(relative(0.84))
                        .mt(px(hop))
                        .text_size(px(28.))
                        .opacity(0.46 * edge_fade * opacity)
                        .child(glyph),
                );
            }
        }
    }
    layer
}

/// Duration of the opening cinema ticket rip animation (seconds).
pub(super) const TICKET_RIP_DURATION: f32 = 2.45;
pub(super) const TICKET_RIP_REDUCED_DURATION: f32 = 1.45;

pub(super) type TicketRipState = crate::tickets::TicketRipPose;

fn smoothstep(a: f32, b: f32, x: f32) -> f32 {
    let t = ((x - a) / (b - a)).clamp(0., 1.);
    t * t * (3. - 2. * t)
}

fn ease_out_cubic(x: f32) -> f32 {
    let t = x.clamp(0., 1.);
    1. - (1. - t).powi(3)
}

fn ease_in_out_cubic(x: f32) -> f32 {
    let t = x.clamp(0., 1.);
    if t < 0.5 {
        4. * t * t * t
    } else {
        1. - (-2. * t + 2.).powi(3) * 0.5
    }
}

fn ease_out_back(x: f32, s: f32) -> f32 {
    let t = x.clamp(0., 1.) - 1.;
    1. + (s + 1.) * t * t * t + s * t * t
}

/// Perforation tooth micro-resistance: slight organic ripple as teeth snap down the seam.
fn tooth_rip_progress(u: f32) -> f32 {
    let t = u.clamp(0., 1.);
    let base = t.powf(0.88);
    let ripple =
        (base * 14. * std::f32::consts::TAU).sin() * (0.012 * (base * std::f32::consts::PI).sin());
    (base + ripple).clamp(0., 1.)
}

pub(super) fn eval_ticket_rip(
    style: crate::tickets::TicketRipStyle,
    elapsed: f32,
    reduced_motion: bool,
) -> TicketRipState {
    use crate::tickets::TicketRipStyle;
    let t = if elapsed.is_finite() {
        elapsed.max(0.)
    } else {
        0.
    };
    if reduced_motion {
        let done = t >= TICKET_RIP_REDUCED_DURATION;
        let op = if done {
            0.
        } else if t < 0.2 {
            t / 0.2
        } else if t > 1.15 {
            1. - (t - 1.15) / 0.30
        } else {
            1.
        }
        .clamp(0., 1.);
        let torn = t >= 0.45;
        return TicketRipState {
            style,
            elapsed: t,
            card_opacity: op,
            rip_progress: if torn { 1. } else { 0. },
            tear_start: 0.45,
            tear_end: 0.45,
            fleck_boost: 0.,
            show_spark: false,
            main_dx: 0.,
            main_dy: 0.,
            main_rot_deg: 0.,
            stub_dx: if torn { 26. } else { 0. },
            stub_dy: if torn { 14. } else { 0. },
            stub_rot_deg: 0.,
            stub_curl_u: 0.,
            stub_opacity: if torn { 0.35 * op } else { op }.clamp(0., 1.),
            done,
        };
    }

    let pi = std::f32::consts::PI;
    match style {
        TicketRipStyle::HingeTear => {
            let enter = ease_out_back(t / 0.36, 0.9);
            let enter_op = smoothstep(0., 0.24, t);
            let exit = 1. - smoothstep(1.82, TICKET_RIP_DURATION, t);
            let op = (enter_op * exit).clamp(0., 1.);
            let tension = smoothstep(0.40, 0.52, t) * (1. - smoothstep(0.52, 0.62, t));
            let rip_raw = ((t - 0.52) / 0.52).clamp(0., 1.);
            let rip = tooth_rip_progress(rip_raw);
            let free_t = (t - 1.04).max(0.);
            let snap_kick = if free_t > 0. {
                (-free_t * 7.5).exp() * (free_t * 18.).sin()
            } else {
                0.
            };
            let main_rot = if rip_raw < 1. {
                -2.4 * (rip * pi * 0.85).sin() - 0.7 * tension
            } else {
                -0.9 + snap_kick * 1.4
            };
            let main_dx = -6. * (rip * pi).sin()
                - if free_t > 0. {
                    5. * ease_out_cubic(free_t / 0.24)
                } else {
                    0.
                }
                - 2. * tension;
            let main_dy = (1. - enter) * 26. + (1. - exit) * -14. + 3. * (rip * pi).sin();
            let stub_fade = 1. - smoothstep(1.26, 1.82, t);
            let u_free = (free_t / 0.76).clamp(0., 1.);
            let hinge_deg = 13.5 * rip.powf(1.08) + 1.2 * tension;
            let stub_rot = if rip_raw < 1. {
                hinge_deg
            } else {
                13.5 + 18. * ease_out_cubic(u_free)
            };
            let stub_dx = main_dx
                + 2. * tension
                + if rip_raw < 1. {
                    3. * rip
                } else {
                    3. + 64. * ease_out_cubic(u_free)
                };
            let stub_dy = main_dy
                + if rip_raw < 1. {
                    3. * rip * rip
                } else {
                    3. + 22. * u_free + 112. * u_free * u_free
                };
            TicketRipState {
                style,
                elapsed: t,
                card_opacity: op,
                rip_progress: rip,
                tear_start: 0.52,
                tear_end: 1.04,
                fleck_boost: 1.0,
                show_spark: false,
                main_dx,
                main_dy,
                main_rot_deg: main_rot,
                stub_dx,
                stub_dy,
                stub_rot_deg: stub_rot,
                stub_curl_u: 0.,
                stub_opacity: (op * stub_fade).clamp(0., 1.),
                done: t >= TICKET_RIP_DURATION,
            }
        }
        TicketRipStyle::PeelAndCurl => {
            let enter = ease_out_cubic(t / 0.36);
            let exit = 1. - smoothstep(1.85, TICKET_RIP_DURATION, t);
            let op = (smoothstep(0., 0.22, t) * exit).clamp(0., 1.);
            let pre_lift = smoothstep(0.38, 0.52, t);
            let rip_raw = ((t - 0.52) / 0.54).clamp(0., 1.);
            let rip = tooth_rip_progress(rip_raw);
            let free_t = (t - 1.06).max(0.);
            let main_dx = -4. * (rip * pi).sin();
            let main_dy = (1. - enter) * 20. + (1. - exit) * -12.;
            let main_rot = -1.5 * (rip * pi).sin()
                - if free_t > 0. {
                    0.5 * (-free_t * 5.).exp()
                } else {
                    0.
                };
            let stub_fade = 1. - smoothstep(1.30, 1.88, t);
            let u_free = (free_t / 0.82).clamp(0., 1.);
            let sway = (free_t * 9.0).sin() * (-free_t * 2.2).exp();
            // Continuous 0..=1 curl timeline mapping directly to the 24 pre-baked PeelAndCurl frames:
            //   0.00..0.08 = subtle corner pre-lift
            //   0.08..0.60 = progressive 3D cardstock peel down the perforation
            //   0.60..1.00 = uncurl + gentle fluttering sway
            let curl_u = if rip_raw <= 0. {
                0.08 * pre_lift
            } else if rip_raw < 1. {
                0.08 + 0.52 * rip
            } else {
                0.60 + 0.40 * u_free
            };
            let (stub_dx, stub_dy, stub_rot) = if rip_raw < 1. {
                (main_dx + 4. * rip, main_dy + 2. * rip, 12. * rip)
            } else {
                (
                    main_dx + 4. + 64. * ease_out_cubic(u_free) + sway * 14.,
                    main_dy + 2. + 108. * u_free.powf(1.45),
                    12. + 12. * u_free + sway * 13.,
                )
            };
            TicketRipState {
                style,
                elapsed: t,
                card_opacity: op,
                rip_progress: rip,
                tear_start: 0.52,
                tear_end: 1.06,
                fleck_boost: 0.8,
                show_spark: false,
                main_dx,
                main_dy,
                main_rot_deg: main_rot,
                stub_dx,
                stub_dy,
                stub_rot_deg: stub_rot,
                stub_curl_u: curl_u.clamp(0., 1.),
                stub_opacity: (op * stub_fade).clamp(0., 1.),
                done: t >= TICKET_RIP_DURATION,
            }
        }
        TicketRipStyle::CounterSnap => {
            let enter = ease_out_back(t / 0.30, 1.15);
            let exit = 1. - smoothstep(1.78, TICKET_RIP_DURATION, t);
            let op = (smoothstep(0., 0.18, t) * exit).clamp(0., 1.);
            let windup = smoothstep(0.38, 0.50, t) * (1. - smoothstep(0.50, 0.58, t));
            let rip_raw = ((t - 0.51) / 0.36).clamp(0., 1.);
            let rip = tooth_rip_progress(rip_raw);
            let free_t = (t - 0.87).max(0.);
            let spring = if free_t > 0. {
                (-free_t * 8.5).exp() * (free_t * 22.).cos()
            } else {
                0.
            };
            let main_rot = if rip_raw < 1. {
                1.0 * windup - 3.2 * ease_in_out_cubic(rip)
            } else {
                -0.9 - 2.3 * spring
            };
            let main_dx = 4. * windup
                - 12. * ease_out_cubic(rip)
                - if free_t > 0. {
                    4. * (1. - (-free_t * 6.).exp())
                } else {
                    0.
                };
            let main_dy =
                (1. - enter) * 26. + (1. - exit) * -12. - 5. * (rip * pi).sin() + 3. * spring;
            let stub_fade = 1. - smoothstep(1.08, 1.56, t);
            let u_free = (free_t / 0.68).clamp(0., 1.);
            let stub_rot = if rip_raw < 1. {
                14. * ease_in_out_cubic(rip) - 1.5 * windup
            } else {
                14. + 24. * ease_out_cubic(u_free)
            };
            let stub_dx = main_dx
                + if rip_raw < 1. {
                    10. * rip
                } else {
                    10. + 92. * ease_out_cubic(u_free)
                };
            let stub_dy = main_dy
                + if rip_raw < 1. {
                    14. * ease_in_out_cubic(rip) - 3. * windup
                } else {
                    14. + 40. * u_free + 125. * u_free * u_free
                };
            TicketRipState {
                style,
                elapsed: t,
                card_opacity: op,
                rip_progress: rip,
                tear_start: 0.51,
                tear_end: 0.87,
                fleck_boost: 1.35,
                show_spark: false,
                main_dx,
                main_dy,
                main_rot_deg: main_rot,
                stub_dx,
                stub_dy,
                stub_rot_deg: stub_rot,
                stub_curl_u: 0.,
                stub_opacity: (op * stub_fade).clamp(0., 1.),
                done: t >= TICKET_RIP_DURATION,
            }
        }
        TicketRipStyle::ClassicGlint => {
            let enter = ease_out_cubic(t / 0.34);
            let exit = 1. - smoothstep(1.78, TICKET_RIP_DURATION, t);
            let op = (smoothstep(0., 0.24, t) * exit).clamp(0., 1.);
            let rip_raw = ((t - 0.52) / 0.53).clamp(0., 1.);
            let rip = tooth_rip_progress(rip_raw);
            let free_t = (t - 1.05).max(0.);
            let u_free = (free_t / 0.68).clamp(0., 1.);
            let main_dx = -3. * (rip * pi).sin();
            let main_dy = (1. - enter) * 20. + (1. - exit) * -10.;
            let main_rot = -0.9 * (rip * pi).sin();
            let stub_fade = 1. - smoothstep(1.18, 1.74, t);
            let stub_rot = if rip_raw < 1. {
                4.5 * rip.powf(1.2)
            } else {
                4.5 + 7.5 * ease_out_cubic(u_free)
            };
            let stub_dx = main_dx
                + if rip_raw < 1. {
                    18. * rip
                } else {
                    18. + 46. * ease_out_cubic(u_free)
                };
            let stub_dy = main_dy
                + if rip_raw < 1. {
                    6. * rip * rip
                } else {
                    6. + 18. * u_free + 72. * u_free * u_free
                };
            TicketRipState {
                style,
                elapsed: t,
                card_opacity: op,
                rip_progress: rip,
                tear_start: 0.52,
                tear_end: 1.05,
                fleck_boost: 0.55,
                show_spark: true,
                main_dx,
                main_dy,
                main_rot_deg: main_rot,
                stub_dx,
                stub_dy,
                stub_rot_deg: stub_rot,
                stub_curl_u: 0.,
                stub_opacity: (op * stub_fade).clamp(0., 1.),
                done: t >= TICKET_RIP_DURATION,
            }
        }
    }
}

/// Duration of a vintage cinema policy slide shown between pre-show trailers.
pub(super) const LOBBY_SLIDE_DURATION: f32 = 3.0;
pub(super) const LOBBY_SLIDE_REDUCED_DURATION: f32 = 1.6;

const LOBBY_SLIDES: [(&str, &str); 6] = [
    (
        "Please Silence Your Phones",
        "No spoilers in the lobby. Next preview begins shortly.",
    ),
    (
        "Please Do Not Feed the Projectionist",
        "Fresh reels are threaded by hand between features.",
    ),
    (
        "Refreshments Available at Intermission",
        "Ice cream and popcorn await during your mid-feature break.",
    ),
    (
        "No Spoilers in the Lobby",
        "Keep plot twists hushed until the house lights come back up.",
    ),
    (
        "Exits Are Located on Both Sides",
        "Please look around and locate the nearest snack bar.",
    ),
    (
        "Sit Back, Relax & Enjoy the Show",
        "Dimming the house lights for our next presentation.",
    ),
];

pub(super) fn lobby_slide_duration(reduced_motion: bool) -> f32 {
    if reduced_motion {
        LOBBY_SLIDE_REDUCED_DURATION
    } else {
        LOBBY_SLIDE_DURATION
    }
}

/// Vintage framed pre-show policy slide shown briefly between Cinema Mode trailers.
pub(super) fn lobby_slide_overlay(
    index: usize,
    elapsed: f32,
    golden: bool,
    reduced_motion: bool,
    corner_radius: f32,
) -> Div {
    let dur = lobby_slide_duration(reduced_motion);
    let t = if elapsed.is_finite() {
        elapsed.clamp(0., dur)
    } else {
        0.
    };
    let opacity = if reduced_motion {
        1.
    } else {
        let fade_in = Curve::MaterialInOut.eval((t / 0.35).clamp(0., 1.));
        let fade_out = 1. - Curve::MaterialInOut.eval(((t - (dur - 0.40)) / 0.40).clamp(0., 1.));
        (fade_in * fade_out).clamp(0., 1.)
    };
    let (title, subtitle) = LOBBY_SLIDES[index % LOBBY_SLIDES.len()];
    let accent = if golden { 0xffdf78 } else { 0xe7c78c };
    let border = Hsla::from(rgb(accent)).opacity(0.45);
    div()
        .debug_selector(|| "cinema-lobby-slide".into())
        .absolute()
        .inset_0()
        .when(corner_radius > 0., |el| el.rounded(px(corner_radius)))
        .bg(rgb(if golden { 0x160e03 } else { 0x0b0714 }))
        .flex()
        .items_center()
        .justify_center()
        .p(px(28.))
        .child(
            div()
                .opacity(opacity)
                .w_full()
                .max_w(px(500.))
                .rounded(px(14.))
                .bg(rgba(0x100c18d9))
                .border_1()
                .border_color(border)
                .p(px(8.))
                .child(
                    div()
                        .w_full()
                        .rounded(px(10.))
                        .border_1()
                        .border_color(Hsla::from(rgb(accent)).opacity(0.26))
                        .px(px(28.))
                        .py(px(26.))
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .text_size(px(10.5))
                                .text_color(rgb(accent))
                                .child(if golden {
                                    "✦  FINSEERR GOLDEN CINEMA  ·  PRE-SHOW  ✦"
                                } else {
                                    "FINSEERR CINEMA  ·  PRE-SHOW"
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(22.))
                                .text_color(rgb(0xfff5dc))
                                .text_center()
                                .child(title),
                        )
                        .child(
                            div()
                                .text_size(px(13.))
                                .text_color(rgb(0xc8baa0))
                                .text_center()
                                .child(subtitle),
                        ),
                ),
        )
}

/// Classic 35mm cinema reel changeover cue mark ("cigarette burn") flashing
/// briefly in the top-right corner right before an Ice Cream Break begins.
pub(super) fn reel_changeover_mark(seconds_to_break: f64) -> Option<Div> {
    if !seconds_to_break.is_finite() {
        return None;
    }
    let cue =
        (0.90..=1.15).contains(&seconds_to_break) || (0.20..=0.45).contains(&seconds_to_break);
    if !cue {
        return None;
    }
    Some(
        div()
            .debug_selector(|| "reel-changeover-cue".into())
            .absolute()
            .top(px(22.))
            .right(px(26.))
            .w(px(14.))
            .h(px(14.))
            .rounded_full()
            .bg(rgba(0x0c0c1088))
            .border_2()
            .border_color(white().opacity(0.42)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn break_theme_roll_covers_every_variant() {
        let mut seen = Vec::new();
        for n in 0..BreakTheme::ALL.len() as u128 {
            let theme = BreakTheme::from_roll(n);
            assert!(!seen.contains(&theme));
            seen.push(theme);
            assert!(!theme.eyebrow(false).is_empty());
            assert!(theme.eyebrow(true).contains("GOLDEN"));
        }
        assert_eq!(seen.len(), BreakTheme::ALL.len());
    }

    #[test]
    fn rain_bounce_and_dvd_physics_stay_within_viewport_bounds() {
        for i in 0..200 {
            let u = i as f32 / 100.;
            let (y, alpha) = rain_drop_position(u, 0.88);
            assert!(y.is_finite() && (-0.09..=0.89).contains(&y), "y={y}");
            assert!((0.0..=1.0).contains(&alpha), "alpha={alpha}");
        }
        let mut max_bounces = 0;
        for step in 0..300 {
            let dvd = dvd_position(step as f32 * 0.25);
            assert!((0.04..=0.90).contains(&dvd.x), "x={}", dvd.x);
            assert!((0.06..=0.84).contains(&dvd.y), "y={}", dvd.y);
            assert!((0.0..=1.0).contains(&dvd.corner_flash));
            max_bounces = max_bounces.max(dvd.bounces);
        }
        assert!(max_bounces >= 10, "DVD ice cream should bounce off walls");
    }

    #[test]
    fn ticket_rip_tears_stub_away_and_finishes_cleanly() {
        use crate::tickets::TicketRipStyle;
        let seat = SeatStub::from_roll(42, false);
        assert!(seat.label().contains("SCREEN"));
        assert!(SeatStub::from_roll(0, true).label().contains("GOLD CLASS"));

        let mut rolled = std::collections::HashSet::new();
        for i in 0u128..64 {
            rolled.insert(TicketRipStyle::from_roll(i << 24));
        }
        assert_eq!(rolled.len(), TicketRipStyle::ALL.len());

        for style in TicketRipStyle::ALL {
            let start = eval_ticket_rip(style, 0.1, false);
            assert!(
                start.card_opacity > 0. && start.rip_progress == 0. && !start.done,
                "{style:?}"
            );
            let mid = eval_ticket_rip(style, 0.78, false);
            assert!(mid.rip_progress > 0.3, "{style:?} mid={mid:?}");
            let post = eval_ticket_rip(style, 1.28, false);
            assert!(
                post.rip_progress >= 0.99 && post.stub_dx > 12. && post.stub_dy > 8.,
                "{style:?} post={post:?}"
            );
            let end = eval_ticket_rip(style, TICKET_RIP_DURATION + 0.1, false);
            assert!(end.done && end.card_opacity == 0., "{style:?}");

            let rm_mid = eval_ticket_rip(style, 0.6, true);
            assert!(rm_mid.rip_progress == 1. && rm_mid.stub_dx > 0. && !rm_mid.done);
            let rm_end = eval_ticket_rip(style, TICKET_RIP_REDUCED_DURATION + 0.1, true);
            assert!(rm_end.done && rm_end.card_opacity == 0.);
        }
    }

    #[test]
    fn reel_changeover_cue_flashes_only_right_before_intermission() {
        assert!(reel_changeover_mark(5.0).is_none());
        assert!(reel_changeover_mark(1.0).is_some());
        assert!(reel_changeover_mark(0.7).is_none());
        assert!(reel_changeover_mark(0.3).is_some());
        assert!(reel_changeover_mark(-0.1).is_none());
    }

    #[test]
    fn lobby_slides_handle_bounds_cleanly() {
        assert!(lobby_slide_duration(false) > lobby_slide_duration(true));
        for i in 0..LOBBY_SLIDES.len() {
            let _ = lobby_slide_overlay(i, 1.0, i % 2 == 0, false, 9.);
            let _ = lobby_slide_overlay(i, 0.5, i % 2 == 1, true, 0.);
        }
    }
}

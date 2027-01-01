//! Shared FinSeerr actions. HIK owns focus, press tracking and activation.
use gpui::{SharedString, px, rgba};
use hik_gpui::{
    design::Shadow,
    widgets::{ButtonFace, ButtonVariant, Color, HikButton, HikTooltip, Radius},
};

pub(crate) fn icon_button(
    id: impl Into<SharedString>,
    label: &'static str,
    icon: &'static [u8],
) -> HikButton {
    HikButton::new(id, label)
        .icon(icon)
        .tooltip(HikTooltip::new(label))
}

/// Episode actions share the contrast and geometry of the badge over the still.
pub(crate) fn episode_action(
    id: impl Into<SharedString>,
    icon: &'static [u8],
    label: &'static str,
    aria: String,
) -> HikButton {
    icon_button(id, label, icon).aria_label(aria).face(
        ButtonFace::new()
            .height(px(24.))
            .icon_size(px(13.))
            .radius(Radius::Rounded(px(6.)))
            .fill(Color::Theme(|_| rgba(0x0b0c12c8).into()))
            .hover_fill(Color::Theme(|_| rgba(0x1c1f2be6).into()))
            .border_color(Color::Theme(|_| gpui::white().opacity(0.16)))
            .hover_border_color(Color::Theme(|_| gpui::white().opacity(0.32)))
            .text_color(Color::Hex(0xffffff))
            .shadow(Shadow::NONE),
    )
}

pub(crate) fn watchlist(id: &'static str, saved: bool, show_label: bool) -> HikButton {
    let (label, glyph) = if saved {
        (
            "In watchlist",
            include_bytes!("../../artwork/phosphor/check-circle.svg") as &[u8],
        )
    } else {
        (
            "Add to watchlist",
            include_bytes!("../../artwork/phosphor/plus.svg") as &[u8],
        )
    };
    let button = if show_label {
        HikButton::new(id, label).leading_icon(glyph)
    } else {
        icon_button(id, label, glyph)
    };
    button.toggled(saved).variant(if saved {
        ButtonVariant::Active
    } else {
        ButtonVariant::Default
    })
}

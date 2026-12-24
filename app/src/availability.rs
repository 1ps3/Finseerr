//! Compact media state indicators shared by Discovery and filmography cards.
use super::*;
fn glyph(status: &str) -> (&'static [u8], u32) {
    match status.split_whitespace().next().unwrap_or_default() {
        "Partially" | "Partial" => (
            include_bytes!("../../artwork/phosphor/circle-half.svg"),
            0xffd17a,
        ),
        "In" | "Available" => (
            include_bytes!("../../artwork/phosphor/check-circle.svg"),
            0x71f2c3,
        ),
        "Processing" => (
            include_bytes!("../../artwork/phosphor/hourglass-medium.svg"),
            0x79d6ff,
        ),
        "Requested" | "Pending" => (include_bytes!("../../artwork/phosphor/clock.svg"), 0xd5b3ff),
        "Blocked" | "Declined" => (
            include_bytes!("../../artwork/phosphor/prohibit.svg"),
            0xff908d,
        ),
        _ => (
            include_bytes!("../../artwork/phosphor/question.svg"),
            0xe1e4ea,
        ),
    }
}
pub(crate) fn badge(status: &str) -> impl IntoElement + use<> {
    let (icon, tint) = glyph(status);
    HikTooltip::new(status.to_owned()).attach(
        div()
            .id("availability")
            .size(px(24.))
            .rounded(px(6.))
            .bg(gpui::black().opacity(0.76))
            .border_1()
            .border_color(gpui::white().opacity(0.16))
            .flex()
            .items_center()
            .justify_center()
            .child(
                gpui::svg()
                    .data(icon)
                    .size(px(14.))
                    .text_color(gpui::rgb(tint)),
            ),
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn statuses_use_distinct_symbols_including_uhd_variants() {
        let icons = [
            "Partially available on Seerr",
            "Available on Seerr",
            "Processing",
            "Requested",
            "Blocked on Seerr",
            "Unverified",
        ];
        for (i, label) in icons.iter().enumerate() {
            assert_eq!(glyph(label), glyph(&format!("{label} (4K)")));
            for other in &icons[..i] {
                assert_ne!(glyph(label).0, glyph(other).0);
            }
        }
    }
}

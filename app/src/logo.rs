use gpui::{
    App, Asset, DevicePixels, ImageCacheError, Img, RenderImage, Styled, SvgRenderer, SvgSize,
    Window, img, px, size,
};
use std::sync::Arc;

pub(super) const ART: &[u8] = include_bytes!("../../artwork/FinSeerr.svg");

// Cache each physical size separately so the small mark never samples a large texture.
struct Logo;

fn render_mark(
    renderer: &SvgRenderer,
    side: DevicePixels,
) -> Result<Arc<RenderImage>, ImageCacheError> {
    let svg = renderer.parse_svg(ART)?;
    Ok(renderer.render_parsed(&svg, SvgSize::ExactSize(size(side, side)))?)
}

impl Asset for Logo {
    type Source = DevicePixels;
    type Output = Result<Arc<RenderImage>, ImageCacheError>;

    fn load(
        side: DevicePixels,
        cx: &mut App,
    ) -> impl Future<Output = Self::Output> + Send + 'static {
        let renderer = cx.svg_renderer();
        async move { render_mark(&renderer, side) }
    }
}

pub(super) fn mark(side: f32) -> Img {
    img(move |window: &mut Window, cx: &mut App| {
        let pixels = DevicePixels((side * window.scale_factor()).round() as i32);
        window.use_asset::<Logo>(&pixels, cx)
    })
    .size(px(side))
}

#[gpui::test]
fn mark_renders_with_smooth_edges_and_transparent_padding(cx: &mut gpui::TestAppContext) {
    let renderer = cx.update(|cx| cx.svg_renderer());
    for side in [16, 24, 32, 62, 82, 176, 220, 264, 352, 1200] {
        let mark = render_mark(&renderer, DevicePixels(side)).unwrap();
        assert_eq!(mark.size(0), size(DevicePixels(side), DevicePixels(side)));
        let (pixels, remainder) = mark.as_bytes(0).unwrap().as_chunks::<4>();
        assert!(remainder.is_empty());
        assert_eq!(pixels[0][3], 0);
        assert!(pixels.iter().any(|p| p[3] == 255));
        assert!(pixels.iter().filter(|p| (1..255).contains(&p[3])).count() > side as usize);
    }
}

//! Match HIK dialogs in FinSeerr panels that need their own content and focus traps.
use hik_gpui::tokens::HikTheme;

/// The palette controls elevation independently of the window’s native materials.
pub(crate) fn panel_background(theme: &HikTheme) -> gpui::Hsla {
    if theme.id.controls().elevated_on_canvas {
        theme.bg_canvas
    } else {
        theme.bg_card
    }
}

pub(crate) const PANEL_RADIUS: f32 = 18.;

#[cfg(test)]
mod tests {
    use super::*;
    use hik_gpui::{
        HikUiState,
        tokens::{CustomThemeSpec, NativeMaterials, ThemeId, resolve_theme},
    };

    #[gpui::test]
    fn glass_presets_follow_window_appearance_and_yield_to_custom_colors(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|app| {
            hik_gpui::init(app, Default::default());
            for id in [
                ThemeId::LiquidGlass,
                ThemeId::GlassLight,
                ThemeId::GlassDark,
            ] {
                assert_eq!(id.materials(), NativeMaterials::GLASS);
                for dark in [false, true] {
                    let theme = resolve_theme(id, dark, None, false);
                    let light = id == ThemeId::GlassLight || (id == ThemeId::LiquidGlass && !dark);
                    assert_eq!(theme.is_light_surface(), light);
                    assert_eq!(panel_background(&theme), theme.bg_canvas);
                }
                HikUiState::set_theme(app, id);
                if !cfg!(target_os = "macos") {
                    assert_eq!(HikUiState::native_materials(app), NativeMaterials::NONE);
                }
                HikUiState::set_custom_theme(app, CustomThemeSpec::new(true, 0xfafafa, 0x265ac9));
                let custom = HikUiState::snapshot(app);
                assert_eq!(custom.theme_id, id);
                assert_eq!(custom.appearance_id().materials(), NativeMaterials::NONE);
                assert_eq!(HikUiState::native_materials(app), NativeMaterials::NONE);
                assert_eq!(panel_background(&custom.theme), custom.theme.bg_card);
                HikUiState::clear_custom_theme(app);
                assert_eq!(HikUiState::snapshot(app).appearance_id(), id);
            }
        });
    }
}

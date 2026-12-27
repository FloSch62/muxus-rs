//! The families the component layer and the views ask the text system for.

use gpui::TestAppContext;
use muxus_ui::gpui_kit::component::{Theme as LayerTheme, ThemeRegistry};
use muxus_ui::theme::{Mode, fonts};

/// The component layer looks its fonts up while it starts unless its theme names them, and
/// GPUI panics on that lookup where the machine has no font at all.
#[gpui::test]
fn the_component_layer_starts_with_the_bundled_families(cx: &mut TestAppContext) {
    cx.update(|cx| {
        muxus_ui::init(Mode::Dark, cx);
        let theme = LayerTheme::global(cx);
        assert_eq!(theme.font_family.as_ref(), fonts::UI);
        assert_eq!(theme.mono_font_family.as_ref(), fonts::MONO);
        // The theme is the layer's own in everything else.
        let registry = ThemeRegistry::global(cx);
        assert_eq!(theme.light_theme.name, registry.default_light_theme().name);
        assert_eq!(theme.dark_theme.name, registry.default_dark_theme().name);
        assert!(theme.mode.is_dark());
    });
    // The look for `.SystemUIFont` the layer puts off to the end of the update found a
    // named family and left it.
    cx.update(|cx| {
        assert_eq!(LayerTheme::global(cx).font_family.as_ref(), fonts::UI);
        // The bundled families are known without asking the machine.
        assert_eq!(
            muxus_ui::fonts::installed("jetbrains mono").as_deref(),
            Some(fonts::MONO)
        );
    });
}

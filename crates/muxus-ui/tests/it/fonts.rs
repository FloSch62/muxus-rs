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

/// A table of an OpenType file.
fn table<'a>(font: &'a [u8], tag: &[u8; 4]) -> &'a [u8] {
    let count = u16_at(font, 4) as usize;
    (0..count)
        .map(|index| &font[12 + index * 16..28 + index * 16])
        .find(|record| &record[..4] == tag)
        .map(|record| {
            let offset = u32_at(record, 8) as usize;
            &font[offset..offset + u32_at(record, 12) as usize]
        })
        .unwrap_or_else(|| panic!("no {} table", String::from_utf8_lossy(tag)))
}

fn u16_at(bytes: &[u8], offset: usize) -> u16 {
    u16::from_be_bytes([bytes[offset], bytes[offset + 1]])
}

fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_be_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

struct Face {
    weight: u16,
    italic: bool,
    /// `post.italicAngle`, in degrees.
    angle: f64,
    advances: Vec<u16>,
}

fn face(font: &[u8]) -> Face {
    let os2 = table(font, b"OS/2");
    let glyphs = u16_at(table(font, b"maxp"), 4) as usize;
    let long_metrics = u16_at(table(font, b"hhea"), 34) as usize;
    let hmtx = table(font, b"hmtx");
    Face {
        weight: u16_at(os2, 4),
        italic: u16_at(os2, 62) & 1 == 1,
        angle: f64::from(u32_at(table(font, b"post"), 4).cast_signed()) / 65536.,
        // Glyphs past the long metrics share the last advance.
        advances: (0..glyphs)
            .map(|glyph| u16_at(hmtx, glyph.min(long_metrics - 1) * 4))
            .collect(),
    }
}

/// The client has no italic Inter: Chromium slants the upright face by a quarter and lays
/// the text out as upright. Each weight here has that slant as a face of its own.
#[test]
fn every_weight_of_inter_has_a_slanted_face_as_wide_as_the_upright_one() {
    let faces: Vec<Face> = muxus_ui::fonts::bundled()
        .iter()
        .map(|font| face(font))
        .collect();
    // Inter's faces are the ones with as many glyphs as the first file.
    let glyphs = faces[0].advances.len();
    for weight in muxus_ui::fonts::INTER_WEIGHTS {
        let of_weight: Vec<&Face> = faces
            .iter()
            .filter(|face| f32::from(face.weight) == weight && face.advances.len() == glyphs)
            .collect();
        let [upright, slanted] = of_weight.as_slice() else {
            panic!("{} faces of weight {weight}", of_weight.len());
        };
        assert!(!upright.italic && slanted.italic, "weight {weight}");
        assert_eq!(upright.angle, 0., "weight {weight}");
        // atan(1/4), leaning right.
        assert!((slanted.angle + 14.036).abs() < 0.001, "{}", slanted.angle);
        assert_eq!(upright.advances, slanted.advances, "weight {weight}");
    }
}

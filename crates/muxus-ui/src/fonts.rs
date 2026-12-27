//! Bundled fonts (see `hack/build_fonts.py` and `assets/fonts`).
//!
//! GPUI's text system rasterizes a variable font at its default instance, so
//! the 450 and 550 weights the chrome uses would render as 400 from Inter's
//! variable file. The fonts here are static faces cut from the same variable
//! font the client bundles, one per weight, each carrying its exact
//! `usWeightClass`; requesting `FontWeight(450.)` matches the 450 face.
//!
//! The client ships no italic Inter: Chromium draws `font-style: italic` with the upright
//! face slanted by a quarter (Skia's text skew). GPUI does not slant a face, so each weight
//! has an `-Italic` file that is the upright one with that slant in its outlines.
//!
//! Nothing here needs a font of the machine: the component layer is started with the bundled
//! families named ([`crate::init_with_theme`]), and a family that is not bundled is asked
//! for only where the machine has it ([`installed`], [`installed_stack`],
//! [`system_mono`]).

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Write as _;
use std::sync::Arc;

use gpui_kit::{App, SharedString, TextSystem};

use crate::theme::fonts::{MONO, SYMBOLS, UI};

/// Weights of Inter shipped as static faces.
pub const INTER_WEIGHTS: [f32; 8] = [400., 450., 500., 550., 600., 650., 700., 800.];

macro_rules! font {
    ($file:literal) => {
        include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../assets/fonts/",
            $file
        ))
        .as_slice()
    };
}

/// Every bundled font file.
pub fn bundled() -> Vec<Cow<'static, [u8]>> {
    [
        font!("Inter-400.ttf"),
        font!("Inter-450.ttf"),
        font!("Inter-500.ttf"),
        font!("Inter-550.ttf"),
        font!("Inter-600.ttf"),
        font!("Inter-650.ttf"),
        font!("Inter-700.ttf"),
        font!("Inter-800.ttf"),
        font!("Inter-400-Italic.ttf"),
        font!("Inter-450-Italic.ttf"),
        font!("Inter-500-Italic.ttf"),
        font!("Inter-550-Italic.ttf"),
        font!("Inter-600-Italic.ttf"),
        font!("Inter-650-Italic.ttf"),
        font!("Inter-700-Italic.ttf"),
        font!("Inter-800-Italic.ttf"),
        font!("JetBrainsMono-400.ttf"),
        font!("JetBrainsMono-500.ttf"),
        font!("JetBrainsMono-700.ttf"),
        font!("JetBrainsMono-400-Italic.ttf"),
        font!("JetBrainsMono-700-Italic.ttf"),
        font!("PureNerdFont.ttf"),
    ]
    .into_iter()
    .map(Cow::Borrowed)
    .collect()
}

/// The families of the bundled files: there on every machine.
pub const BUNDLED_FAMILIES: [&str; 3] = [UI, MONO, SYMBOLS];

/// What Chromium takes for CSS `monospace`: its fixed font on macOS and Windows, and the
/// families fontconfig answers with on the usual Linux desktops.
const SYSTEM_MONO_FAMILIES: &[&str] = if cfg!(target_os = "macos") {
    &["Menlo", "Monaco", "Courier New"]
} else if cfg!(target_os = "windows") {
    &["Consolas", "Courier New"]
} else {
    &["DejaVu Sans Mono", "Noto Sans Mono", "Liberation Mono"]
};

/// The text system the fonts were registered with, and the families it has (by their name in
/// lower case), listed when the first one that is not bundled is asked for.
#[derive(Default)]
struct Installed {
    text_system: Option<Arc<TextSystem>>,
    families: Option<HashMap<String, SharedString>>,
}

thread_local! {
    static INSTALLED: RefCell<Installed> = RefCell::new(Installed::default());
}

/// Register the bundled fonts with the application's text system.
pub fn register(cx: &mut App) {
    if let Err(error) = cx.text_system().add_fonts(bundled()) {
        // A console nobody reads any more must not turn this line into a panic.
        let _ = writeln!(
            std::io::stderr(),
            "muxus: could not load the bundled fonts: {error:#}"
        );
    }
    INSTALLED.with_borrow_mut(|installed| {
        *installed = Installed {
            text_system: Some(cx.text_system().clone()),
            families: None,
        };
    });
}

fn bundled_family(family: &str) -> Option<&'static str> {
    BUNDLED_FAMILIES
        .into_iter()
        .find(|bundled| bundled.eq_ignore_ascii_case(family))
}

/// The family to ask the text system for in place of `family`: the one the machine has under
/// that name, in the spelling it is installed with (CSS matches family names whatever their
/// case, GPUI does not). `None` where the machine has no such family, or where the fonts were
/// never registered.
///
/// GPUI does not go on to the next family of a list as CSS does: it draws a family it cannot
/// find in the first of ten families of its own that the machine has, and panics where it has
/// none of them. So a family that is not bundled is asked for only after this lookup.
pub fn installed(family: &str) -> Option<SharedString> {
    let family = family.trim();
    if let Some(bundled) = bundled_family(family) {
        return Some(SharedString::new_static(bundled));
    }
    INSTALLED.with_borrow_mut(|installed| {
        let text_system = installed.text_system.as_ref()?;
        let families = installed.families.get_or_insert_with(|| {
            text_system
                .all_font_names()
                .into_iter()
                .map(|name| (name.to_lowercase(), SharedString::from(name)))
                .collect()
        });
        families.get(&family.to_lowercase()).cloned()
    })
}

/// A CSS `font-family` list as GPUI can take it: the families of `stack` the machine has, in
/// their order and without repeats, `monospace` standing for [`system_mono`]. The bundled
/// monospace face closes a list that would be empty.
pub fn installed_stack<S: AsRef<str>>(stack: &[S]) -> Vec<SharedString> {
    stack_among(stack, installed, system_mono)
}

fn stack_among<S: AsRef<str>>(
    stack: &[S],
    installed: impl Fn(&str) -> Option<SharedString>,
    system_mono: impl Fn() -> SharedString,
) -> Vec<SharedString> {
    let mut found: Vec<SharedString> = Vec::new();
    for family in stack {
        let family = family.as_ref().trim();
        let installed = if family == "monospace" {
            Some(system_mono())
        } else {
            installed(family)
        };
        if let Some(installed) = installed
            && !found.contains(&installed)
        {
            found.push(installed);
        }
    }
    if found.is_empty() {
        found.push(SharedString::new_static(MONO));
    }
    found
}

/// What Chromium takes for the desktop's own font (`system-ui`, `-apple-system`,
/// "Segoe UI"), which Monaco writes its own widgets in.
const SYSTEM_UI_FAMILIES: &[&str] = if cfg!(target_os = "macos") {
    &[".AppleSystemUIFont", "Helvetica Neue"]
} else if cfg!(target_os = "windows") {
    &["Segoe UI"]
} else {
    &[
        "Ubuntu",
        "Cantarell",
        "Noto Sans",
        "DejaVu Sans",
        "Liberation Sans",
    ]
};

/// The desktop's own font: the first family of the usual ones this machine has, or the
/// bundled interface face where it has none. Before the fonts are registered (a test
/// without a window) it is the bundled one.
pub fn system_ui() -> SharedString {
    if INSTALLED.with_borrow(|installed| installed.text_system.is_none()) {
        return SharedString::new_static(UI);
    }
    SYSTEM_UI_FAMILIES
        .iter()
        .find_map(|family| installed(family))
        .unwrap_or(SharedString::new_static(UI))
}

/// CSS `monospace`: the family Chromium draws it in on this machine, or the bundled monospace
/// face where the machine has none of them. Before the fonts are registered (a test without
/// a window) it is the first of them, unlooked for.
pub fn system_mono() -> SharedString {
    if INSTALLED.with_borrow(|installed| installed.text_system.is_none()) {
        return SharedString::new_static(SYSTEM_MONO_FAMILIES[0]);
    }
    SYSTEM_MONO_FAMILIES
        .iter()
        .find_map(|family| installed(family))
        .unwrap_or(SharedString::new_static(MONO))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(families: &'static [&'static str]) -> impl Fn(&str) -> Option<SharedString> {
        move |family| {
            families
                .iter()
                .find(|installed| installed.eq_ignore_ascii_case(family))
                .map(|installed| SharedString::new_static(installed))
        }
    }

    fn names(stack: Vec<SharedString>) -> Vec<String> {
        stack.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn a_font_list_keeps_the_families_the_machine_has() {
        let stack = [
            "fira code",
            "JetBrains Mono",
            "Pure Nerd Font",
            "Noto Sans Mono",
            "DejaVu Sans Mono",
            "Liberation Mono",
            "monospace",
        ];
        // The first one found draws the text, in the spelling it is installed under.
        let has = machine(&[
            "Fira Code",
            "JetBrains Mono",
            "Pure Nerd Font",
            "DejaVu Sans Mono",
        ]);
        assert_eq!(
            names(stack_among(&stack, has, || "DejaVu Sans Mono".into())),
            [
                "Fira Code",
                "JetBrains Mono",
                "Pure Nerd Font",
                "DejaVu Sans Mono"
            ]
        );
        // A family the machine lacks is passed over, as CSS passes it over: the bundled face
        // comes first then, not a family of GPUI's choosing.
        let bare = machine(&["JetBrains Mono", "Pure Nerd Font"]);
        assert_eq!(
            names(stack_among(&stack, bare, || MONO.into())),
            ["JetBrains Mono", "Pure Nerd Font"]
        );
        // `monospace` alone is the machine's, and a list of nothing known the bundled face.
        let has = machine(&["Liberation Mono"]);
        assert_eq!(
            names(stack_among(&["monospace"], &has, || "Liberation Mono".into())),
            ["Liberation Mono"]
        );
        assert_eq!(
            names(stack_among(&["Comic Mono"], has, || MONO.into())),
            [MONO]
        );
    }

    #[test]
    fn the_bundled_families_are_there_before_anything_is_registered() {
        assert_eq!(installed(" jetbrains mono ").as_deref(), Some(MONO));
        assert_eq!(installed("INTER").as_deref(), Some(UI));
        assert_eq!(installed("Pure Nerd Font").as_deref(), Some(SYMBOLS));
        // No text system to ask on this thread: nothing else is known, and `monospace` is
        // the platform's first choice, unlooked for.
        assert_eq!(installed("Fira Code"), None);
        assert_eq!(system_mono().as_ref(), SYSTEM_MONO_FAMILIES[0]);
        // The desktop's own font is the bundled interface face until the machine was asked.
        assert_eq!(system_ui().as_ref(), UI);
    }
}

//! The widget kit's screenshot scenes, as one example binary: each scene is a module here,
//! and the first argument picks it. One binary links GPUI once (about 220 MB unoptimized)
//! instead of once per scene.
//!
//! ```bash
//! cargo run -p muxus-ui --example ui_scenes -- gallery
//! hack/shot.sh --env MUXUS_THEME=dark out.png -- target/debug/examples/ui_scenes gallery
//! ```
//!
//! What a scene shows and the environment variables it reads are described at the top of its
//! module. Run without a scene, the binary lists them.

mod baseline;
mod fonts;
mod gallery;
mod hello;

/// The scenes, by the name the first argument gives.
const SCENES: &[(&str, fn())] = &[
    ("baseline", baseline::main),
    ("fonts", fonts::main),
    ("gallery", gallery::main),
    ("hello", hello::main),
];

fn main() {
    let asked = std::env::args().nth(1);
    let scene = asked
        .as_deref()
        .and_then(|name| SCENES.iter().find(|(scene, _)| *scene == name));
    match scene {
        Some((_, run)) => run(),
        None => {
            let names: Vec<&str> = SCENES.iter().map(|(name, _)| *name).collect();
            eprintln!("usage: ui_scenes <scene>\n\nscenes: {}", names.join(", "));
            std::process::exit(2);
        }
    }
}

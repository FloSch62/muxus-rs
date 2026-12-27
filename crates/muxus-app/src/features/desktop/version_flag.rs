//! `muxus --version`: the version on standard output and nothing else.
//!
//! The Electron build has no such flag (Chromium ignores it and the app starts). A native
//! program is asked this way by packaging scripts and by people, and the answer needs no
//! display, no data folder and no running instance: `packaging/verify-package.sh` asks an
//! installed package before it starts a window. On Windows a release build has no console
//! of its own, so the line reaches a pipe or a file only.

/// The line `muxus --version` prints, when the first argument (after the program's name)
/// asks for it.
pub fn version_line<I, S>(args: I) -> Option<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let first = args.into_iter().next()?;
    matches!(first.as_ref(), "--version" | "-V")
        .then(|| format!("muxus {}", env!("CARGO_PKG_VERSION")))
}

#[cfg(test)]
mod tests {
    use super::version_line;

    #[test]
    fn the_first_argument_asks_for_the_version() {
        let line = format!("muxus {}", env!("CARGO_PKG_VERSION"));
        assert_eq!(version_line(["--version"]), Some(line.clone()));
        assert_eq!(version_line(["-V"]), Some(line));
        // The workspace version, which the packages carry in their names.
        assert_eq!(version_line(["--version"]).as_deref(), Some("muxus 0.18.0"));
    }

    #[test]
    fn a_launch_is_not_a_question() {
        assert_eq!(version_line(Vec::<String>::new()), None);
        assert_eq!(version_line(["--new-window"]), None);
        // A value of another flag is not the flag.
        assert_eq!(version_line(["--host", "--version"]), None);
        assert_eq!(version_line(["ssh://--version"]), None);
    }
}

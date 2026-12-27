//! What a terminal's programs are called, from what a Rex server tells of them: the name a
//! program was started by, and the title it set (`server/src/rex/names.ts`).
//!
//! A process is the server's JSON object: `pid`, `name` (the file name of the executable,
//! with links resolved: `vim.basic`, `python3.12`, a version number), `path`,
//! `invoked_path` (the path it was started through, before links were resolved), `argv0`
//! (its first argument as it shows it now: `-zsh` for a login shell), `script` (for an
//! interpreter, the script it runs, as the person named it) and `cwd`.

use muxus_core::js;
use serde_json::Value;

const MAX_NAME_CHARS: usize = 64;

/// A string field that says something: trimmed, and not empty.
pub(crate) fn word(value: Option<&Value>) -> Option<&str> {
    let text = js::js_trim(value?.as_str()?);
    (!text.is_empty()).then_some(text)
}

fn field<'a>(object: Option<&'a Value>, key: &str) -> Option<&'a str> {
    word(object?.get(key))
}

/// The last part of a path, when it is a name a row can show.
fn last_part(path: Option<&str>) -> Option<&str> {
    let name = path?.rsplit('/').next()?;
    (!name.is_empty() && js::utf16_len(name) <= MAX_NAME_CHARS).then_some(name)
}

/// What a program is called: the name it was started by. A program kept under its version
/// number and started through a link in a `bin` directory is called after the link, and
/// `vim.basic` is `vim`. Rex names them in this order itself: the script of an interpreter,
/// the first argument, the file.
pub fn program_name(process: Option<&Value>) -> Option<String> {
    let process = process.filter(|process| process.is_object())?;
    if let Some(script) = last_part(field(Some(process), "script")) {
        return Some(script.to_string());
    }
    // A program may write anything over its arguments: `sshd: alice@pts/0`.
    let started = field(Some(process), "argv0")
        .filter(|argument| {
            !argument
                .chars()
                .any(|c| js::is_js_whitespace(c) || c.is_control())
        })
        .and_then(|argument| last_part(Some(argument.strip_prefix('-').unwrap_or(argument))));
    started
        .or_else(|| last_part(field(Some(process), "invoked_path")))
        .or_else(|| field(Some(process), "name").map(|name| js::utf16_prefix(name, MAX_NAME_CHARS)))
        .map(str::to_string)
}

/// A mark a program puts ahead of its title to say how it stands: a turning spinner, a star
/// while it rests, a dot for unsaved work (`/^[⠀-⣿✠-❋■-◿·•*]\s+(?=\S)/u`).
fn is_title_mark(c: char) -> bool {
    matches!(c, '\u{2800}'..='\u{28ff}' | '\u{2720}'..='\u{274b}' | '\u{25a0}'..='\u{25ff}' | '\u{b7}' | '\u{2022}' | '*')
}

/// A terminal's title as a list shows it. The mark ahead of it is left out: a list reads the
/// title now and then, and would show whichever frame of a spinner it happened to catch.
pub fn plain_title(title: Option<&Value>) -> Option<String> {
    let text = word(title)?;
    let mut chars = text.chars();
    let shown = match chars.next() {
        Some(first) if is_title_mark(first) => {
            let rest = chars.as_str();
            let after = js::js_trim_start(rest);
            // The mark, then space, then something: a mark alone is the title.
            if after.len() < rest.len() && !after.is_empty() {
                after
            } else {
                text
            }
        }
        _ => text,
    };
    Some(js::utf16_prefix(shown, 300).to_string())
}

/// The shells whose prompt sets a title that only says where the shell is.
const SHELLS: [&str; 20] = [
    "sh",
    "ash",
    "bash",
    "busybox",
    "csh",
    "dash",
    "elvish",
    "fish",
    "ksh",
    "ksh93",
    "login",
    "mksh",
    "nu",
    "oksh",
    "pdksh",
    "powershell",
    "pwsh",
    "tcsh",
    "yash",
    "zsh",
];

/// Whether a title was set by a program run in the terminal, not by a shell at its prompt.
/// Only a server that says who set a title can tell: `owner` is the process that set it
/// (`pid`, `name`).
pub fn title_by_program(owner: Option<&Value>) -> bool {
    let Some(name) = field(owner, "name").map(str::to_lowercase) else {
        return false;
    };
    // `zsh-5.9` is zsh.
    let bare = name.trim_end_matches(|c: char| c == '-' || c == '.' || c.is_ascii_digit());
    !SHELLS.contains(&name.as_str()) && !SHELLS.contains(&bare)
}

#[cfg(test)]
mod tests {
    //! Port of `tests/unit/server/rex-names.test.ts`.
    use super::*;
    use serde_json::json;

    fn name(process: Value) -> Option<String> {
        program_name(Some(&process))
    }

    fn title(value: &str) -> Option<String> {
        plain_title(Some(&json!(value)))
    }

    #[test]
    fn a_program_is_the_name_it_was_started_by_not_the_file_a_link_led_to() {
        // A tool kept under its version number, started through a link in a bin directory.
        assert_eq!(
            name(json!({
                "name": "2.1.340",
                "path": "/home/alice/.local/share/tool/versions/2.1.340",
                "invoked_path": "/home/alice/.local/bin/tool",
                "argv0": "tool",
            }))
            .as_deref(),
            Some("tool")
        );
        assert_eq!(
            name(json!({ "name": "2.1.340", "argv0": "/home/alice/.local/bin/tool" })).as_deref(),
            Some("tool")
        );
        assert_eq!(
            name(json!({ "name": "vim.basic", "argv0": "vim" })).as_deref(),
            Some("vim")
        );
        assert_eq!(
            name(json!({ "name": "python3.12", "argv0": "python3" })).as_deref(),
            Some("python3")
        );
        assert_eq!(
            name(json!({ "name": "busybox", "argv0": "ls" })).as_deref(),
            Some("ls")
        );
    }

    #[test]
    fn a_program_is_the_shell_without_the_dash_of_a_login_shell() {
        assert_eq!(
            name(json!({ "name": "zsh", "argv0": "-zsh", "invoked_path": "/usr/bin/zsh" }))
                .as_deref(),
            Some("zsh")
        );
        assert_eq!(
            name(json!({ "name": "bash", "argv0": "-bash" })).as_deref(),
            Some("bash")
        );
    }

    #[test]
    fn a_program_is_the_script_an_interpreter_runs_as_the_person_named_it() {
        assert_eq!(
            name(json!({ "name": "node", "argv0": "node", "script": "/usr/local/bin/tool" }))
                .as_deref(),
            Some("tool")
        );
        assert_eq!(
            name(
                json!({ "name": "python3.12", "argv0": "python3", "script": "/srv/app/manage.py" })
            )
            .as_deref(),
            Some("manage.py")
        );
    }

    #[test]
    fn does_not_take_what_a_program_wrote_over_its_arguments_for_a_name() {
        assert_eq!(
            name(json!({ "name": "sshd", "argv0": "sshd: alice@pts/0" })).as_deref(),
            Some("sshd")
        );
        assert_eq!(
            name(json!({ "name": "node", "argv0": "worker 3 of 8", "invoked_path": "/usr/bin/nodejs" }))
                .as_deref(),
            Some("nodejs")
        );
        assert_eq!(
            name(json!({ "name": "postgres", "argv0": "postgres: checkpointer " })).as_deref(),
            Some("postgres")
        );
        assert_eq!(
            name(json!({ "name": "tool", "argv0": format!("/opt/{}", "x".repeat(80)) })).as_deref(),
            Some("tool")
        );
        assert_eq!(
            name(json!({ "name": "tool", "argv0": "-" })).as_deref(),
            Some("tool")
        );
    }

    #[test]
    fn a_program_is_the_files_name_where_a_server_says_nothing_more_and_nothing_without_one() {
        assert_eq!(name(json!({ "name": "htop" })).as_deref(), Some("htop"));
        assert_eq!(name(json!({ "name": " " })), None);
        assert_eq!(name(json!({})), None);
        assert_eq!(program_name(Some(&Value::Null)), None);
        assert_eq!(program_name(None), None);
    }

    #[test]
    fn a_title_is_shown_without_the_mark_a_program_puts_ahead_of_it() {
        assert_eq!(
            title("✳ Fix the login redirect").as_deref(),
            Some("Fix the login redirect")
        );
        // The frames of a spinner are one title.
        for frame in ["⠂", "⠐", "⡇", "●", "·", "*", "•"] {
            assert_eq!(
                title(&format!("{frame} Fix the login redirect")).as_deref(),
                Some("Fix the login redirect"),
                "{frame}"
            );
        }
        assert_eq!(
            title("  ✳  Fix the login redirect  ").as_deref(),
            Some("Fix the login redirect")
        );
    }

    #[test]
    fn a_title_is_left_alone_where_it_starts_with_anything_else() {
        for given in [
            "vim notes.md",
            "alice@box: ~/src",
            "~/src/edge",
            "[1] make",
            "*scratch*",
            "✳",
            "\u{1F680} deploy",
            "- notes",
            "·· two marks",
        ] {
            assert_eq!(title(given).as_deref(), Some(given), "{given}");
        }
    }

    #[test]
    fn a_title_is_nothing_when_it_is_empty_or_not_text() {
        assert_eq!(title(""), None);
        assert_eq!(title("   "), None);
        assert_eq!(plain_title(None), None);
        assert_eq!(plain_title(Some(&json!(7))), None);
        assert_eq!(title(&"x".repeat(500)).map(|shown| shown.len()), Some(300));
    }

    #[test]
    fn a_title_is_a_programs_own_unless_a_shell_set_it() {
        let by = |owner: Value| title_by_program(Some(&owner));
        assert!(by(json!({ "pid": 323, "name": "2.1.340" })));
        assert!(by(json!({ "pid": 400, "name": "ssh" })));
        assert!(by(json!({ "pid": 401, "name": "vim.basic" })));
        for shell in [
            "bash", "zsh", "zsh-5.9", "fish", "dash", "sh", "busybox", "ksh93", "tcsh", "pwsh",
            "nu", "Bash",
        ] {
            assert!(!by(json!({ "pid": 127, "name": shell })), "{shell}");
        }
    }

    #[test]
    fn a_title_is_nobodys_where_the_server_does_not_say_who_set_it() {
        assert!(!title_by_program(None));
        assert!(!title_by_program(Some(&Value::Null)));
        assert!(!title_by_program(Some(&json!({ "pid": 1 }))));
        assert!(!title_by_program(Some(&json!({ "pid": 1, "name": " " }))));
    }
}

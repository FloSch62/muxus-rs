//! The scripts source control reads git with, and what they print
//! (`server/src/source-control/git-script.ts`).
//!
//! Source control reads git with POSIX sh scripts: fed to `sh -s` over an exec channel of the
//! live SSH connection, or to the computer's own sh for local sessions. One script answers
//! for every folder on a host, so a refresh costs one round trip however many sessions are
//! open there.
//!
//! The readings take no lock: `GIT_OPTIONAL_LOCKS=0` keeps `git status` from taking the index
//! lock to refresh it, so a commit typed in a terminal at the same moment never finds the
//! repository locked. External diff and textconv drivers are not run. The scripts print what
//! git says under `@@muxus-git:<name>` markers; everything is interpreted here, where it can
//! be tested.
//!
//! An action (stage, commit, push) runs in the same script as the reading after it, so a
//! click costs one round trip.

use std::collections::HashMap;

use muxus_core::environments::shell_quote;
use muxus_core::js::{js_trim, number_from_text};
use muxus_core::source_control::{
    GitChangeArea, GitChangeKind, GitCommitSummary, GitFileChange, GitFileVersion,
    GitFolderProblem, GitHead, GitOperation, GitPaths, GitRemote, GitRepository, GitStash,
    MAX_SOURCE_CONTROL_FILE_BYTES, SourceControlAction, SourceControlActionResponse,
    SourceControlCommitResponse, SourceControlFileResponse, SourceControlStatusResponse,
    is_git_hash,
};

/// Changed files listed per repository; a tree with more is cut off and says so.
pub const MAX_LISTED_CHANGES: usize = 3000;
/// Line counts take two more passes over the tree, as long as `git status` itself. Past this
/// many changed files they are left out: the list is what matters then, and a large tree is
/// where the passes cost the most.
pub const MAX_COUNTED_CHANGES: usize = 300;
/// A folder that holds repositories rather than being in one, such as `~/projects`, lists
/// those one level down, up to this many.
pub const MAX_CHILD_REPOSITORIES: usize = 30;
const MAX_COMMITS: usize = 25;
const MAX_STASHES: usize = 20;

const MARKER: &str = "@@muxus-git:";

const PRELUDE: &str = r#"LC_ALL=C
GIT_OPTIONAL_LOCKS=0
GIT_TERMINAL_PROMPT=0
GIT_PAGER=cat
PAGER=cat
export LC_ALL GIT_OPTIONAL_LOCKS GIT_TERMINAL_PROMPT GIT_PAGER PAGER
unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE GIT_COMMON_DIR GIT_NAMESPACE
mxg() { printf '\n@@muxus-git:%s\n' "$1"; }
g() { git -c core.quotePath=false -c color.ui=false "$@"; }
"#;

/// The rail uses the same repository discovery and path parsing as the panel, but needs just
/// one git command per checkout after finding its root.
fn changes_only() -> String {
    format!("mxg status; g status --porcelain=v2 2>/dev/null | head -n {MAX_LISTED_CHANGES}")
}

fn repository_details() -> String {
    r#"gd=$(g rev-parse --git-dir 2>/dev/null)
  mxg state
  if [ -n "$gd" ]; then
    for f in rebase-merge rebase-apply MERGE_HEAD CHERRY_PICK_HEAD REVERT_HEAD BISECT_LOG; do
      if [ -e "$gd/$f" ]; then printf '%s\n' "$f"; fi
    done
  fi
  st=$(g status --porcelain=v2 --branch 2>/dev/null | head -n @LISTED@)
  mxg status; printf '%s\n' "$st"
  n=$(printf '%s\n' "$st" | grep -c '^[12u] ')
  if [ "$n" -le @COUNTED@ ]; then
    mxg numstat-staged; g diff --cached --numstat --no-renames --no-ext-diff --no-textconv 2>/dev/null
    mxg numstat; g diff --numstat --no-renames --no-ext-diff --no-textconv 2>/dev/null
  fi
  mxg stashes; g stash list -n @STASHES@ --format='%gd%x09%H%x09%ct%x09%gs' 2>/dev/null
  mxg log; g log -n @COMMITS@ --format='%H%x09%h%x09%ct%x09%an%x09%D%x09%s' 2>/dev/null
  mxg remotes; g remote -v 2>/dev/null"#
        .replace("@LISTED@", &(MAX_LISTED_CHANGES + 4).to_string())
        .replace("@COUNTED@", &MAX_COUNTED_CHANGES.to_string())
        .replace("@STASHES@", &MAX_STASHES.to_string())
        .replace("@COMMITS@", &MAX_COMMITS.to_string())
}

fn status_functions(only_changes: bool) -> String {
    r#"mxg begin
if ! command -v git >/dev/null 2>&1; then mxg no-git; mxg end; exit 0; fi
mxg version; git --version
seen='
'
mxg_repo() {
  mxg folder-root; printf '%s\n' "$1"
  case "$seen" in *"
$1
"*) return ;; esac
  seen="$seen$1
"
  cd "$1" 2>/dev/null || return
  mxg repo; printf '%s\n' "$1"
  @READ@
}
mxg_folder() {
  mxg folder; printf '%s\n' "$1"
  if ! cd "$1" 2>/dev/null; then mxg folder-error; printf 'The folder cannot be opened.\n'; return; fi
  top=$(g rev-parse --show-toplevel 2>/dev/null)
  err=''
  if [ -n "$top" ]; then
    mxg_repo "$top"
  else
    err=$(g rev-parse --show-toplevel 2>&1 >/dev/null | head -n 4)
  fi
  found=0
  for d in "$1"/*/; do
    [ -e "$d.git" ] || continue
    if [ "$found" -ge @CHILDREN@ ]; then mxg children-truncated; break; fi
    found=$((found + 1))
    child=$(cd "$d" 2>/dev/null && g rev-parse --show-toplevel 2>/dev/null)
    if [ -n "$child" ]; then mxg_repo "$child"; fi
  done
  if [ -z "$top" ] && [ "$found" -eq 0 ] && [ -n "$err" ]; then
    mxg folder-error; printf '%s\n' "$err"
  fi
}
"#
    .replace(
        "@READ@",
        &if only_changes {
            changes_only()
        } else {
            repository_details()
        },
    )
    .replace("@CHILDREN@", &MAX_CHILD_REPOSITORIES.to_string())
}

fn folder_calls(folders: &[String]) -> String {
    folders
        .iter()
        .map(|folder| format!("mxg_folder {}\n", shell_quote(folder)))
        .collect()
}

/// Reads the repositories that `folders` are in, and those directly inside them: a folder of
/// checkouts lists each. A repository is listed once, however many folders lead to it.
pub fn git_status_script(folders: &[String], only_changes: bool) -> String {
    format!(
        "{PRELUDE}{}{}mxg end\n",
        status_functions(only_changes),
        folder_calls(folders)
    )
}

/// The lines of what an action printed that are kept: the end, where git says why it failed.
const ACTION_OUTPUT_LINES: usize = 200;

/// Nothing an action runs may wait for a person: no editor opens for a merge or a rebase, and
/// no credential is asked for on a terminal that is not there. A host that wants a password a
/// helper does not have fails instead.
const ACTION_ENV: &str = r#"GIT_EDITOR=:
GIT_SEQUENCE_EDITOR=:
GIT_MERGE_AUTOEDIT=no
export GIT_EDITOR GIT_SEQUENCE_EDITOR GIT_MERGE_AUTOEDIT
gl() { g --literal-pathspecs "$@"; }
"#;

fn quoted(paths: &[String]) -> String {
    paths
        .iter()
        .map(|path| shell_quote(path))
        .collect::<Vec<_>>()
        .join(" ")
}

const HAS_HEAD: &str = "g rev-parse -q --verify HEAD >/dev/null 2>&1";

/// Push the branch; one without an upstream is published to `remote` and tracks it.
fn push_command(remote: Option<&str>) -> String {
    match remote.filter(|remote| !remote.is_empty()) {
        None => "g push".into(),
        Some(remote) => format!(
            "if g rev-parse -q --verify '@{{u}}' >/dev/null 2>&1; then g push; else g push -u {} HEAD; fi",
            shell_quote(remote)
        ),
    }
}

fn fail(message: &str) -> String {
    format!("{{ printf '%s\\n' {}; false; }}", shell_quote(message))
}

/// The commands of an action, run in the repository's root. A list of no paths does nothing:
/// given none, git would take every file.
pub fn action_commands(action: &SourceControlAction) -> String {
    match action {
        SourceControlAction::Stage { paths } => match paths {
            GitPaths::All => "g add -A .".into(),
            GitPaths::List(paths) if paths.is_empty() => "true".into(),
            GitPaths::List(paths) => format!("gl add -A -- {}", quoted(paths)),
        },
        SourceControlAction::Unstage { paths } => {
            // Before the first commit there is nothing to reset to: the index is emptied instead.
            let (reset, remove) = match paths {
                GitPaths::All => (
                    "g reset -q".to_string(),
                    "g rm -r -q --cached .".to_string(),
                ),
                GitPaths::List(paths) if paths.is_empty() => return "true".into(),
                GitPaths::List(paths) => {
                    let paths = quoted(paths);
                    (
                        format!("gl reset -q -- {paths}"),
                        format!("gl rm -r -q --cached -- {paths}"),
                    )
                }
            };
            format!("if {HAS_HEAD}; then {reset}; else {remove}; fi")
        }
        SourceControlAction::Discard { tracked, untracked } => {
            let mut steps: Vec<String> = Vec::new();
            match tracked {
                GitPaths::All => steps.push("g checkout -q -- .".into()),
                GitPaths::List(paths) if !paths.is_empty() => {
                    steps.push(format!("gl checkout -q -- {}", quoted(paths)));
                }
                GitPaths::List(_) => {}
            }
            match untracked {
                GitPaths::All => steps.push("g clean -f -d -q".into()),
                GitPaths::List(paths) if !paths.is_empty() => {
                    steps.push(format!("gl clean -f -d -q -- {}", quoted(paths)));
                }
                GitPaths::List(_) => {}
            }
            if steps.is_empty() {
                "true".into()
            } else {
                steps.join(" && ")
            }
        }
        SourceControlAction::Commit {
            message,
            all,
            amend,
            push,
            remote,
        } => {
            let flags = if *amend { " --amend" } else { "" };
            let commit = if js_trim(message).is_empty() {
                format!("g commit -q{flags} --no-edit")
            } else {
                format!(
                    "printf '%s' {} | g commit -q{flags} -F -",
                    shell_quote(message)
                )
            };
            let mut steps: Vec<String> = Vec::new();
            if *all {
                steps.push("g add -A .".into());
            }
            steps.push(commit);
            if *push {
                steps.push(format!("{{ {}; }}", push_command(remote.as_deref())));
            }
            steps.join(" && ")
        }
        SourceControlAction::UndoCommit => format!(
            "if g rev-parse -q --verify 'HEAD^1' >/dev/null 2>&1; then g reset -q --soft 'HEAD^1'; else {}; fi",
            fail("This is the first commit: there is no commit before it to go back to.")
        ),
        SourceControlAction::Fetch => "g fetch".into(),
        SourceControlAction::Pull => "g pull".into(),
        SourceControlAction::Push { remote } => push_command(remote.as_deref()),
        SourceControlAction::Sync => "g pull && g push".into(),
        SourceControlAction::Stash { untracked, message } => {
            let untracked = if *untracked { " -u" } else { "" };
            let message = message.as_deref().map(js_trim).unwrap_or_default();
            if message.is_empty() {
                return format!("g stash{untracked}");
            }
            // `stash push -m` came with git 2.13; `stash save` is what older hosts have.
            // Patterns open with `(`, or an old bash ends the `$(...)` around them at their `)`.
            let saved = if message.starts_with('-') {
                format!(" {message}")
            } else {
                message.to_string()
            };
            format!(
                "case \"$(git --version)\" in ('git version 1.'*|'git version 2.'[0-9].*|'git version 2.1'[0-2].*) g stash save{untracked} {} ;; (*) g stash push{untracked} -m {} ;; esac",
                shell_quote(&saved),
                shell_quote(message)
            )
        }
        SourceControlAction::StashApply { stash }
        | SourceControlAction::StashPop { stash }
        | SourceControlAction::StashDrop { stash } => {
            let verb = match action {
                SourceControlAction::StashApply { .. } => "apply",
                SourceControlAction::StashPop { .. } => "pop",
                _ => "drop",
            };
            let reference = shell_quote(&stash.reference);
            // The list moves when a stash is added or dropped elsewhere; the one meant must still be there.
            format!(
                "if [ \"$(g rev-parse -q --verify {reference} 2>/dev/null)\" = {} ]; then g stash {verb} -q {reference}; else {}; fi",
                shell_quote(&stash.hash),
                fail("The stashes have changed since they were listed. Look again and retry.")
            )
        }
        SourceControlAction::Continue { operation } => match operation {
            GitOperation::Merge => "g commit -q --no-edit".into(),
            GitOperation::Bisect => fail("A bisect is finished with Reset."),
            operation => format!("g {} --continue", operation.as_str()),
        },
        SourceControlAction::Abort { operation } => match operation {
            GitOperation::Bisect => "g bisect reset".into(),
            operation => format!("g {} --abort", operation.as_str()),
        },
    }
}

/// Runs an action in the repository at `root`, then reads `folders` as [`git_status_script`]
/// does. What the action prints is kept apart, each line behind a `|`, so nothing it says is
/// taken for a marker.
pub fn git_action_script(root: &str, action: &SourceControlAction, folders: &[String]) -> String {
    let top = shell_quote(root);
    format!(
        "{PRELUDE}{ACTION_ENV}{functions}(\n\
cd {top} 2>/dev/null && [ \"$(g rev-parse --show-toplevel 2>/dev/null)\" = {top} ] || {{ mxg action-gone; exit 0; }}\n\
out=$( {{ {commands}\n\
}} </dev/null 2>&1 )\n\
code=$?\n\
mxg action-exit; printf '%s\\n' \"$code\"\n\
mxg action-output; printf '%s\\n' \"$out\" | tail -n {ACTION_OUTPUT_LINES} | sed 's/^/|/'\n\
)\n\
{calls}mxg end\n",
        functions = status_functions(false),
        commands = action_commands(action),
        calls = folder_calls(folders),
    )
}

/// What [`git_action_script`] printed: how the action went, and the folders after it.
pub fn parse_git_action(output: &str, timeout_message: &str) -> SourceControlActionResponse {
    let parts = sections(output);
    let status = parse_git_status(output);
    match &status {
        SourceControlStatusResponse::NoGit => {
            return SourceControlActionResponse {
                ok: false,
                output: "git is not installed there.".into(),
                status: Some(status),
            };
        }
        // Nothing ran, so the view keeps what it last read.
        SourceControlStatusResponse::Unsupported { message } => {
            return SourceControlActionResponse {
                ok: false,
                output: message.clone(),
                status: None,
            };
        }
        SourceControlStatusResponse::Ok { .. } => {}
    }
    if parts.iter().any(|part| part.name == "action-gone") {
        return SourceControlActionResponse {
            ok: false,
            output: "The repository is no longer there.".into(),
            status: Some(status),
        };
    }
    let exit = parts.iter().rfind(|part| part.name == "action-exit");
    let said = parts
        .iter()
        .rfind(|part| part.name == "action-output")
        .map(|part| {
            let text = part
                .lines
                .iter()
                .filter_map(|line| line.strip_prefix('|'))
                .collect::<Vec<_>>()
                .join("\n");
            js_trim(&text).to_string()
        });
    let Some(exit) = exit else {
        return SourceControlActionResponse {
            ok: false,
            output: said
                .filter(|said| !said.is_empty())
                .unwrap_or_else(|| timeout_message.to_string()),
            status: None,
        };
    };
    // `Number(line) === 0`: an empty line is zero too, anything else that is no number is not.
    let code = non_empty(&exit.lines)
        .first()
        .map_or(f64::NAN, |line| number_from_text(line));
    let finished = parts.iter().any(|part| part.name == "end");
    SourceControlActionResponse {
        ok: code == 0.0,
        output: said.unwrap_or_default(),
        status: finished.then_some(status),
    }
}

/// Revision syntax for one file: `HEAD:path`, `:path` for the index.
fn object_name(rev: &str, path: &str) -> String {
    shell_quote(&format!("{rev}:{path}"))
}

/// Prints one version of a file after its size, or says it is missing. The content comes last
/// and unmarked, so it is passed on byte for byte.
pub fn git_file_script(root: &str, path: &str, version: &GitFileVersion) -> String {
    let limit = MAX_SOURCE_CONTROL_FILE_BYTES;
    let read = match version {
        GitFileVersion::Rev { rev } => {
            let object = object_name(rev, path);
            format!(
                "if size=$(g cat-file -s {object} 2>/dev/null); then\n  \
mxg size; printf '%s\\n' \"$size\"\n  \
if [ \"$size\" -le {limit} ]; then mxg content; g cat-file blob {object}; fi\n\
else mxg missing; fi\n"
            )
        }
        GitFileVersion::Worktree => {
            let file = shell_quote(path);
            format!(
                "if [ -f {file} ]; then\n  \
size=$(wc -c < {file} | tr -d ' ')\n  \
mxg size; printf '%s\\n' \"$size\"\n  \
if [ \"$size\" -le {limit} ]; then mxg content; cat {file}; fi\n\
else mxg missing; fi\n"
            )
        }
    };
    format!(
        "{PRELUDE}mxg begin\ncd {} 2>/dev/null || {{ mxg gone; exit 0; }}\n{read}",
        shell_quote(root)
    )
}

/// The files a commit changed, against its first parent, with its whole message.
pub fn git_commit_script(root: &str, hash: &str) -> String {
    let commit = shell_quote(hash);
    let parent = shell_quote(&format!("{hash}^1"));
    let listed = MAX_LISTED_CHANGES;
    format!(
        "{PRELUDE}mxg begin\n\
cd {root} 2>/dev/null || {{ mxg gone; exit 0; }}\n\
mxg meta; g log -1 --format='%H%x09%ct%x09%an%x09%P' {commit} 2>/dev/null\n\
if p=$(g rev-parse -q --verify {parent} 2>/dev/null); then\n  \
mxg parent; printf '%s\\n' \"$p\"\n  \
mxg files; g diff --name-status -M --no-ext-diff {parent} {commit} 2>/dev/null | head -n {listed}\n  \
mxg numstat; g diff --numstat --no-renames --no-ext-diff --no-textconv {parent} {commit} 2>/dev/null | head -n {listed}\n\
else\n  \
mxg files; g diff-tree --root -r -M --name-status --no-commit-id {commit} 2>/dev/null | head -n {listed}\n  \
mxg numstat; g diff-tree --root -r --numstat --no-renames --no-commit-id {commit} 2>/dev/null | head -n {listed}\n\
fi\n\
mxg message; g log -1 --format=%B {commit} 2>/dev/null\n\
mxg end\n",
        root = shell_quote(root),
    )
}

struct Section<'a> {
    name: &'a str,
    lines: Vec<&'a str>,
}

/// A marker's name: lower-case letters and dashes, with nothing else on the line.
fn marker_name(line: &str) -> Option<&str> {
    let name = js_trim(line.strip_prefix(MARKER)?);
    (!name.is_empty() && name.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')).then_some(name)
}

/// The marked sections in order; text before the first marker (a login banner) is dropped.
fn sections(output: &str) -> Vec<Section<'_>> {
    let mut result: Vec<Section<'_>> = Vec::new();
    let mut lines = output.split('\n').peekable();
    while let Some(line) = lines.next() {
        // `/\r?\n/`: a carriage return belongs to the line break only when one follows it.
        let line = match lines.peek() {
            Some(_) => line.strip_suffix('\r').unwrap_or(line),
            None => line,
        };
        if let Some(name) = marker_name(line) {
            result.push(Section {
                name,
                lines: Vec::new(),
            });
        } else if let Some(current) = result.last_mut() {
            current.lines.push(line);
        }
    }
    result
}

fn non_empty<'a>(lines: &[&'a str]) -> Vec<&'a str> {
    lines
        .iter()
        .copied()
        .filter(|line| !js_trim(line).is_empty())
        .collect()
}

fn c_escape(c: char) -> Option<u8> {
    Some(match c {
        'a' => 7,
        'b' => 8,
        't' => 9,
        'n' => 10,
        'v' => 11,
        'f' => 12,
        'r' => 13,
        '"' => 34,
        '\\' => 92,
        _ => return None,
    })
}

/// A path as git writes it: as is, or in double quotes with C escapes when it holds a quote, a
/// backslash or a control character. Octal escapes are bytes of the UTF-8 name.
pub fn unquote_git_path(value: &str) -> String {
    if value.len() < 2 || !value.starts_with('"') || !value.ends_with('"') {
        return value.to_string();
    }
    let body: Vec<char> = value[1..value.len() - 1].chars().collect();
    let mut bytes: Vec<u8> = Vec::with_capacity(value.len());
    let mut index = 0;
    while index < body.len() {
        let c = body[index];
        index += 1;
        if c != '\\' {
            bytes.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            continue;
        }
        let octal = body
            .get(index..index + 3)
            .filter(|digits| digits.iter().all(|digit| ('0'..='7').contains(digit)));
        if let Some(digits) = octal {
            let value = digits.iter().fold(0u32, |value, digit| {
                value * 8 + (*digit as u32 - '0' as u32)
            });
            // `Buffer.from([value])` keeps the low byte.
            bytes.push((value & 0xff) as u8);
            index += 3;
        } else if let Some(escaped) = body.get(index).copied().and_then(c_escape) {
            bytes.push(escaped);
            index += 1;
        } else {
            bytes.push(b'\\');
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fn change_kind(code: Option<char>) -> Option<GitChangeKind> {
    Some(match code? {
        'M' => GitChangeKind::Modified,
        'A' => GitChangeKind::Added,
        'D' => GitChangeKind::Deleted,
        'R' => GitChangeKind::Renamed,
        'C' => GitChangeKind::Copied,
        'T' => GitChangeKind::TypeChanged,
        _ => return None,
    })
}

fn conflict_words(xy: &str) -> &'static str {
    match xy {
        "DD" => "both deleted",
        "AU" => "added by us",
        "UD" => "deleted by them",
        "UA" => "added by them",
        "DU" => "deleted by us",
        "AA" => "both added",
        "UU" => "both modified",
        _ => "conflict",
    }
}

/// `<rest>` split off after `count` space-separated fields.
fn fields(line: &str, count: usize) -> Option<(Vec<&str>, &str)> {
    let mut head = Vec::with_capacity(count);
    let mut rest = line;
    for _ in 0..count {
        let (field, after) = rest.split_once(' ')?;
        head.push(field);
        rest = after;
    }
    Some((head, rest))
}

/// What `git status --porcelain=v2` listed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StatusParse {
    pub head: GitHead,
    pub changes: Vec<GitFileChange>,
    pub truncated: bool,
}

/// `+2 -1`, as `branch.ab` counts the commits ahead and behind.
fn ahead_behind(text: &str) -> Option<(u32, u32)> {
    let (ahead, behind) = text.strip_prefix('+')?.split_once(" -")?;
    let digits = |value: &str| !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit());
    if !digits(ahead) || !digits(behind) {
        return None;
    }
    let count = |value: &str| value.parse::<u32>().unwrap_or(u32::MAX);
    Some((count(ahead), count(behind)))
}

/// `git status --porcelain=v2 --branch`, without `-z`.
pub fn parse_porcelain_v2(lines: &[&str]) -> StatusParse {
    let mut head = GitHead::default();
    let mut changes: Vec<GitFileChange> = Vec::new();
    let mut entries = 0usize;
    for line in lines {
        if let Some(header) = line.strip_prefix("# ") {
            let (key, text) = header.split_once(' ').unwrap_or((header, ""));
            match key {
                "branch.oid" if text != "(initial)" => head.oid = Some(text.to_string()),
                "branch.head" if text != "(detached)" => head.branch = Some(text.to_string()),
                "branch.upstream" => head.upstream = Some(text.to_string()),
                "branch.ab" => {
                    if let Some((ahead, behind)) = ahead_behind(text) {
                        head.ahead = Some(ahead);
                        head.behind = Some(behind);
                    }
                }
                _ => {}
            }
            continue;
        }
        match line.chars().next() {
            Some(kind @ ('1' | '2')) => {
                let Some((fields, rest)) = fields(line, if kind == '1' { 8 } else { 9 }) else {
                    continue;
                };
                entries += 1;
                let xy = fields.get(1).copied().unwrap_or("..");
                let submodule = fields.get(2).copied().unwrap_or("N...").starts_with('S');
                let (path, orig_path) = if kind == '2' {
                    let Some((path, orig)) = rest.split_once('\t') else {
                        continue;
                    };
                    (path, Some(unquote_git_path(orig)))
                } else {
                    (rest, None)
                };
                let path = unquote_git_path(path);
                let mut codes = xy.chars();
                let staged = change_kind(codes.next());
                let unstaged = change_kind(codes.next());
                if let Some(kind) = staged {
                    let moved = matches!(kind, GitChangeKind::Renamed | GitChangeKind::Copied);
                    changes.push(GitFileChange {
                        orig_path: orig_path.filter(|_| moved),
                        submodule,
                        ..GitFileChange::new(path.clone(), GitChangeArea::Staged, kind)
                    });
                }
                if let Some(kind) = unstaged {
                    changes.push(GitFileChange {
                        submodule,
                        ..GitFileChange::new(path, GitChangeArea::Unstaged, kind)
                    });
                }
            }
            Some('u') => {
                let Some((fields, rest)) = fields(line, 10) else {
                    continue;
                };
                entries += 1;
                let xy = fields.get(1).copied().unwrap_or("");
                changes.push(GitFileChange {
                    conflict: Some(conflict_words(xy).to_string()),
                    ..GitFileChange::new(
                        unquote_git_path(rest),
                        GitChangeArea::Conflict,
                        GitChangeKind::Conflict,
                    )
                });
            }
            Some('?') => {
                entries += 1;
                changes.push(GitFileChange::new(
                    unquote_git_path(line.get(2..).unwrap_or("")),
                    GitChangeArea::Untracked,
                    GitChangeKind::Untracked,
                ));
            }
            _ => {}
        }
    }
    StatusParse {
        head,
        changes,
        truncated: entries >= MAX_LISTED_CHANGES,
    }
}

/// The lines git counted in one file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LineCount {
    pub additions: Option<u32>,
    pub deletions: Option<u32>,
    pub binary: bool,
}

/// `git diff --numstat --no-renames`: added, removed, path; `-` counts for binary files.
pub fn parse_numstat(lines: &[&str]) -> HashMap<String, LineCount> {
    let count = |value: &str| -> Option<Option<u32>> {
        if value == "-" {
            Some(None)
        } else if !value.is_empty() && value.bytes().all(|b| b.is_ascii_digit()) {
            Some(Some(value.parse::<u32>().unwrap_or(u32::MAX)))
        } else {
            None
        }
    };
    let mut counts = HashMap::new();
    for line in lines {
        let mut parts = line.splitn(3, '\t');
        let (Some(added), Some(removed), Some(path)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        let (Some(added), Some(removed)) = (count(added), count(removed)) else {
            continue;
        };
        if path.is_empty() || path.contains(['\r', '\u{2028}', '\u{2029}']) {
            continue;
        }
        let counted = match added {
            None => LineCount {
                binary: true,
                ..LineCount::default()
            },
            Some(additions) => LineCount {
                additions: Some(additions),
                deletions: removed,
                binary: false,
            },
        };
        counts.insert(unquote_git_path(path), counted);
    }
    counts
}

fn with_counts(change: &mut GitFileChange, counts: &HashMap<String, LineCount>) {
    // Counted without renames, a renamed file's lines would read as all new.
    if change.orig_path.is_some() || change.submodule {
        return;
    }
    if let Some(count) = counts.get(&change.path) {
        if count.binary {
            change.binary = true;
        } else {
            change.additions = count.additions;
            change.deletions = count.deletions;
        }
    }
}

fn parse_operation(lines: &[&str]) -> Option<GitOperation> {
    let present = |name: &str| lines.iter().any(|line| js_trim(line) == name);
    if present("rebase-merge") || present("rebase-apply") {
        Some(GitOperation::Rebase)
    } else if present("MERGE_HEAD") {
        Some(GitOperation::Merge)
    } else if present("CHERRY_PICK_HEAD") {
        Some(GitOperation::CherryPick)
    } else if present("REVERT_HEAD") {
        Some(GitOperation::Revert)
    } else if present("BISECT_LOG") {
        Some(GitOperation::Bisect)
    } else {
        None
    }
}

/// `Number(text) || 0`, for the seconds git prints.
fn seconds(text: Option<&str>) -> i64 {
    let value = text.map_or(f64::NAN, number_from_text);
    if value.is_finite() { value as i64 } else { 0 }
}

fn parse_commits(lines: &[&str]) -> Vec<GitCommitSummary> {
    let mut commits = Vec::new();
    for line in non_empty(lines) {
        let mut parts = line.split('\t');
        let Some(hash) = parts.next().filter(|hash| is_git_hash(hash)) else {
            continue;
        };
        let short_hash = parts.next();
        let time = parts.next();
        let author = parts.next();
        let refs = parts.next();
        let subject: Vec<&str> = parts.collect();
        commits.push(GitCommitSummary {
            hash: hash.to_string(),
            short_hash: short_hash.map_or_else(|| hash[..7].to_string(), str::to_string),
            time: seconds(time),
            author: author.unwrap_or_default().to_string(),
            refs: refs
                .unwrap_or_default()
                .split(", ")
                .map(js_trim)
                .filter(|name| !name.is_empty())
                .map(str::to_string)
                .collect(),
            subject: subject.join("\t"),
        });
    }
    commits
}

fn parse_stashes(lines: &[&str]) -> Vec<GitStash> {
    let mut stashes = Vec::new();
    for line in non_empty(lines) {
        let mut parts = line.split('\t');
        let (Some(reference), Some(hash)) = (parts.next(), parts.next()) else {
            continue;
        };
        if reference.is_empty() || !is_git_hash(hash) {
            continue;
        }
        let time = parts.next();
        let message: Vec<&str> = parts.collect();
        stashes.push(GitStash {
            reference: reference.to_string(),
            hash: hash.to_string(),
            time: seconds(time),
            message: message.join("\t"),
        });
    }
    stashes
}

/// Credentials written into a remote URL are never shown.
pub fn redact_remote_url(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_string();
    };
    let scheme = &url[..scheme_end];
    let mut letters = scheme.bytes();
    let plain = letters.next().is_some_and(|b| b.is_ascii_alphabetic())
        && letters.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'));
    if !plain {
        return url.to_string();
    }
    let rest = &url[scheme_end + 3..];
    // The user part ends at the first `@` that comes before any `/`.
    let authority_end = rest.find('/').unwrap_or(rest.len());
    match rest[..authority_end].rfind('@') {
        Some(at) => format!("{scheme}://{}", &rest[at + 1..]),
        None => url.to_string(),
    }
}

fn parse_remotes(lines: &[&str]) -> Vec<GitRemote> {
    let mut remotes = Vec::new();
    for line in non_empty(lines) {
        let Some((name, rest)) = line.split_once('\t') else {
            continue;
        };
        let Some(url) = rest.strip_suffix(" (fetch)") else {
            continue;
        };
        if name.is_empty()
            || name.chars().any(muxus_core::js::is_js_whitespace)
            || url.is_empty()
            || url.contains(['\r', '\u{2028}', '\u{2029}'])
        {
            continue;
        }
        remotes.push(GitRemote {
            name: name.to_string(),
            url: redact_remote_url(url),
        });
    }
    remotes
}

/// `fatal: `, `error: ` or `warning: ` taken off the start of a line of git's.
fn without_severity(line: &str) -> &str {
    for prefix in ["fatal:", "error:", "warning:"] {
        if let Some(rest) = line.strip_prefix(prefix) {
            return muxus_core::js::js_trim_start(rest);
        }
    }
    line
}

/// Git's own words for a folder outside any repository are not a problem worth showing.
fn folder_problem(lines: &[&str]) -> Option<String> {
    let text = non_empty(lines)
        .into_iter()
        .map(|line| js_trim(without_severity(line)))
        .collect::<Vec<_>>()
        .join("\n");
    if text.is_empty() || text.to_ascii_lowercase().contains("not a git repository") {
        None
    } else {
        Some(text)
    }
}

/// What [`git_status_script`] printed, as the repositories and the folders git refused.
pub fn parse_git_status(output: &str) -> SourceControlStatusResponse {
    let parts = sections(output);
    if !parts.iter().any(|part| part.name == "begin") {
        return SourceControlStatusResponse::Unsupported {
            message: "The host did not run the git script.".into(),
        };
    }
    if parts.iter().any(|part| part.name == "no-git") {
        return SourceControlStatusResponse::NoGit;
    }
    let mut repositories: Vec<GitRepository> = Vec::new();
    let mut problems: Vec<GitFolderProblem> = Vec::new();
    let mut by_root: HashMap<String, usize> = HashMap::new();
    let mut git_version: Option<String> = None;
    let mut folder: Option<String> = None;
    let mut repo: Option<usize> = None;
    let mut staged: HashMap<String, LineCount> = HashMap::new();

    for part in &parts {
        let filled = non_empty(&part.lines);
        let first = filled.first().copied();
        match part.name {
            "version" => {
                git_version = first.map(|line| {
                    let version = line.strip_prefix("git version").map_or(line, |rest| rest);
                    js_trim(version).to_string()
                });
            }
            "folder" => {
                repo = None;
                folder = first.map(str::to_string);
            }
            "children-truncated" => {
                if let Some(folder) = &folder {
                    problems.push(GitFolderProblem {
                        folder: folder.clone(),
                        message: format!(
                            "More than {MAX_CHILD_REPOSITORIES} repositories are in this folder; the first {MAX_CHILD_REPOSITORIES} are listed."
                        ),
                    });
                }
            }
            "folder-error" => {
                if let (Some(folder), Some(message)) = (&folder, folder_problem(&part.lines)) {
                    problems.push(GitFolderProblem {
                        folder: folder.clone(),
                        message,
                    });
                }
            }
            "folder-root" => {
                if let (Some(folder), Some(root)) = (&folder, first)
                    && let Some(known) = by_root.get(root)
                    && !repositories[*known].folders.contains(folder)
                {
                    repositories[*known].folders.push(folder.clone());
                }
            }
            "repo" => {
                let Some(root) = first else {
                    continue;
                };
                by_root.insert(root.to_string(), repositories.len());
                repo = Some(repositories.len());
                repositories.push(GitRepository {
                    root: root.to_string(),
                    folders: folder.iter().cloned().collect(),
                    ..GitRepository::default()
                });
                staged = HashMap::new();
            }
            "state" => {
                if let Some(repo) = repo {
                    repositories[repo].operation = parse_operation(&filled);
                }
            }
            "status" => {
                if let Some(repo) = repo {
                    let parsed = parse_porcelain_v2(&filled);
                    let repository = &mut repositories[repo];
                    repository.head = parsed.head;
                    repository.changes = parsed.changes;
                    if parsed.truncated {
                        repository.truncated = true;
                    }
                }
            }
            "numstat-staged" => staged = parse_numstat(&filled),
            "numstat" => {
                if let Some(repo) = repo {
                    let unstaged = parse_numstat(&filled);
                    for change in &mut repositories[repo].changes {
                        match change.area {
                            GitChangeArea::Staged => with_counts(change, &staged),
                            GitChangeArea::Unstaged => with_counts(change, &unstaged),
                            _ => {}
                        }
                    }
                }
            }
            "stashes" => {
                if let Some(repo) = repo {
                    repositories[repo].stashes = parse_stashes(&part.lines);
                }
            }
            "log" => {
                if let Some(repo) = repo {
                    repositories[repo].commits = parse_commits(&part.lines);
                }
            }
            "remotes" => {
                if let Some(repo) = repo {
                    repositories[repo].remotes = parse_remotes(&part.lines);
                }
            }
            _ => {}
        }
    }
    SourceControlStatusResponse::Ok {
        git_version: git_version.filter(|version| !version.is_empty()),
        repositories,
        problems,
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Text that holds a NUL in its first 8000 bytes is binary, as git decides.
fn looks_binary(content: &[u8]) -> bool {
    content[..content.len().min(8000)].contains(&0)
}

/// What [`git_file_script`] printed.
pub fn parse_git_file(output: &[u8]) -> Result<SourceControlFileResponse, String> {
    let needle = format!("\n{MARKER}content\n");
    let at = find(output, needle.as_bytes());
    // Only what comes before the content is the script's own; the file may say anything.
    let (head, content) = match at {
        Some(at) => (
            &output[..at + needle.len()],
            Some(&output[at + needle.len()..]),
        ),
        None => (output, None),
    };
    // Bytes read one to one, as `latin1` does: the markers are ASCII wherever they are.
    let head: String = head.iter().map(|byte| *byte as char).collect();
    let parts = sections(&head);
    if !parts.iter().any(|part| part.name == "begin") {
        return Err("The host did not run the git script.".into());
    }
    if parts.iter().any(|part| part.name == "gone") {
        return Err("The repository is no longer there.".into());
    }
    if parts.iter().any(|part| part.name == "missing") {
        return Ok(SourceControlFileResponse::Missing);
    }
    let Some(content) = content else {
        let size = parts
            .iter()
            .find(|part| part.name == "size")
            .and_then(|part| non_empty(&part.lines).first().copied())
            .map_or(f64::NAN, number_from_text);
        return Ok(
            if size.is_finite() && size > MAX_SOURCE_CONTROL_FILE_BYTES as f64 {
                SourceControlFileResponse::TooLarge { bytes: size as u64 }
            } else {
                SourceControlFileResponse::Missing
            },
        );
    };
    if looks_binary(content) {
        return Ok(SourceControlFileResponse::Binary);
    }
    Ok(SourceControlFileResponse::Ok {
        text: String::from_utf8_lossy(content).into_owned(),
    })
}

/// `git diff --name-status -M`: a status letter (with a score for renames), then one or two paths.
pub fn parse_name_status(lines: &[&str]) -> Vec<GitFileChange> {
    let mut files = Vec::new();
    for line in non_empty(lines) {
        let mut parts = line.split('\t');
        let code = parts.next().unwrap_or_default();
        let (Some(kind), Some(first)) = (change_kind(code.chars().next()), parts.next()) else {
            continue;
        };
        let moved = matches!(kind, GitChangeKind::Renamed | GitChangeKind::Copied);
        match parts.next().filter(|_| moved) {
            Some(second) => files.push(GitFileChange {
                orig_path: Some(unquote_git_path(first)),
                ..GitFileChange::new(unquote_git_path(second), GitChangeArea::Staged, kind)
            }),
            None => files.push(GitFileChange::new(
                unquote_git_path(first),
                GitChangeArea::Staged,
                kind,
            )),
        }
    }
    files
}

/// What [`git_commit_script`] printed.
pub fn parse_git_commit(output: &str, hash: &str) -> Result<SourceControlCommitResponse, String> {
    let parts = sections(output);
    if !parts.iter().any(|part| part.name == "begin") {
        return Err("The host did not run the git script.".into());
    }
    if parts.iter().any(|part| part.name == "gone") {
        return Err("The repository is no longer there.".into());
    }
    let lines = |name: &str| -> &[&str] {
        parts
            .iter()
            .find(|part| part.name == name)
            .map_or(&[], |part| part.lines.as_slice())
    };
    let meta = non_empty(lines("meta"))
        .first()
        .copied()
        .unwrap_or_default();
    let mut meta = meta.split('\t');
    let full_hash = meta.next().unwrap_or_default();
    if full_hash.is_empty() {
        return Err(format!("The commit {hash} is not in the repository."));
    }
    let time = meta.next();
    let author = meta.next();
    let parent = non_empty(lines("parent"))
        .first()
        .map(|line| js_trim(line).to_string())
        .filter(|parent| !parent.is_empty());
    let counts = parse_numstat(&non_empty(lines("numstat")));
    let mut files = parse_name_status(lines("files"));
    for file in &mut files {
        with_counts(file, &counts);
    }
    let message = lines("message").join("\n");
    let message = muxus_core::js::js_trim_end(message.trim_start_matches('\n')).to_string();
    let truncated = files.len() >= MAX_LISTED_CHANGES;
    Ok(SourceControlCommitResponse {
        hash: full_hash.to_string(),
        message,
        author: author.unwrap_or_default().to_string(),
        time: seconds(time),
        parent,
        files,
        truncated,
    })
}

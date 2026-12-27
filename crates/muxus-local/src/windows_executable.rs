//! Where Windows keeps a program named without a folder
//! (`server/src/local/windows-executable.ts`).

use std::collections::HashMap;

use crate::platform::{Platform, env_var};

/// Tried for a name without one, in the order Windows itself prefers them.
const EXTENSIONS: [&str; 2] = [".com", ".exe"];

fn is_file(file: &str) -> bool {
    // Not a followed lookup: an app execution alias, as the Store's pwsh.exe is, can be
    // started but not followed.
    std::fs::symlink_metadata(file).is_ok_and(|metadata| !metadata.is_dir())
}

/// `"C:\tools"` without its quotes.
fn unquoted(text: &str) -> &str {
    let text = text.trim();
    text.strip_prefix('"')
        .and_then(|rest| rest.strip_suffix('"'))
        .unwrap_or(text)
}

/// A Windows path that names its folder from the root of a drive or a share.
fn is_absolute(folder: &str) -> bool {
    let bytes = folder.as_bytes();
    let separator = |byte: u8| byte == b'\\' || byte == b'/';
    match bytes {
        [first, ..] if separator(*first) => true,
        [drive, b':', third, ..] => drive.is_ascii_alphabetic() && separator(*third),
        _ => false,
    }
}

/// Whether a file name ends in an extension, as Node's `path.win32.extname` tells.
fn has_extension(name: &str) -> bool {
    match name.rfind('.') {
        Some(dot) => dot > 0 && name != "..",
        None => false,
    }
}

fn join(folder: &str, name: &str) -> String {
    let folder = folder.replace('/', "\\");
    format!("{}\\{name}", folder.trim_end_matches('\\'))
}

/// The full path of a program named without a folder, such as `wsl.exe`, or nothing when
/// Windows has none of that name. A name with a folder is returned as it is.
///
/// A pty library looks names up itself, but not in System32 when the PATH leaves it out. An app
/// installed from the Microsoft Store is started in System32, where wsl.exe and cmd.exe are.
/// The working directory is never searched.
pub fn resolve_windows_executable(
    name: &str,
    env: &HashMap<String, String>,
    exists: impl Fn(&str) -> bool,
) -> Option<String> {
    let program = unquoted(name);
    if program.contains(['\\', '/', ':']) {
        return Some(program.to_string());
    }
    let variable = |name: &str| {
        env_var(env, name, Platform::Windows)
            .map(String::as_str)
            .filter(|value| !value.is_empty())
    };
    let system_root = variable("SystemRoot")
        .or_else(|| variable("windir"))
        .unwrap_or(r"C:\Windows");
    let path = env_var(env, "PATH", Platform::Windows)
        .map(String::as_str)
        .unwrap_or("");
    let system32 = join(system_root, "System32");
    let folders = path
        .split(';')
        .map(unquoted)
        .chain([system32.as_str(), system_root])
        .filter(|folder| is_absolute(folder));
    let names: Vec<String> = if has_extension(program) {
        vec![program.to_string()]
    } else {
        EXTENSIONS
            .iter()
            .map(|extension| format!("{program}{extension}"))
            .collect()
    };
    for folder in folders {
        for candidate in &names {
            let file = join(folder, candidate);
            if exists(&file) {
                return Some(file);
            }
        }
    }
    None
}

/// The same, asking the disk.
pub fn find_windows_executable(name: &str, env: &HashMap<String, String>) -> Option<String> {
    resolve_windows_executable(name, env, is_file)
}

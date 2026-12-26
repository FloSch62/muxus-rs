//! Port of `tests/unit/server/windows-executable.test.ts`.

use std::cell::RefCell;
use std::collections::HashMap;

use muxus_local::windows_executable::resolve_windows_executable;

const WSL: &str = r"C:\Windows\System32\wsl.exe";

fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect()
}

fn resolve(name: &str, path: &str, files: &[&str]) -> Option<String> {
    let present: Vec<String> = files.iter().map(|file| file.to_lowercase()).collect();
    resolve_windows_executable(
        name,
        &env(&[("PATH", path), ("SystemRoot", r"C:\Windows")]),
        |file| present.contains(&file.to_lowercase()),
    )
}

#[test]
fn finds_a_program_in_the_first_folder_of_the_path_that_has_it() {
    let files = [r"C:\a\tool.exe", r"C:\b\tool.exe"];
    assert_eq!(
        resolve("tool.exe", r#"C:\none;"C:\b";C:\a"#, &files).as_deref(),
        Some(r"C:\b\tool.exe")
    );
}

#[test]
fn finds_one_in_the_last_folder_of_the_path_and_in_system32_without_any_path() {
    assert_eq!(
        resolve("wsl.exe", r"C:\tools;C:\Windows\System32", &[WSL]).as_deref(),
        Some(WSL)
    );
    assert_eq!(resolve("wsl.exe", "", &[WSL]).as_deref(), Some(WSL));
}

#[test]
fn adds_the_extension_that_was_left_out() {
    assert_eq!(resolve("wsl", "", &[WSL]).as_deref(), Some(WSL));
}

#[test]
fn never_looks_in_the_working_directory() {
    let asked = RefCell::new(Vec::new());
    let found = resolve_windows_executable("wsl.exe", &env(&[("PATH", ".;;relative")]), |file| {
        asked.borrow_mut().push(file.to_string());
        false
    });
    assert_eq!(found, None);
    assert_eq!(asked.into_inner(), [WSL, r"C:\Windows\wsl.exe"]);
}

#[test]
fn leaves_a_path_as_it_is() {
    assert_eq!(
        resolve(r#""C:\my tools\sh.exe""#, "", &[]).as_deref(),
        Some(r"C:\my tools\sh.exe")
    );
}

/// Windows spells the variable `Path`, and the folder of Windows `windir` where `SystemRoot` is
/// missing.
#[test]
fn reads_the_variables_as_windows_spells_them() {
    let found = resolve_windows_executable(
        "tool",
        &env(&[("Path", r"D:\bin"), ("windir", r"D:\Win")]),
        |file| file == r"D:\Win\System32\tool.com" || file == r"D:\Win\tool.exe",
    );
    assert_eq!(found.as_deref(), Some(r"D:\Win\System32\tool.com"));
}

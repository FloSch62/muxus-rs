//! What the file pane's actions take (port of `client/src/components/files/file-targets.ts`).

use muxus_core::api::SftpEntry;
use muxus_ssh::sftp::local::local_native_path;

use super::placement::is_folder_entry;

/// What "Copy path" copies: one path to a line, spelled as the system the files are on spells
/// them.
pub fn copied_paths<'a>(paths: impl IntoIterator<Item = &'a str>, windows: bool) -> String {
    paths
        .into_iter()
        .map(|path| local_native_path(path, windows).unwrap_or_else(|| path.to_string()))
        .collect::<Vec<_>>()
        .join("\n")
}

/// The part of a name that Rename selects: without the extension of a file, but all of a name
/// such as `.bashrc`.
pub fn renamed_part(entry: &SftpEntry) -> &str {
    if is_folder_entry(entry) {
        return &entry.name;
    }
    match entry.name.rfind('.') {
        Some(dot) if dot > 0 => &entry.name[..dot],
        _ => &entry.name,
    }
}

#[cfg(test)]
mod tests {
    //! Port of the cases of tests/unit/client/file-targets.test.ts on paths and names.

    use muxus_core::api::SftpEntryType;

    use super::*;

    fn entry(name: &str, kind: SftpEntryType) -> SftpEntry {
        SftpEntry {
            name: name.into(),
            kind,
            size: None,
            mtime_ms: None,
            mode: None,
            owner: None,
            group: None,
            target: (kind == SftpEntryType::Link).then_some(SftpEntryType::Dir),
            download_ticket: None,
        }
    }

    #[test]
    fn puts_one_path_on_each_line_spelled_as_on_the_system_the_files_are_on() {
        assert_eq!(
            copied_paths(["/home/notes", "/home/my files"], false),
            "/home/notes\n/home/my files"
        );
        assert_eq!(
            copied_paths(["/C:/Users/me/my files", "/D:"], true),
            "C:\\Users\\me\\my files\nD:\\"
        );
    }

    #[test]
    fn keeps_the_path_of_a_place_windows_has_no_path_for() {
        assert_eq!(copied_paths(["/wsl.localhost"], true), "/wsl.localhost");
    }

    #[test]
    fn leaves_the_extension_of_a_file_alone() {
        assert_eq!(
            renamed_part(&entry("README.md", SftpEntryType::File)),
            "README"
        );
        assert_eq!(
            renamed_part(&entry("backup.tar.gz", SftpEntryType::File)),
            "backup.tar"
        );
    }

    #[test]
    fn takes_the_whole_name_of_a_folder_of_a_dotfile_and_of_a_file_without_an_extension() {
        assert_eq!(
            renamed_part(&entry("release.d", SftpEntryType::Dir)),
            "release.d"
        );
        assert_eq!(
            renamed_part(&entry("current.d", SftpEntryType::Link)),
            "current.d"
        );
        assert_eq!(
            renamed_part(&entry(".bashrc", SftpEntryType::File)),
            ".bashrc"
        );
        assert_eq!(
            renamed_part(&entry("Makefile", SftpEntryType::File)),
            "Makefile"
        );
    }
}

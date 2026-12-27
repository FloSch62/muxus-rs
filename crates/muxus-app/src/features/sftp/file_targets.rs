//! What the file pane's actions take (port of `client/src/components/files/file-targets.ts`).

use std::collections::HashSet;
use std::future::Future;

use muxus_core::api::SftpEntry;
use muxus_ssh::sftp::local::local_native_path;
use muxus_ssh::sftp::transfer_queue::{Job, JobError, Places, each_in_turn, no_answer};

use super::placement::is_folder_entry;
use super::view::FileRow;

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

/// Delete a selected tree only once, even when children were selected first.
pub fn deletion_roots(targets: &[FileRow]) -> Vec<FileRow> {
    let folders: HashSet<&str> = targets
        .iter()
        .filter(|row| is_folder_entry(&row.entry))
        .map(|row| row.key.as_str())
        .collect();
    targets
        .iter()
        .filter(|row| {
            !row.key
                .match_indices('/')
                .any(|(slash, _)| folders.contains(&row.key[..slash]))
        })
        .cloned()
        .collect()
}

/// Delete files and folders, the files a few at a time. What fails beside others is tried
/// again, which a folder must never be: what a limit or an error kept of it would be deleted
/// after all. So a folder goes alone.
pub async fn delete_in_turn<'a, F, E>(
    rows: &'a [FileRow],
    remove: impl Fn(&'a str) -> F,
    places: Places,
) -> Result<(), E>
where
    F: Future<Output = Result<(), E>>,
    E: JobError,
{
    let job = Job {
        cancel: None,
        places,
    };
    each_in_turn(
        rows,
        |row: &'a FileRow, _| remove(&row.path),
        &job,
        |row| !is_folder_entry(&row.entry),
        no_answer,
    )
    .await
}

#[cfg(test)]
mod tests {
    //! Port of tests/unit/client/file-targets.test.ts.

    use std::cell::RefCell;
    use std::pin::Pin;
    use std::task::{Context, Poll};

    use futures_lite::future::block_on;
    use muxus_core::api::SftpEntryType;
    use muxus_session::ApiError;

    use super::*;

    fn row(key: &str, kind: SftpEntryType) -> FileRow {
        let name = key.rsplit('/').next().unwrap();
        FileRow {
            key: key.into(),
            entry: entry(name, kind),
            path: format!("/home/{key}"),
            depth: key.matches('/').count(),
            expanded: false,
            loading: false,
        }
    }

    fn file(key: &str) -> FileRow {
        row(key, SftpEntryType::File)
    }

    fn keys(rows: &[FileRow]) -> Vec<&str> {
        rows.iter().map(|row| row.key.as_str()).collect()
    }

    #[test]
    fn keeps_selection_order_and_never_removes_a_child_twice_even_if_it_was_selected_first() {
        let picked = [
            file("a/sub/report"),
            file("b"),
            row("a/sub", SftpEntryType::Dir),
            row("a", SftpEntryType::Dir),
            file("a2/report"),
        ];
        assert_eq!(keys(&deletion_roots(&picked)), ["b", "a", "a2/report"]);
    }

    #[test]
    fn treats_a_link_to_a_folder_like_a_folder_and_respects_full_path_components() {
        let picked = [
            file("a/link/sub"),
            row("a/link", SftpEntryType::Link),
            file("b/link/sub"),
            file("a/links/sub"),
        ];
        assert_eq!(
            keys(&deletion_roots(&picked)),
            ["a/link", "b/link/sub", "a/links/sub"]
        );
    }

    #[test]
    fn preserves_the_pairwise_result_for_overlapping_selections() {
        let rows: Vec<FileRow> = ["a", "aa", "b/a"]
            .into_iter()
            .flat_map(|key| {
                [
                    row(key, SftpEntryType::Dir),
                    row(&format!("{key}/sub"), SftpEntryType::Dir),
                    file(&format!("{key}/sub/file")),
                    file(&format!("{key}/sibling")),
                ]
            })
            .collect();
        for mask in 0u32..(1 << rows.len()) {
            let picked: Vec<FileRow> = rows
                .iter()
                .enumerate()
                .filter(|(n, _)| mask & (1 << n) != 0)
                .map(|(_, row)| row.clone())
                .collect();
            let roots: Vec<FileRow> = picked
                .iter()
                .filter(|candidate| {
                    !picked.iter().any(|other| {
                        other.entry.kind == SftpEntryType::Dir
                            && candidate.key.starts_with(&format!("{}/", other.key))
                    })
                })
                .cloned()
                .collect();
            assert_eq!(deletion_roots(&picked), roots, "selection {mask:b}");
        }
    }

    /// Comes back to the caller a few times before it is done, as a request on its way does.
    struct OnItsWay(u8);

    impl Future for OnItsWay {
        type Output = ();
        fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
            if self.0 == 0 {
                return Poll::Ready(());
            }
            self.0 -= 1;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }

    /// The paths in the order their deletion began, and those that ran beside a folder's.
    #[derive(Default)]
    struct Host {
        asked: RefCell<Vec<String>>,
        beside_folder: RefCell<Vec<String>>,
        under_way: RefCell<Vec<String>>,
    }

    impl Host {
        async fn remove(&self, path: &str, refuse: &str) -> Result<(), ApiError> {
            self.asked.borrow_mut().push(path.into());
            self.under_way.borrow_mut().push(path.into());
            {
                let under_way = self.under_way.borrow();
                if under_way.len() > 1 && under_way.iter().any(|one| one.ends_with("folder")) {
                    self.beside_folder.borrow_mut().push(path.into());
                }
            }
            OnItsWay(5).await;
            self.under_way.borrow_mut().retain(|one| one != path);
            if path.ends_with(refuse) {
                return Err(ApiError::new(500, "Permission denied"));
            }
            Ok(())
        }
    }

    #[test]
    fn never_asks_twice_for_a_folder_which_would_delete_what_it_was_stopped_at() {
        let rows = [
            file("a"),
            file("b"),
            file("c"),
            row("folder", SftpEntryType::Dir),
            file("d"),
            file("e"),
        ];
        let host = Host::default();
        let result = block_on(delete_in_turn(
            &rows,
            |path| host.remove(path, "folder"),
            Places::own(),
        ));
        assert_eq!(result.unwrap_err().message, "Permission denied");
        assert_eq!(
            *host.asked.borrow(),
            ["/home/a", "/home/b", "/home/c", "/home/folder"]
        );
        assert!(host.beside_folder.borrow().is_empty());
    }

    #[test]
    fn tries_a_file_once_more_alone_as_some_devices_manage_one_at_a_time() {
        let rows: Vec<FileRow> = ["a", "b", "c", "d", "e", "f", "g", "h"]
            .into_iter()
            .map(file)
            .collect();
        let host = Host::default();
        let result = block_on(delete_in_turn(
            &rows,
            |path| host.remove(path, "d"),
            Places::own(),
        ));
        assert_eq!(result.unwrap_err().message, "Permission denied");
        let asked = host.asked.borrow();
        assert_eq!(asked.iter().filter(|path| *path == "/home/d").count(), 2);
        assert!(!asked.contains(&"/home/h".to_string()));
    }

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

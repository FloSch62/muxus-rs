//! Multi-selection in the file browser (port of `client/src/sftp-selection.ts`), kept free of
//! the UI so it can be tested. It works like a file manager: a click selects one entry,
//! Ctrl-click (Command-click on macOS) adds or removes one, and Shift-click selects the run from
//! the entry clicked last. As in the host tree, the run is re-derived from what was selected
//! around that anchor, so moving the Shift-click back shrinks it again.

use std::collections::HashSet;

use muxus_core::api::{SftpEntry, SftpEntryType};

/// The entry a Shift-click runs from, and what was selected besides the run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SftpAnchor {
    pub name: String,
    pub base: HashSet<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SftpSelection {
    pub names: HashSet<String>,
    pub anchor: Option<SftpAnchor>,
}

impl SftpSelection {
    pub fn contains(&self, name: &str) -> bool {
        self.names.contains(name)
    }

    pub fn is_empty(&self) -> bool {
        self.names.is_empty()
    }

    /// Just `name`, anchored there.
    fn only(name: &str) -> Self {
        Self {
            names: HashSet::from([name.to_string()]),
            anchor: Some(SftpAnchor {
                name: name.to_string(),
                base: HashSet::new(),
            }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SftpSelectGesture {
    Only,
    Toggle,
    Extend,
}

/// What a click with these modifiers does to the selection.
pub fn sftp_select_gesture(ctrl: bool, meta: bool, shift: bool, is_mac: bool) -> SftpSelectGesture {
    if shift {
        return SftpSelectGesture::Extend;
    }
    // Ctrl-click is the secondary click on macOS.
    if if is_mac { meta } else { ctrl } {
        return SftpSelectGesture::Toggle;
    }
    SftpSelectGesture::Only
}

/// What a click does to an entry: open it, only select it, or nothing at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileClickOutcome {
    Open,
    Select,
    Ignore,
}

/// What a click does where a single click opens. `clicks` is the click's count: 1 and 2 for
/// the two clicks of a double-click. `opens` is whether a click opens this entry at all: a
/// folder, or a file the editor in reach takes.
///
/// Ctrl/Cmd-click and Shift-click select, as they do where a double-click opens. The rest of a
/// double-click does nothing: the entry is open already, and once a folder has opened, the
/// pointer is over an entry of that folder.
pub fn file_click_outcome(
    clicks: usize,
    gesture: SftpSelectGesture,
    opens: bool,
) -> FileClickOutcome {
    if gesture != SftpSelectGesture::Only || !opens {
        return FileClickOutcome::Select;
    }
    if clicks > 1 {
        FileClickOutcome::Ignore
    } else {
        FileClickOutcome::Open
    }
}

/// Whether a double-click opens an entry where a single click opens. A folder was opened by
/// the first of the two clicks. A file is opened for good, which keeps the one the first click
/// only showed, but only when both clicks were on it: the first may have opened the folder it
/// is in.
pub fn double_click_opens_file(folder: bool, both_clicks_on_it: bool) -> bool {
    !folder && both_clicks_on_it
}

/// Apply a click on `name`; `order` is the listing as shown.
pub fn select_sftp_entry(
    selection: &SftpSelection,
    name: &str,
    gesture: SftpSelectGesture,
    order: &[String],
) -> SftpSelection {
    match gesture {
        SftpSelectGesture::Toggle => {
            let mut names = selection.names.clone();
            if !names.remove(name) {
                names.insert(name.to_string());
            }
            SftpSelection {
                anchor: Some(SftpAnchor {
                    name: name.to_string(),
                    base: names.clone(),
                }),
                names,
            }
        }
        SftpSelectGesture::Extend if selection.anchor.is_some() => {
            let anchor = selection.anchor.clone().expect("an anchor");
            let to = order.iter().position(|entry| entry == name);
            // An anchor no longer listed, such as a file deleted since, starts the run at the
            // click.
            let from = order.iter().position(|entry| *entry == anchor.name).or(to);
            let mut names = anchor.base.clone();
            if let (Some(from), Some(to)) = (from, to) {
                names.extend(order[from.min(to)..=from.max(to)].iter().cloned());
            }
            SftpSelection {
                names,
                anchor: Some(anchor),
            }
        }
        _ => SftpSelection::only(name),
    }
}

/// A right-click keeps a selection it lands in, and otherwise selects just that entry.
pub fn sftp_context_selection(selection: &SftpSelection, name: &str) -> SftpSelection {
    if selection.contains(name) {
        selection.clone()
    } else {
        SftpSelection::only(name)
    }
}

/// Every listed entry, for Ctrl/Cmd+A.
pub fn select_all_sftp_entries(order: &[String]) -> SftpSelection {
    SftpSelection {
        names: order.iter().cloned().collect(),
        anchor: None,
    }
}

/// The selection without names the listing no longer shows, such as rows a filter hides, so a
/// later Shift-click run cannot bring them back either. `None` while every selected entry is
/// still shown: the selection stays as it is.
pub fn visible_sftp_selection(
    selection: &SftpSelection,
    order: &[String],
) -> Option<SftpSelection> {
    let shown: HashSet<&str> = order.iter().map(String::as_str).collect();
    let all_shown =
        |names: &HashSet<String>| names.iter().all(|name| shown.contains(name.as_str()));
    let anchor_shown = selection
        .anchor
        .as_ref()
        .is_none_or(|anchor| all_shown(&anchor.base));
    if all_shown(&selection.names) && anchor_shown {
        return None;
    }
    let keep = |from: &HashSet<String>| -> HashSet<String> {
        from.iter()
            .filter(|name| shown.contains(name.as_str()))
            .cloned()
            .collect()
    };
    Some(SftpSelection {
        names: keep(&selection.names),
        anchor: selection.anchor.as_ref().map(|anchor| SftpAnchor {
            name: anchor.name.clone(),
            base: keep(&anchor.base),
        }),
    })
}

/// The selected entries in listing order; names gone since the last refresh drop out.
pub fn selected_sftp_entries<'a>(
    entries: &'a [SftpEntry],
    selection: &SftpSelection,
) -> Vec<&'a SftpEntry> {
    entries
        .iter()
        .filter(|entry| selection.contains(&entry.name))
        .collect()
}

/// "3 files and 1 folder": what a bulk action is about to touch.
pub fn sftp_entry_count(entries: &[&SftpEntry]) -> String {
    let folders = entries
        .iter()
        .filter(|entry| entry.kind == SftpEntryType::Dir)
        .count();
    let others = entries.len() - folders;
    let plural = |count: usize, one: &str, many: &str| {
        format!("{count} {}", if count == 1 { one } else { many })
    };
    let mut parts = Vec::new();
    if others > 0 {
        parts.push(plural(others, "file", "files"));
    }
    if folders > 0 {
        parts.push(plural(folders, "folder", "folders"));
    }
    parts.join(" and ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use SftpSelectGesture::{Extend, Only, Toggle};

    fn order() -> Vec<String> {
        ["logs", "a.txt", "b.txt", "c.txt", "d.txt"]
            .into_iter()
            .map(String::from)
            .collect()
    }

    fn names(selection: &SftpSelection) -> Vec<String> {
        let mut names: Vec<String> = selection.names.iter().cloned().collect();
        names.sort();
        names
    }

    fn empty() -> SftpSelection {
        SftpSelection::default()
    }

    #[test]
    fn toggles_with_ctrl_on_windows_and_linux_and_with_command_on_macos() {
        assert_eq!(sftp_select_gesture(true, false, false, false), Toggle);
        assert_eq!(sftp_select_gesture(false, true, false, true), Toggle);
        // Ctrl-click is the secondary click on macOS, and Command is not a selection key
        // elsewhere.
        assert_eq!(sftp_select_gesture(true, false, false, true), Only);
        assert_eq!(sftp_select_gesture(false, true, false, false), Only);
    }

    #[test]
    fn extends_with_shift_and_selects_one_entry_otherwise() {
        assert_eq!(sftp_select_gesture(false, false, true, false), Extend);
        assert_eq!(sftp_select_gesture(true, false, true, false), Extend);
        assert_eq!(sftp_select_gesture(false, false, false, true), Only);
    }

    #[test]
    fn selects_only_the_clicked_entry_on_a_plain_click() {
        let toggled = select_sftp_entry(&empty(), "a.txt", Toggle, &order());
        assert_eq!(
            names(&select_sftp_entry(&toggled, "c.txt", Only, &order())),
            ["c.txt"]
        );
    }

    #[test]
    fn adds_and_removes_entries_with_ctrl_or_cmd_click() {
        let one = select_sftp_entry(&empty(), "a.txt", Only, &order());
        let two = select_sftp_entry(&one, "c.txt", Toggle, &order());
        assert_eq!(names(&two), ["a.txt", "c.txt"]);
        assert_eq!(
            names(&select_sftp_entry(&two, "a.txt", Toggle, &order())),
            ["c.txt"]
        );
    }

    #[test]
    fn selects_the_run_from_the_last_click_with_shift_in_either_direction() {
        let anchored = select_sftp_entry(&empty(), "b.txt", Only, &order());
        assert_eq!(
            names(&select_sftp_entry(&anchored, "d.txt", Extend, &order())),
            ["b.txt", "c.txt", "d.txt"]
        );
        assert_eq!(
            names(&select_sftp_entry(&anchored, "logs", Extend, &order())),
            ["a.txt", "b.txt", "logs"]
        );
    }

    #[test]
    fn shrinks_the_run_again_when_the_shift_click_moves_back() {
        let anchored = select_sftp_entry(&empty(), "a.txt", Only, &order());
        let long = select_sftp_entry(&anchored, "d.txt", Extend, &order());
        assert_eq!(
            names(&select_sftp_entry(&long, "b.txt", Extend, &order())),
            ["a.txt", "b.txt"]
        );
    }

    #[test]
    fn keeps_what_was_ctrl_or_cmd_selected_before_the_run() {
        let first = select_sftp_entry(&empty(), "logs", Only, &order());
        let anchored = select_sftp_entry(&first, "c.txt", Toggle, &order());
        assert_eq!(
            names(&select_sftp_entry(&anchored, "d.txt", Extend, &order())),
            ["c.txt", "d.txt", "logs"]
        );
    }

    #[test]
    fn treats_shift_click_without_an_anchor_or_on_an_anchor_gone_since_as_a_fresh_start() {
        assert_eq!(
            names(&select_sftp_entry(&empty(), "c.txt", Extend, &order())),
            ["c.txt"]
        );
        let mut with_gone = order();
        with_gone.push("gone.txt".into());
        let anchored = select_sftp_entry(&empty(), "gone.txt", Only, &with_gone);
        assert_eq!(
            names(&select_sftp_entry(&anchored, "c.txt", Extend, &order())),
            ["c.txt"]
        );
    }

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| value.to_string()).collect()
    }

    const LISTED: [&str; 5] = [".ssh", "logs", ".bashrc", "a.txt", "b.txt"];
    const SHOWN: [&str; 3] = ["logs", "a.txt", "b.txt"];

    #[test]
    fn drops_selected_entries_the_listing_no_longer_shows() {
        let all = select_all_sftp_entries(&strings(&LISTED));
        let visible = visible_sftp_selection(&all, &strings(&SHOWN)).expect("a pruned selection");
        assert_eq!(names(&visible), ["a.txt", "b.txt", "logs"]);
    }

    #[test]
    fn keeps_the_selection_as_it_is_while_every_selected_entry_is_shown() {
        let selection = select_sftp_entry(&empty(), "a.txt", Only, &strings(&LISTED));
        assert_eq!(visible_sftp_selection(&selection, &strings(&SHOWN)), None);
        assert_eq!(visible_sftp_selection(&empty(), &[]), None);
    }

    #[test]
    fn keeps_a_hidden_entry_out_of_a_later_shift_click_run() {
        let first = select_sftp_entry(&empty(), "a.txt", Only, &strings(&LISTED));
        let anchored = select_sftp_entry(&first, ".bashrc", Toggle, &strings(&LISTED));
        let visible =
            visible_sftp_selection(&anchored, &strings(&SHOWN)).expect("a pruned selection");
        assert_eq!(names(&visible), ["a.txt"]);
        assert_eq!(
            names(&select_sftp_entry(
                &visible,
                "b.txt",
                Extend,
                &strings(&SHOWN)
            )),
            ["a.txt", "b.txt"]
        );
    }

    #[test]
    fn keeps_a_selection_the_right_click_lands_in_and_replaces_one_it_misses() {
        let selection = select_sftp_entry(
            &select_sftp_entry(&empty(), "a.txt", Only, &order()),
            "b.txt",
            Toggle,
            &order(),
        );
        assert_eq!(sftp_context_selection(&selection, "b.txt"), selection);
        assert_eq!(
            names(&sftp_context_selection(&selection, "d.txt")),
            ["d.txt"]
        );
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
            target: None,
            download_ticket: None,
            target: None,
        }
    }

    fn entries() -> Vec<SftpEntry> {
        vec![
            entry("logs", SftpEntryType::Dir),
            entry("a.txt", SftpEntryType::File),
            entry("b.txt", SftpEntryType::File),
        ]
    }

    #[test]
    fn selects_everything_with_ctrl_or_cmd_a_and_lists_entries_in_listing_order() {
        let entries = entries();
        let order: Vec<String> = entries.iter().map(|entry| entry.name.clone()).collect();
        let all = select_all_sftp_entries(&order);
        let selected: Vec<&str> = selected_sftp_entries(&entries, &all)
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(selected, ["logs", "a.txt", "b.txt"]);
    }

    #[test]
    fn drops_names_that_are_no_longer_listed() {
        let entries = entries();
        let selection = SftpSelection {
            names: HashSet::from(["b.txt".to_string(), "deleted.txt".to_string()]),
            anchor: None,
        };
        let selected = selected_sftp_entries(&entries, &selection);
        assert_eq!(selected, [&entry("b.txt", SftpEntryType::File)]);
    }

    #[test]
    fn counts_files_and_folders_for_confirmations() {
        let entries = entries();
        let all: Vec<&SftpEntry> = entries.iter().collect();
        assert_eq!(sftp_entry_count(&all), "2 files and 1 folder");
        assert_eq!(sftp_entry_count(&all[1..2]), "1 file");
        let logs = entry("logs", SftpEntryType::Dir);
        let tmp = entry("tmp", SftpEntryType::Dir);
        assert_eq!(sftp_entry_count(&[&logs, &tmp]), "2 folders");
    }

    #[test]
    fn opens_a_folder_or_a_file_the_editor_takes_on_a_plain_click() {
        assert_eq!(file_click_outcome(1, Only, true), FileClickOutcome::Open);
    }

    #[test]
    fn only_selects_what_a_click_does_not_open() {
        assert_eq!(file_click_outcome(1, Only, false), FileClickOutcome::Select);
        assert_eq!(file_click_outcome(2, Only, false), FileClickOutcome::Select);
    }

    #[test]
    fn selects_with_ctrl_or_cmd_and_shift_as_where_a_double_click_opens() {
        assert_eq!(
            file_click_outcome(1, Toggle, true),
            FileClickOutcome::Select
        );
        assert_eq!(
            file_click_outcome(1, Extend, true),
            FileClickOutcome::Select
        );
        assert_eq!(
            file_click_outcome(2, Toggle, true),
            FileClickOutcome::Select
        );
    }

    #[test]
    fn does_nothing_on_the_rest_of_a_double_click() {
        // The pointer may be over another entry by then.
        assert_eq!(file_click_outcome(2, Only, true), FileClickOutcome::Ignore);
        assert_eq!(file_click_outcome(3, Only, true), FileClickOutcome::Ignore);
    }

    #[test]
    fn opens_a_file_for_good_on_a_double_click_which_keeps_the_one_the_first_click_showed() {
        assert!(double_click_opens_file(false, true));
    }

    #[test]
    fn opens_nothing_more_on_a_double_click_on_a_folder_its_first_click_opened_it() {
        assert!(!double_click_opens_file(true, true));
    }

    #[test]
    fn leaves_alone_a_file_that_only_the_second_click_landed_on() {
        // The first click opened a folder, and this file is where the pointer then was.
        assert!(!double_click_opens_file(false, false));
        assert!(!double_click_opens_file(true, false));
    }
}

//! The file browser as a tool pane in a tab (the files of `client/src/components/ToolPane.tsx`).
//!
//! The pane's heading already says what the pane shows and whose it is, so the browser
//! draws no title row of its own: whoever draws the heading puts
//! [`SftpPanel::header_actions`] there. Where the browser is left is read with
//! [`SftpPanel::place_now`], to hand back as [`FilesToolPane::place`] when the tab is shown
//! again.

use muxus_ssh::sftp::LOCAL_FILES_CONNECTION;
use muxus_ssh::sftp::local::local_browser_path;
use muxus_ui::gpui_kit::{AppContext, Context, Entity, Window};

use super::panel::{SftpPanel, SftpPanelOptions};
use super::placement::SftpPlace;

/// What a tab says of the files it shows as a tool.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FilesToolPane {
    /// The tab's own connection; none for a local session, whose files are this computer's.
    pub conn_id: Option<String>,
    /// The session is a local one.
    pub local: bool,
    pub tab_id: String,
    /// The tab's title.
    pub title: String,
    /// False while the tab is behind another.
    pub shown: bool,
    /// Where the browser was left (`sftpPlace`).
    pub place: Option<SftpPlace>,
    /// The folder the session's terminal is in, to start there.
    pub terminal_cwd: Option<String>,
}

impl FilesToolPane {
    /// The connection whose files are shown: none until the session is connected.
    pub fn connection(&self) -> Option<String> {
        if self.local {
            Some(LOCAL_FILES_CONNECTION.into())
        } else {
            self.conn_id.clone()
        }
    }

    /// Where the browser starts: the terminal's folder, as a file browser writes it.
    pub fn initial_path(&self, windows: bool) -> Option<String> {
        let cwd = self.terminal_cwd.as_deref()?;
        if self.local {
            local_browser_path(cwd, windows)
        } else {
            Some(cwd.to_string())
        }
    }

    fn options(&self, conn_id: String) -> SftpPanelOptions {
        let mut options = SftpPanelOptions::new(conn_id);
        options.fill = true;
        options.headless = true;
        options.shown = self.shown;
        options.host_label = Some(self.title.clone());
        options.tab_id = Some(self.tab_id.clone());
        options.place = self.place.clone();
        if let Some(path) = self.initial_path(cfg!(windows)) {
            options.initial_path = path;
        }
        options
    }
}

/// The browser of a tab that shows files as a tool; none until the session is connected.
/// A file opened in it comes as [`super::panel::SftpPanelEvent::OpenFile`] or `PreviewFile`,
/// for the editor of the tab (a local file by its browser path: see
/// `muxus_ssh::sftp::local::local_native_path`).
pub fn files_tool_pane<T: 'static>(
    pane: &FilesToolPane,
    window: &mut Window,
    cx: &mut Context<T>,
) -> Option<Entity<SftpPanel>> {
    let options = pane.options(pane.connection()?);
    Some(cx.new(|cx| SftpPanel::new(options, window, cx)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane() -> FilesToolPane {
        FilesToolPane {
            conn_id: Some("conn-1".into()),
            tab_id: "tab-1".into(),
            title: "web-01".into(),
            shown: true,
            terminal_cwd: Some("/srv/app".into()),
            ..FilesToolPane::default()
        }
    }

    #[test]
    fn shows_the_sessions_files_or_this_computers_for_a_local_session() {
        assert_eq!(pane().connection().as_deref(), Some("conn-1"));
        // Until the session is connected there are no files to show.
        let connecting = FilesToolPane {
            conn_id: None,
            ..pane()
        };
        assert_eq!(connecting.connection(), None);
        let local = FilesToolPane {
            conn_id: None,
            local: true,
            ..pane()
        };
        assert_eq!(local.connection().as_deref(), Some(LOCAL_FILES_CONNECTION));
    }

    #[test]
    fn starts_in_the_terminals_folder_written_as_a_file_browser_writes_it() {
        assert_eq!(pane().initial_path(false).as_deref(), Some("/srv/app"));
        let local = FilesToolPane {
            local: true,
            terminal_cwd: Some(r"C:\Users\me".into()),
            ..pane()
        };
        assert_eq!(local.initial_path(true).as_deref(), Some("/C:/Users/me"));
        let nowhere = FilesToolPane {
            terminal_cwd: None,
            ..pane()
        };
        assert_eq!(nowhere.initial_path(false), None);
    }

    #[test]
    fn is_a_pane_under_a_heading_with_the_tabs_place() {
        let left = SftpPlace::at("/srv/app/logs");
        let options = FilesToolPane {
            place: Some(left.clone()),
            ..pane()
        }
        .options("conn-1".into());
        assert!(options.headless);
        assert!(options.fill);
        assert!(!options.in_sidebar);
        assert_eq!(options.host_label.as_deref(), Some("web-01"));
        assert_eq!(options.tab_id.as_deref(), Some("tab-1"));
        assert_eq!(options.initial_path, "/srv/app");
        assert_eq!(options.place, Some(left));
    }
}

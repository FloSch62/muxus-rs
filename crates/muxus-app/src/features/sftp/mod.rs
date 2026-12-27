//! The remote file browser and the remote editor: `components/SftpPanel.tsx`,
//! `layout/SftpWindow.tsx`, the browser docked in the sidebar
//! (`layout/Sidebar.tsx`), `components/RemoteEditorWorkspace.tsx` and the
//! modules they use. Every file operation goes through
//! `muxus_session::Backend`.

pub mod avif;
pub mod background_transfers;
pub mod browser_prefs;
pub mod copy;
pub mod dialogs;
pub mod docked;
pub mod download;
pub mod download_file;
pub mod editor;
pub mod file_preview;
pub mod file_side;
pub mod file_targets;
pub mod file_transfers;
pub mod format;
pub mod icons;
pub mod linux_apps;
pub mod local_copies;
pub mod local_open;
pub mod open_with;
pub mod palette;
pub mod panel;
pub mod pdf;
pub mod pdf_view;
pub mod picture;
pub mod placement;
pub mod preview_page;
pub mod preview_tab;
pub mod selection;
pub mod services;
pub mod sort;
pub mod sound;
pub mod sound_view;
pub mod terminal_drop;
pub mod terminal_upload;
pub mod thumbnails;
pub mod tool_pane;
pub mod transfer;
pub mod video;
pub mod video_pip;
pub mod video_view;
pub mod view;
pub mod window;

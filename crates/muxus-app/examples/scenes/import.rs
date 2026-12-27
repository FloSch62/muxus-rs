//! The session import dialog on a sandboxed backend with the documentation's
//! demo data. Nothing touches the real home directory.
//!
//! ```text
//! hack/shot.sh --env MUXUS_WINDOW=fullscreen --env MUXUS_SCENE=review out.png -- \
//!     target/debug/examples/scenes import
//! ```
//!
//! `MUXUS_SCENE`: `mobaxterm` (default, choosing a source), `securecrt`,
//! `review` (a MobaXterm file with SSH and RDP sessions in folders and one
//! unsupported Telnet bookmark), `bars` (a SecureCRT export with an SSH, a Telnet and a
//! local-shell session and three button bars). `MUXUS_THEME=dark` for the dark variant.

use crate::support::scene;

use muxus_app::features::import::dialog::SessionImportDialog;
use muxus_import::ImportVendor;
use muxus_ui::gpui_kit::AppContext;

/// The file the reference capture hands the dialog.
const MOBAXTERM: &str = "[Bookmarks]
SubRep=Production\\Europe
Edge router=#109#0%edge-01.example.net%22%admin%%rest
Web front=#109#0%web-front.example.net%2222%deploy%%rest

[Bookmarks_1]
SubRep=Lab
Build box=#109#0%build.lab.example%22%ci%3%rest
Windows desk=#91#4%desk.lab.example%3389%admin%0
Old telnet=#98#1%switch.lab.example%23%%%2%%22%%%0
";

/// A SecureCRT export with sessions of three kinds and button bars, one of them with a
/// button that is skipped and one with a note.
const SECURECRT: &str = r#"<VanDyke>
  <key name="Sessions">
    <key name="Edge">
      <key name="PE1">
        <dword name="Is Session">1</dword>
        <string name="Protocol Name">SSH2</string>
        <string name="Hostname">pe1.example.test</string>
        <string name="User Button Bar Name">Junos</string>
      </key>
      <key name="Looking glass">
        <dword name="Is Session">1</dword>
        <string name="Protocol Name">Telnet</string>
        <string name="Hostname">lg.example.test</string>
        <string name="User Button Bar Name">Tools</string>
      </key>
      <key name="Bash">
        <dword name="Is Session">1</dword>
        <string name="Protocol Name">Local Shell</string>
        <string name="Shell Path">/bin/bash</string>
        <string name="Shell Arguments">-l</string>
        <string name="Local Shell Initial Folder">/srv</string>
      </key>
    </key>
  </key>
  <key name="ButtonBarV5">
    <array name="Default"><string>SEND,uptime\r,uptime,,,0,1,</string></array>
    <array name="Junos">
      <string>SEND,show version\r,version,,,0,1,</string>
      <string>SEND,ena\pble\r,,,,0,1,</string>
      <string>MENU_PRINT,,Print,,,0,0,</string>
    </array>
    <array name="Tools"><string>SEND,date\r,date,,,0,1,</string></array>
  </key>
</VanDyke>"#;

pub fn main() {
    let scratch = tempfile::tempdir().unwrap();
    let (backend, runtime) = scene::demo_backend(scratch.path());
    let which = scene::scene("mobaxterm");
    muxus_ui::gpui_kit::application()
        .with_assets(muxus_ui::assets::Assets)
        .run(move |cx| {
            muxus_ui::init(scene::mode(), cx);
            let backend = backend.clone();
            let which = which.clone();
            scene::open(cx, move |window, cx| {
                let vendor = if which == "securecrt" || which == "bars" {
                    ImportVendor::SecureCrt
                } else {
                    ImportVendor::MobaXterm
                };
                let dialog = cx.new(|cx| {
                    let mut dialog = SessionImportDialog::new(backend, vendor, window, cx);
                    if which == "review" {
                        dialog.review_content(MOBAXTERM, "MobaXterm.ini", window, cx);
                    }
                    if which == "bars" {
                        dialog.review_content(SECURECRT, "SecureCRT.xml", window, cx);
                    }
                    dialog
                });
                dialog.into()
            });
        });
    drop(runtime);
}

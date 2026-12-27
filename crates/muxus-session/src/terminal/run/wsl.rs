//! A terminal in a WSL distribution: the distribution is started as the terminal will
//! enter it, and asked where that lands (the WSL part of `server/src/ws/local-terminal.ts`
//! and of `server/src/ws/kept-terminal.ts`).

use std::path::Path;
use std::sync::Arc;

use muxus_core::protocol::WslSessionInfo;
use muxus_core::wsl::WslLaunch;
use muxus_local::wsl::distributions::WslSession;

use super::Session;
use crate::logging::SessionRecorder;
use crate::wsl::WSL_BOOT_NOTICE;

impl Session {
    /// Start what `launch` enters. A running distribution answers at once; a stopped one
    /// boots first, and the tab says so under the name `shown`. So does one whose tab comes
    /// back with the window: the shells that were open are open again. Fails with the reason
    /// when WSL cannot start it; `None` when it did start and said nothing useful.
    pub(super) async fn start_wsl(
        self: &Arc<Self>,
        recorder: &SessionRecorder,
        shown: &str,
        launch: WslLaunch,
        integration_root: Option<&Path>,
    ) -> Result<Option<WslSession>, String> {
        let booting = {
            let session = self.clone();
            let recorder = recorder.clone();
            let message = format!("Starting {shown} …");
            tokio::spawn(async move {
                tokio::time::sleep(WSL_BOOT_NOTICE).await;
                session.status(&recorder, &message);
            })
        };
        let prepared = self.shared.wsl.prepare(launch, integration_root).await;
        booting.abort();
        prepared
    }

    /// While the tab is open the distribution runs anyway, and what it keeps is read live.
    pub(super) fn use_wsl(&self, distribution: &str) {
        let using = self.shared.wsl.distributions.use_distribution(distribution);
        self.facade.on_close(move || using.release());
    }
}

/// What a window is told of the distribution its terminal is in.
pub(super) fn wsl_info(session: &WslSession, cwd: &str) -> WslSessionInfo {
    WslSessionInfo {
        distribution: session.distribution.clone(),
        home: session.home.clone(),
        cwd: cwd.to_string(),
    }
}

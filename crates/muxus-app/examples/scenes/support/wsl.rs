//! A computer with WSL for the scenes, wherever they run: the backend is told its
//! terminals run on Windows and is given a WSL of three distributions that answers here.
//! Ubuntu (the default one) and Containerlab run, Debian is stopped.
//! `MUXUS_SCENE_WSL_ICON=<png>` gives Ubuntu that picture, as a distribution that ships one.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use muxus_core::api::WslDistribution;
use muxus_core::platform::Platform;
use muxus_local::wsl::distributions::{WslCommandOptions, WslCommandResult, WslKeeper, WslTools};
use muxus_session::BackendOptions;
use muxus_session::wsl::WslOptions;

struct Keeper;

impl WslKeeper for Keeper {
    fn release(&self) {}

    fn on_exit(&self, _listener: Box<dyn FnOnce() + Send>) {}
}

struct SceneWsl {
    running: Mutex<Vec<String>>,
    /// Starting one takes this long: long enough to be seen under way.
    start: Duration,
}

impl WslTools for SceneWsl {
    fn run(&self, args: &[String], _options: WslCommandOptions) -> WslCommandResult {
        let said = |stdout: String| WslCommandResult {
            code: Some(0),
            stdout,
            stderr: String::new(),
        };
        match args.first().map(String::as_str) {
            Some("--list") => said(self.running.lock().unwrap().join("\r\n")),
            Some("--terminate") => {
                self.running.lock().unwrap().retain(|name| *name != args[1]);
                said(String::new())
            }
            _ => {
                std::thread::sleep(self.start);
                let name = args
                    .iter()
                    .position(|argument| argument == "-d")
                    .map_or("Ubuntu", |at| args[at + 1].as_str());
                let mut running = self.running.lock().unwrap();
                if !running.iter().any(|known| known == name) {
                    running.push(name.to_string());
                }
                said(format!(
                    "muxus:{name}\nmuxus:/home/me\nmuxus:/home/me\nmuxus:/bin/bash\n"
                ))
            }
        }
    }

    fn hold(&self, _distribution: &str) -> Arc<dyn WslKeeper> {
        Arc::new(Keeper)
    }

    fn watch(&self, _distribution: &str, _script: &str) -> Arc<dyn WslKeeper> {
        Arc::new(Keeper)
    }
}

/// The distributions installed on the scenes' computer, as the registry lists them.
pub fn installed() -> Vec<WslDistribution> {
    let picture = std::env::var_os("MUXUS_SCENE_WSL_ICON")
        .and_then(|path| std::fs::read(path).ok())
        .map(|bytes| {
            let encoded = base64::engine::general_purpose::STANDARD.encode(bytes);
            format!("data:image/png;base64,{encoded}")
        });
    let distribution = |name: &str, is_default: bool, icon: Option<String>| WslDistribution {
        name: name.into(),
        is_default,
        running: None,
        kept: None,
        sessions: None,
        icon,
    };
    vec![
        distribution("Ubuntu", true, picture),
        distribution("Debian", false, None),
        distribution("Containerlab", false, None),
    ]
}

/// The same with what WSL says of each: which run.
pub fn listed() -> Vec<WslDistribution> {
    installed()
        .into_iter()
        .map(|distribution| WslDistribution {
            running: Some(distribution.name != "Debian"),
            ..distribution
        })
        .collect()
}

/// Make the backend one of a computer with WSL. `slow` lets a start take a minute, so that
/// a scene can show one under way.
pub fn with_wsl(options: &mut BackendOptions, slow: bool) {
    if let Some(environment) = options.local_environment.as_mut() {
        environment.platform = Platform::Windows;
    }
    options.wsl = WslOptions {
        tools: Some(Arc::new(SceneWsl {
            running: Mutex::new(vec!["Ubuntu".into(), "Containerlab".into()]),
            start: Duration::from_secs(if slow { 60 } else { 0 }),
        })),
        installed: Some(Arc::new(installed)),
        program: None,
    };
}

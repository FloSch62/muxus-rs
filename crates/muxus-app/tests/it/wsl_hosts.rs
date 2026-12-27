//! WSL distributions in the window. WSL is part of Windows, wherever the tests run: the
//! backend is told its terminals run on Windows and is given a WSL that answers as the test
//! says. What is checked is the one list of distributions every window shares, the
//! settings that start and stop one, and the hub that follows them as they start and stop
//! (no distribution runs on this computer, so a reading of one fails: what counts there is
//! when one is read at all, and what is dropped).

#![cfg(unix)]

use crate::support;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use gpui::{Modifiers, TestAppContext, VisualTestContext, px, size};
use muxus_app::features::environments::hub::EnvironmentsHub;
use muxus_app::features::environments::model::{EnvironmentHost, EnvironmentStatus};
use muxus_app::features::settings::{
    SettingsPrefs, SettingsSection, SettingsTarget, open_settings_window,
};
use muxus_app::features::wsl::{WslChanged, WslFeed, WslReading};
use muxus_app::hosts::wsl::WslFollowed;
use muxus_core::api::WslDistribution;
use muxus_core::platform::Platform;
use muxus_local::wsl::distributions::{WslCommandOptions, WslCommandResult, WslKeeper, WslTools};
use muxus_session::environments::EnvironmentSource;
use muxus_session::wsl::WslOptions;
use muxus_session::{Backend, BackendOptions, RuntimeChoice};
use muxus_ui::gpui_kit::AppContext;
use support::{Fixture, allow_backend_threads, init_ui, wait_until};

struct Keeper;

impl WslKeeper for Keeper {
    fn release(&self) {}

    fn on_exit(&self, _listener: Box<dyn FnOnce() + Send>) {}
}

/// The WSL of a computer with two distributions, running or not.
#[derive(Default)]
struct FakeWsl {
    running: Mutex<Vec<String>>,
    /// What WSL says in place of starting one.
    refuses: Mutex<Option<String>>,
}

impl WslTools for FakeWsl {
    fn run(&self, args: &[String], _options: WslCommandOptions) -> WslCommandResult {
        let said = |code: i32, stdout: String| WslCommandResult {
            code: Some(code),
            stdout,
            stderr: String::new(),
        };
        match args.first().map(String::as_str) {
            Some("--list") => said(
                0,
                self.running.lock().unwrap().join(
                    "
",
                ),
            ),
            Some("--terminate") => {
                self.running.lock().unwrap().retain(|name| *name != args[1]);
                said(0, String::new())
            }
            _ => {
                if let Some(refusal) = self.refuses.lock().unwrap().clone() {
                    return said(-1, refusal);
                }
                let name = args
                    .iter()
                    .position(|argument| argument == "-d")
                    .map_or("Ubuntu", |at| args[at + 1].as_str());
                let mut running = self.running.lock().unwrap();
                if !running.iter().any(|known| known == name) {
                    running.push(name.to_string());
                }
                said(
                    0,
                    format!("muxus:{name}\nmuxus:/home/me\nmuxus:/home/me/work\nmuxus:/bin/bash\n"),
                )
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

/// A computer with WSL, as far as the backend can tell.
struct Lab {
    backend: Backend,
    wsl: Arc<FakeWsl>,
    runtime: tokio::runtime::Runtime,
    _scratch: tempfile::TempDir,
}

impl Lab {
    fn start() -> Lab {
        let scratch = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let home = scratch.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let wsl = Arc::new(FakeWsl::default());
        let mut options = BackendOptions::sandbox(scratch.path().join("data"), &home);
        options.runtime = RuntimeChoice::Handle(runtime.handle().clone());
        options
            .local_environment
            .as_mut()
            .expect("a sandbox has an environment")
            .platform = Platform::Windows;
        options.wsl = WslOptions {
            tools: Some(wsl.clone()),
            installed: Some(Arc::new(|| {
                vec![distribution("Ubuntu", None), distribution("Lab", None)]
            })),
            program: None,
        };
        let backend = runtime
            .block_on(Backend::start(options))
            .expect("the backend starts");
        Lab {
            backend,
            wsl,
            runtime,
            _scratch: scratch,
        }
    }
}

/// Each distribution as the list tells it: its name, whether it runs, whether it is kept.
fn told(
    feed: &gpui::Entity<WslFeed>,
    cx: &mut TestAppContext,
) -> Vec<(String, Option<bool>, Option<bool>)> {
    feed.read_with(cx, |feed, _| {
        feed.distributions()
            .iter()
            .map(|found| (found.name.clone(), found.running, found.kept))
            .collect()
    })
}

fn row(name: &str, running: bool, kept: Option<bool>) -> (String, Option<bool>, Option<bool>) {
    (name.to_string(), Some(running), kept)
}

fn distribution(name: &str, running: Option<bool>) -> WslDistribution {
    WslDistribution {
        name: name.into(),
        is_default: false,
        running,
        kept: None,
        sessions: None,
        icon: None,
    }
}

#[gpui::test]
fn one_list_of_distributions_follows_what_is_started_and_stopped(cx: &mut TestAppContext) {
    let lab = Lab::start();
    allow_backend_threads(cx);
    lab.wsl.running.lock().unwrap().push("Ubuntu".into());
    let feed = cx.update(|cx| WslFeed::of(&lab.backend, cx));
    // Every window has the same one.
    assert_eq!(cx.update(|cx| WslFeed::of(&lab.backend, cx)), feed);
    let changes = Rc::new(RefCell::new(0));
    cx.update(|cx| {
        let changes = changes.clone();
        cx.subscribe(&feed, move |_, _: &WslChanged, _| {
            *changes.borrow_mut() += 1
        })
        .detach();
    });
    assert_eq!(
        feed.read_with(cx, |feed, _| feed.reading()),
        WslReading::Pending
    );

    feed.update(cx, |feed, cx| feed.read_if_stale(cx));
    wait_until(cx, Duration::from_secs(30), "the list", |cx| {
        feed.read_with(cx, |feed, _| feed.is_read())
    });
    assert_eq!(
        feed.read_with(cx, |feed, _| feed.reading()),
        WslReading::Ready
    );
    assert_eq!(
        told(&feed, cx),
        [row("Ubuntu", true, None), row("Lab", false, None)]
    );
    // Read a moment ago: a view that comes up asks nothing, and the same list is no news.
    let before = *changes.borrow();
    feed.update(cx, |feed, cx| {
        feed.read_if_stale(cx);
        let same = feed.distributions().to_vec();
        feed.publish(same, cx);
    });
    cx.run_until_parked();
    assert_eq!(*changes.borrow(), before);

    // Starting one: it is pending until the answer, which is the new list.
    let ended: Rc<RefCell<Vec<Result<(), String>>>> = Rc::default();
    let run = |cx: &mut TestAppContext, name: &str, start: bool| {
        let request = feed.update(cx, |feed, cx| feed.run(name, start, cx));
        let ended = ended.clone();
        cx.update(|cx| {
            cx.spawn(async move |_| {
                let result = request.await;
                ended.borrow_mut().push(result);
            })
            .detach()
        });
    };
    run(cx, "Lab", true);
    feed.read_with(cx, |feed, _| {
        assert!(feed.is_pending("lab") && feed.is_pending("Lab"));
        assert!(!feed.is_pending("Ubuntu"));
        assert_eq!(feed.pending().into_iter().collect::<Vec<_>>(), ["lab"]);
    });
    wait_until(cx, Duration::from_secs(30), "the start", |_| {
        !ended.borrow().is_empty()
    });
    assert_eq!(ended.borrow_mut().pop(), Some(Ok(())));
    assert!(feed.read_with(cx, |feed, _| feed.pending().is_empty()));
    assert_eq!(
        told(&feed, cx),
        [row("Ubuntu", true, None), row("Lab", true, Some(true))]
    );

    // Stopping one.
    run(cx, "Ubuntu", false);
    wait_until(cx, Duration::from_secs(30), "the stop", |_| {
        !ended.borrow().is_empty()
    });
    assert_eq!(ended.borrow_mut().pop(), Some(Ok(())));
    assert_eq!(
        told(&feed, cx),
        [row("Ubuntu", false, None), row("Lab", true, Some(true))]
    );

    // WSL refuses: the reason is handed back to be said, and nothing stays pending.
    *lab.wsl.refuses.lock().unwrap() = Some("Wsl/Service/CreateInstance/E_FAIL".into());
    run(cx, "Ubuntu", true);
    wait_until(cx, Duration::from_secs(30), "the refusal", |_| {
        !ended.borrow().is_empty()
    });
    assert_eq!(
        ended.borrow_mut().pop(),
        Some(Err(
            "WSL could not start \u{201c}Ubuntu\u{201d}: Wsl/Service/CreateInstance/E_FAIL".into()
        ))
    );
    assert!(feed.read_with(cx, |feed, _| feed.pending().is_empty()));
    assert_eq!(
        told(&feed, cx),
        [row("Ubuntu", false, None), row("Lab", true, Some(true))]
    );
    drop(lab.runtime);
}

fn press(cx: &mut VisualTestContext, control: &'static str) {
    let bounds = cx
        .debug_bounds(control)
        .unwrap_or_else(|| panic!("{control} is drawn"));
    cx.simulate_click(bounds.center(), Modifiers::none());
    cx.run_until_parked();
}

#[gpui::test]
fn the_settings_start_a_distribution_and_ask_before_stopping_one(cx: &mut TestAppContext) {
    let lab = Lab::start();
    allow_backend_threads(cx);
    let prefs = lab
        .runtime
        .block_on(lab.backend.prefs())
        .expect("the prefs read");
    let opened = Rc::new(RefCell::new(None));
    cx.update(|cx| {
        init_ui(&lab.backend, cx);
        SettingsPrefs::init(lab.backend.clone(), prefs, cx);
        let target = SettingsTarget::section(SettingsSection::LocalShells);
        let window = open_settings_window(Some(target), cx).expect("the prefs are installed");
        let opened = opened.clone();
        cx.spawn(async move |_| *opened.borrow_mut() = window.await)
            .detach();
    });
    cx.run_until_parked();
    let (window, view) = opened.borrow_mut().take().expect("the window opened");
    let mut cx = VisualTestContext::from_window(window, cx);
    let cx = &mut cx;
    cx.simulate_resize(size(px(1100.), px(900.)));

    // The page asks for the list every window shares.
    let listed = |cx: &mut VisualTestContext| {
        cx.update(|_, cx| WslFeed::global(cx))
            .map(|feed| told(&feed, cx))
            .unwrap_or_default()
    };
    wait_until(cx, Duration::from_secs(30), "the distributions", |cx| {
        let cx = &mut VisualTestContext::from_window(window, cx);
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.debug_bounds("wsl-run-Lab").is_some()
    });
    assert_eq!(
        listed(cx),
        [row("Ubuntu", false, None), row("Lab", false, None)]
    );

    // "Start" starts it and keeps it running.
    press(cx, "wsl-run-Lab");
    wait_until(cx, Duration::from_secs(30), "the start", |cx| {
        let feed = cx.update(|cx| WslFeed::global(cx)).expect("the list");
        feed.read_with(cx, |feed, _| {
            feed.pending().is_empty() && feed.distributions()[1].running == Some(true)
        })
    });
    assert_eq!(
        listed(cx),
        [row("Ubuntu", false, None), row("Lab", true, Some(true))]
    );
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();

    // "Stop…" asks first, in the words of the client.
    press(cx, "wsl-run-Lab");
    let confirm = view
        .update(cx, |view, _| view.confirm.take())
        .expect("a question");
    assert_eq!(confirm.title, "Stop \u{201c}Lab\u{201d}?");
    assert_eq!(
        confirm.description,
        "Every terminal, program and container running in this WSL distribution ends. Its files are kept."
    );
    assert_eq!(confirm.confirm_label, "Stop");
    assert!(confirm.destructive);
    assert_eq!(
        listed(cx),
        [row("Ubuntu", false, None), row("Lab", true, Some(true))]
    );
    view.update_in(cx, |view, window, cx| {
        (confirm.on_confirm)(view, window, cx)
    });
    wait_until(cx, Duration::from_secs(30), "the stop", |cx| {
        let feed = cx.update(|cx| WslFeed::global(cx)).expect("the list");
        feed.read_with(cx, |feed, _| {
            feed.pending().is_empty() && feed.distributions()[1].running == Some(false)
        })
    });

    // What WSL refuses is said.
    *lab.wsl.refuses.lock().unwrap() = Some("Wsl/Service/CreateInstance/E_FAIL".into());
    cx.update(|window, _| window.refresh());
    cx.run_until_parked();
    press(cx, "wsl-run-Ubuntu");
    wait_until(cx, Duration::from_secs(30), "the refusal", |cx| {
        view.read_with(cx, |view, _| view.toast.is_some())
    });
    let toast = view
        .read_with(cx, |view, _| view.toast.clone())
        .expect("a toast");
    assert_eq!(toast.status, muxus_ui::theme::Status::Error);
    assert_eq!(
        toast.message.as_ref(),
        "WSL could not start \u{201c}Ubuntu\u{201d}: Wsl/Service/CreateInstance/E_FAIL"
    );
    drop(lab.runtime);
}

#[gpui::test]
fn follows_wsl_distributions_as_they_start_and_stop(cx: &mut TestAppContext) {
    let fx = Fixture::start(|_| {});
    allow_backend_threads(cx);
    cx.update(|cx| {
        init_ui(&fx.backend, cx);
    });
    let backend = fx.backend.clone();
    let hub = cx.update(|cx| cx.new(|_| EnvironmentsHub::new(backend)));
    let (ubuntu, debian, fedora) = (
        EnvironmentHost::wsl("Ubuntu"),
        EnvironmentHost::wsl("Debian"),
        EnvironmentHost::wsl("Fedora"),
    );
    let listed = [ubuntu.clone(), debian.clone()];
    let follow = |cx: &mut TestAppContext,
                  distributions: &[WslDistribution],
                  listed: &[EnvironmentHost],
                  discover: bool|
     -> WslFollowed {
        hub.update(cx, |hub, cx| {
            hub.follow_wsl(distributions, listed, discover, cx)
        })
    };
    let installed = [
        distribution("Ubuntu", Some(true)),
        distribution("Debian", Some(false)),
        // No row stands for this one: it is left alone.
        distribution("Fedora", Some(true)),
    ];

    // Workloads are not looked for: only the sessions of one that runs are to be read,
    // once, and a stopped one keeps nothing.
    let followed = follow(cx, &installed, &listed, false);
    assert_eq!(
        followed.installed.iter().collect::<Vec<_>>(),
        ["wsl:debian", "wsl:ubuntu"]
    );
    assert_eq!(followed.stopped, ["wsl:debian"]);
    assert_eq!(followed.read, std::slice::from_ref(&ubuntu));
    assert_eq!(follow(cx, &installed, &listed, false).read, []);
    hub.read_with(cx, |hub, _| {
        assert!(hub.entry("wsl:ubuntu").is_none());
        // One that runs is read like this computer; a stopped one is not connected.
        assert!(hub.host_connected(&ubuntu));
        assert!(!hub.host_connected(&debian));
        assert!(hub.host_connected(&fedora));
        assert!(!hub.host_connected(&EnvironmentHost::wsl("Alpine")));
    });
    // A stopped distribution is started only for something a person asked for.
    let source = |cx: &mut TestAppContext, host: &EnvironmentHost, interactive: bool| {
        let task = hub.update(cx, |hub, cx| hub.source(host, interactive, cx));
        futures_lite::future::block_on(task).expect("a source")
    };
    assert_eq!(source(cx, &debian, false), None);
    assert_eq!(
        source(cx, &debian, true),
        Some(EnvironmentSource::wsl("Debian"))
    );
    assert_eq!(
        source(cx, &ubuntu, false),
        Some(EnvironmentSource::wsl("Ubuntu"))
    );

    // The setting comes on: the one that runs is read without being asked.
    let followed = follow(cx, &installed, &listed, true);
    assert_eq!(followed.read, []);
    wait_until(
        cx,
        Duration::from_secs(30),
        "the distribution to be read",
        |cx| {
            hub.read_with(cx, |hub, _| {
                hub.entry("wsl:ubuntu").is_some_and(|entry| {
                    entry.automatic && entry.status != EnvironmentStatus::Loading
                })
            })
        },
    );
    hub.read_with(cx, |hub, _| assert!(hub.entry("wsl:debian").is_none()));
    // It is read once: the lists keep it current from there.
    follow(cx, &installed, &listed, true);
    hub.read_with(cx, |hub, _| {
        assert_ne!(
            hub.entry("wsl:ubuntu").map(|entry| entry.status),
            Some(EnvironmentStatus::Loading)
        );
    });

    // The setting goes off: what was found without being asked goes with it.
    follow(cx, &installed, &listed, false);
    hub.read_with(cx, |hub, _| assert!(hub.entry("wsl:ubuntu").is_none()));

    // It stops: nothing of it can be read, and what was read is dropped.
    follow(cx, &installed, &listed, true);
    wait_until(
        cx,
        Duration::from_secs(30),
        "the distribution to be read again",
        |cx| {
            hub.read_with(cx, |hub, _| {
                hub.entry("wsl:ubuntu")
                    .is_some_and(|entry| entry.status != EnvironmentStatus::Loading)
            })
        },
    );
    let stopped = [
        distribution("Ubuntu", Some(false)),
        distribution("Debian", Some(false)),
    ];
    let followed = follow(cx, &stopped, &listed, true);
    assert_eq!(followed.stopped, ["wsl:ubuntu", "wsl:debian"]);
    hub.read_with(cx, |hub, _| {
        assert!(hub.entry("wsl:ubuntu").is_none());
        assert!(!hub.host_connected(&ubuntu));
    });

    // A distribution that has no row any more takes what was known of it along.
    let running = [distribution("Ubuntu", Some(true))];
    follow(cx, &running, &listed, true);
    wait_until(
        cx,
        Duration::from_secs(30),
        "the distribution to be read once more",
        |cx| {
            hub.read_with(cx, |hub, _| {
                hub.entry("wsl:ubuntu")
                    .is_some_and(|entry| entry.status != EnvironmentStatus::Loading)
            })
        },
    );
    let followed = follow(cx, &running, &[], true);
    assert!(followed.installed.is_empty());
    hub.read_with(cx, |hub, _| assert!(hub.entry("wsl:ubuntu").is_none()));
}

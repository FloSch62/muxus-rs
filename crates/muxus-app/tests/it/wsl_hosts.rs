//! WSL distributions among what the window reads of its hosts: the hub follows them as
//! they start and stop. No distribution runs on this computer, so a reading of one fails;
//! what is checked is when one is read at all, and what is dropped.

use crate::support;

use std::time::Duration;

use gpui::TestAppContext;
use muxus_app::features::environments::hub::EnvironmentsHub;
use muxus_app::features::environments::model::{EnvironmentHost, EnvironmentStatus};
use muxus_app::hosts::wsl::WslFollowed;
use muxus_core::api::WslDistribution;
use muxus_session::environments::EnvironmentSource;
use muxus_ui::gpui_kit::AppContext;
use support::{Fixture, allow_backend_threads, init_ui, wait_until};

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

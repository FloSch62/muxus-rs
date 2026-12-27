//! Session history on the documentation's demo sandbox, in the state of the
//! `history` screenshot (`hack/capture.mjs`): the sessions the capture run left behind,
//! the running one of web-01 (after `status` and `tailaccess`) selected.
//!
//! ```bash
//! hack/shot.sh --env MUXUS_WINDOW=fullscreen --env TZ=UTC out.png \
//!   -- target/debug/examples/scenes history
//! ```
//!
//! - `MUXUS_THEME=light|dark` (default light)
//! - `MUXUS_HISTORY_QUERY=<text>` opens with a search (hits highlighted)
//! - `MUXUS_WINDOW=fullscreen` fills the monitor
//! - `MUXUS_DATA_DIR=<dir>` keeps the sandbox there instead of a temp dir

use muxus_app::features::history::open_history;
use muxus_app::features::launcher::demo::{DemoSession, demo_env, run_demo, seed_history};

/// What the demo host prints for `status` and `tailaccess` (`hack/demo-env.mjs`).
const STATUS: &[&str] = &[
    "deploy@web-01:~$ status\n",
    "UNIT               STATE     CPU      MEMORY\n",
    "edge.service       active    3.1%     218M\n",
    "nginx.service      active    0.4%     24M\n",
    "node-exporter      active    0.2%     18M\n",
    "backup.timer       waiting   -        -\n",
    "\n",
    "host      web-01   uptime 12 days   load 0.31 0.28 0.22\n",
    "deploy@web-01:~$ tailaccess\n",
    "10.20.3.31 - - [12/Mar/2026:09:28:11] \"GET /healthz HTTP/1.1\" 200 12\n",
    "10.20.4.32 - - [12/Mar/2026:09:29:11] \"GET /healthz HTTP/1.1\" 200 12\n",
    "10.20.0.33 - - [12/Mar/2026:09:30:11] \"GET /healthz HTTP/1.1\" 200 12\n",
    "10.20.1.34 - - [12/Mar/2026:09:31:11] \"GET /healthz HTTP/1.1\" 200 12\n",
    "10.20.2.35 - - [12/Mar/2026:09:32:11] \"GET /healthz HTTP/1.1\" 200 12\n",
    "10.20.3.36 - - [12/Mar/2026:09:33:11] \"GET /healthz HTTP/1.1\" 200 12\n",
    "10.20.4.37 - - [12/Mar/2026:09:34:11] \"GET /healthz HTTP/1.1\" 200 12\n",
];

/// The sessions the list of the picture shows under the running one, newest first: the
/// host, the second of 16:09 it began at and its recorded size.
const LISTED: &[(&str, u32, u64)] = &[
    ("bastion", 58, 109),
    ("build-01", 55, 109),
    ("web-01", 51, 1235),
    ("web-01", 44, 711),
    ("web-01", 38, 243),
    ("web-01", 31, 294),
    ("web-01", 24, 216),
];

/// The sessions the capture run's earlier shots left behind, below the fold.
const EARLIER: u32 = 24;

pub fn main() {
    let query = std::env::var("MUXUS_HISTORY_QUERY").unwrap_or_default();
    let env = demo_env("history", |_| {});
    let prompt: &[&str] = &["deploy@web-01:~$ status\n"];
    let mut stamps: Vec<(&str, String, u64)> = (0..EARLIER)
        .map(|index| {
            (
                "web-01",
                format!("2026-12-22T16:08:{:02}.000Z", index * 2),
                200 + u64::from(index) * 7,
            )
        })
        .collect();
    stamps.extend(
        LISTED.iter().rev().map(|(host, second, size)| {
            (*host, format!("2026-12-22T16:09:{second:02}.000Z"), *size)
        }),
    );
    let mut sessions: Vec<DemoSession<'_>> = stamps
        .iter()
        .map(|(host, started_at, raw_size)| DemoSession {
            host,
            started_at,
            active: false,
            reused: false,
            raw_size: *raw_size,
            output: if *host == "web-01" { prompt } else { &[] },
        })
        .collect();
    sessions.push(DemoSession {
        host: "web-01",
        started_at: "2026-12-22T16:10:05.000Z",
        active: true,
        reused: false,
        raw_size: 1638,
        output: STATUS,
    });
    seed_history(&env.backend, &sessions);
    let backend = env.backend.clone();
    run_demo(&env, move |window, cx| {
        open_history(backend.clone(), &query, None, window, cx).into()
    });
}

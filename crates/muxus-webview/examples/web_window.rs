//! Show a page the way the app does, without the app:
//!
//! ```bash
//! cargo run -p muxus-webview --features webview --example web_window -- \
//!     https://example.com [--proxy <socks-port>] [--parent <window id>] [--bounds x,y,w,h]
//! ```
//!
//! The example is its own page process (`--web-window`). It shows the page in a window of
//! its own, or with `--parent` inside that window where the platform allows it, through the
//! SOCKS5 proxy on `127.0.0.1:<socks-port>` when one is given, and keeps the page's data in a
//! scratch folder. Everything the page tells is printed; every line typed is sent to the page
//! as a command (`{"op":"reload","view":1}`), and the end of the input closes the page.

use std::io::BufRead;

use muxus_webview::{PageCommand, PageHostEvent, PageHosts, ViewBounds, proxy_url};

fn main() {
    if let Some(code) = muxus_webview::run_if_requested() {
        std::process::exit(code);
    }
    let mut args = std::env::args().skip(1);
    let mut url = "https://example.com".to_owned();
    let (mut proxy, mut parent, mut bounds) = (None, None, None);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--proxy" => proxy = args.next().and_then(|port| port.parse::<u16>().ok()),
            "--parent" => parent = args.next().and_then(|id| id.parse::<u64>().ok()),
            "--bounds" => {
                let numbers: Vec<i64> = args
                    .next()
                    .unwrap_or_default()
                    .split(',')
                    .filter_map(|number| number.parse().ok())
                    .collect();
                if let [x, y, width, height] = numbers[..] {
                    bounds = Some(ViewBounds {
                        x: x as i32,
                        y: y as i32,
                        width: width as u32,
                        height: height as u32,
                    });
                }
            }
            _ => url = arg,
        }
    }
    let data = std::env::temp_dir().join("muxus-web-page-example");
    let mut hosts = PageHosts::for_current_exe(&data).expect("the example's own path");
    if parent.is_some() && cfg!(target_os = "linux") {
        hosts = hosts.with_env(vec![("GDK_BACKEND".into(), "x11".into())]);
    }
    hosts.set_shortcuts(vec!["CS:KeyT".into(), "C:PageDown".into()]);
    let proxy = proxy.map(proxy_url);
    if let Err(error) = hosts.set_route("example", proxy.as_deref()) {
        eprintln!("not started: {error}");
        std::process::exit(1);
    }
    let view = hosts.next_view_id();
    hosts.send(
        "example",
        PageCommand::Open {
            view,
            url,
            title: "Example".into(),
            parent,
            bounds,
            visible: true,
        },
    );
    let typed = hosts.clone();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            match serde_json::from_str::<PageCommand>(&line) {
                Ok(command) => {
                    typed.send("example", command);
                }
                Err(error) => eprintln!("not a command: {error}"),
            }
        }
        typed.close_all();
    });
    let events = hosts.events();
    while let Ok(event) = events.recv_blocking() {
        match event {
            PageHostEvent::Page { event, .. } => {
                println!("{}", serde_json::to_string(&event).unwrap_or_default());
            }
            PageHostEvent::Exited { error, .. } => {
                println!("exited: {error:?}");
                break;
            }
        }
    }
}

//! Terminal sessions through `Backend::open_session`: ports of `terminal-socket-break`,
//! `terminal-socket-dial`, `terminal-socket-paste` and `login-sequence-ssh`, plus end-to-end
//! SSH (against the in-process test server of `muxus_ssh::testing`), local and Telnet sessions.

use crate::support;

use std::sync::{Arc, Mutex};
use std::time::Duration;

use muxus_core::api::SessionEndStatus;
use muxus_core::protocol::{
    AuthPromptResponse, ExitReason, LoginSequenceState, PasteProgressState, TerminalClientMessage,
    TerminalServerMessage,
};
use muxus_session::{SessionEvent, SessionHandle};
use muxus_ssh::testing::server::{ServerSpec, TestServer, start as start_sshd};
use muxus_store::history::SessionHistoryQuery;
use serde_json::json;
use support::{Sandbox, body, events_until, next_event, output_until, start};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn connect(profile: serde_json::Value) -> TerminalClientMessage {
    body(json!({ "op": "connect", "profile": profile, "cols": 80, "rows": 24 }))
}

fn message(event: &SessionEvent) -> Option<&TerminalServerMessage> {
    match event {
        SessionEvent::Message(message) => Some(message),
        _ => None,
    }
}

fn is_ready(event: &SessionEvent) -> bool {
    matches!(message(event), Some(TerminalServerMessage::Ready { .. }))
}

/// Skip output still in flight until the source window's `transfer-ready`.
async fn until_transfer_ready(handle: &SessionHandle) {
    events_until(handle, |event| {
        matches!(message(event), Some(TerminalServerMessage::TransferReady))
    })
    .await;
}

fn is_exit(event: &SessionEvent) -> bool {
    matches!(message(event), Some(TerminalServerMessage::Exit { .. }))
}

fn exit_of(events: &[SessionEvent]) -> (Option<i32>, Option<String>, ExitReason) {
    events
        .iter()
        .find_map(|event| match message(event) {
            Some(TerminalServerMessage::Exit {
                code,
                message,
                reason,
                ..
            }) => Some((*code, message.clone(), *reason)),
            _ => None,
        })
        .expect("an exit")
}

/// A Telnet console on loopback: greets with `router> `, echoes every line, and keeps every
/// byte it received.
struct Console {
    port: u16,
    received: Arc<Mutex<Vec<u8>>>,
}

impl Console {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let received: Arc<Mutex<Vec<u8>>> = Arc::default();
        let sink = received.clone();
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                let sink = sink.clone();
                tokio::spawn(async move {
                    let _ = socket.write_all(b"router> ").await;
                    let mut buffer = [0u8; 4096];
                    while let Ok(read) = socket.read(&mut buffer).await {
                        if read == 0 {
                            break;
                        }
                        sink.lock().unwrap().extend_from_slice(&buffer[..read]);
                        let printable: Vec<u8> = buffer[..read]
                            .iter()
                            .copied()
                            .filter(|byte| *byte != 0xff && *byte != 0xf3)
                            .collect();
                        if socket.write_all(&printable).await.is_err() {
                            break;
                        }
                    }
                });
            }
        });
        Self { port, received }
    }

    fn received(&self) -> Vec<u8> {
        self.received.lock().unwrap().clone()
    }

    async fn wait_for(&self, needle: &[u8]) {
        self.wait_for_within(needle, Duration::from_secs(10)).await;
    }

    async fn wait_for_within(&self, needle: &[u8], limit: Duration) {
        tokio::time::timeout(limit, async {
            while !self
                .received()
                .windows(needle.len())
                .any(|window| window == needle)
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!(
                "the console did not receive {:?}; it got {:?}",
                String::from_utf8_lossy(needle),
                String::from_utf8_lossy(&self.received())
            )
        });
    }

    fn profile(&self) -> serde_json::Value {
        json!({ "kind": "telnet", "host": "127.0.0.1", "port": self.port })
    }
}

/// An SSH server that takes the password `pw`, and a sandbox whose ssh_config names it `lab`.
async fn ssh_lab(extra: &[&str]) -> (Sandbox, TestServer) {
    let server = start_sshd(
        ServerSpec::new()
            .password("pw")
            .methods(&[russh::MethodKind::Password]),
    )
    .await;
    let sandbox = start().await;
    let port = format!("  Port {}", server.port());
    let mut lines = vec![
        "Host lab",
        "  HostName 127.0.0.1",
        "  User tester",
        port.as_str(),
    ];
    lines.extend_from_slice(extra);
    sandbox.write_ssh_config(&lines);
    (sandbox, server)
}

/// Answer host-key and password prompts until the session is ready.
async fn sign_in(handle: &SessionHandle) -> Vec<SessionEvent> {
    let mut events = Vec::new();
    loop {
        let event = next_event(handle).await;
        match message(&event) {
            Some(TerminalServerMessage::HostKey(_)) => {
                handle.send(TerminalClientMessage::HostKeyResponse { accept: true })
            }
            Some(TerminalServerMessage::AuthPrompt(_)) => {
                handle.send(TerminalClientMessage::AuthResponse(AuthPromptResponse {
                    answers: vec!["pw".into()],
                    remember_password: None,
                    skipped: None,
                }))
            }
            Some(TerminalServerMessage::Exit { message, .. }) => {
                panic!("the session ended while connecting: {message:?}")
            }
            _ => {}
        }
        let ready = is_ready(&event);
        events.push(event);
        if ready {
            return events;
        }
    }
}

// --- local -------------------------------------------------------------------------------------

#[tokio::test]
async fn a_local_shell_runs_commands_and_reports_its_exit() {
    // The typed line is echoed back, so the answer must be one only the shell can compute.
    let (shell, command) = if cfg!(windows) {
        ("cmd.exe", "set /a x=40+2 >nul & call echo hello-%x%\r")
    } else {
        ("/bin/sh", "echo hello-$((40+2))\r")
    };
    let sandbox = start().await;
    let handle = sandbox
        .backend
        .open_session(connect(json!({ "kind": "local", "shell": shell })));
    let first = next_event(&handle).await;
    let terminal_id = match message(&first) {
        Some(TerminalServerMessage::Session { terminal_id }) => terminal_id.clone(),
        other => panic!("expected the session id first, got {other:?}"),
    };
    assert!(terminal_id.starts_with("terminal-"));
    assert_eq!(handle.terminal_id(), terminal_id);
    let setup = events_until(&handle, is_ready).await;
    assert!(matches!(
        message(&setup[0]),
        Some(TerminalServerMessage::LoggingState { enabled: false, .. })
    ));
    match message(setup.last().unwrap()) {
        Some(TerminalServerMessage::Ready {
            conn_id, summary, ..
        }) => {
            assert_eq!(conn_id, &format!("local-{}", std::process::id()));
            assert!(summary.is_none());
        }
        _ => unreachable!(),
    }
    assert!(sandbox.backend.terminal_ids().contains(&terminal_id));
    if cfg!(windows) {
        // ConPTY asks where the cursor is and waits for the terminal's answer before the
        // shell starts; there is no terminal here to give it.
        output_until(&handle, "\x1b[6n").await;
        handle.send_data(b"\x1b[1;1R".to_vec());
    }
    handle.send_data(command.as_bytes().to_vec());
    output_until(&handle, "hello-42").await;
    handle.send_data(b"exit 7\r".to_vec());
    let end = events_until(&handle, |event| {
        matches!(event, SessionEvent::Closed { .. })
    })
    .await;
    assert_eq!(exit_of(&end), (Some(7), None, ExitReason::Completed));
    assert!(sandbox.backend.terminal_ids().is_empty());
    sandbox.stop().await;
}

/// `terminal-socket-local-exit`: a real local PTY. The shell is paused while the window takes
/// nothing, prints its last line and exits; nothing of it is lost, and the exit comes last.
#[cfg(unix)]
#[tokio::test]
async fn sends_the_last_output_of_a_shell_that_exits_while_the_window_is_behind() {
    const FILL_BYTES: usize = 6 * 1024 * 1024;
    let sandbox = start().await;
    let program = format!(
        "printf 'first\\n'; head -c {FILL_BYTES} /dev/zero | tr '\\0' x; sleep 0.3; printf '\\nlast\\n'"
    );
    let handle = sandbox.backend.open_session(connect(
        json!({ "kind": "local", "shell": "/bin/sh", "args": ["-c", program] }),
    ));
    // Far more than the window lets wait for it: the shell stands still until it reads.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let mut output = Vec::new();
    let exit = tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            match handle.next_event().await.expect("an exit comes first") {
                SessionEvent::Data(data) => output.extend_from_slice(&data),
                event if is_exit(&event) => break event,
                _ => {}
            }
        }
    })
    .await
    .expect("the shell exits");
    let (code, _, reason) = exit_of(&[exit]);
    assert_eq!((code, reason), (Some(0), ExitReason::Completed));
    let text = String::from_utf8_lossy(&output);
    assert!(
        text.starts_with("first"),
        "{:?}",
        &text[..text.len().min(80)]
    );
    assert!(
        text.trim_end().ends_with("last"),
        "{:?}",
        &text[text.len().saturating_sub(80)..]
    );
    assert!(output.iter().filter(|byte| **byte == b'x').count() == FILL_BYTES);
    sandbox.stop().await;
}

/// The backend starts while the login shell is still being read: what a window asks first is
/// answered at once, and a local terminal waits for the environment it starts from.
#[cfg(unix)]
#[tokio::test]
async fn a_local_shell_waits_for_an_environment_that_is_still_being_read() {
    let (ready, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let sandbox = support::start_with(move |options| {
        let environment = options.local_environment.take().unwrap();
        options.local_environment_source = Some(Arc::new(move || {
            let _ = wait.lock().unwrap().recv();
            let mut environment = environment.clone();
            environment
                .vars
                .insert("MUXUS_TEST_READ_LATE".into(), "late-42".into());
            environment
        }));
    })
    .await;
    // Not held up by the environment.
    let info = tokio::time::timeout(Duration::from_secs(5), sandbox.backend.app_info())
        .await
        .expect("answered at once")
        .unwrap();
    assert_eq!(info.name, "Muxus");
    let handle = sandbox
        .backend
        .open_session(connect(json!({ "kind": "local", "shell": "/bin/sh" })));
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut early = Vec::new();
    while let Some(event) = handle.try_next_event() {
        early.push(event);
    }
    assert!(!early.iter().any(is_ready), "{early:?}");
    ready.send(()).unwrap();
    events_until(&handle, is_ready).await;
    handle.send_data(b"echo $MUXUS_TEST_READ_LATE-seen\r".to_vec());
    output_until(&handle, "late-42-seen").await;
    handle.close();
    sandbox.stop().await;
}

/// `terminal-socket-flood`: session history under a flood. The shell is read no faster than
/// history writes, so the whole flood is recorded and logging is not suspended.
#[cfg(unix)]
#[tokio::test]
async fn a_flooding_local_shell_is_recorded_in_full_instead_of_suspending_logging() {
    const FLOOD_BYTES: u64 = 48 * 1024 * 1024;
    let sandbox = start().await;
    sandbox
        .backend
        .put_session_logging_policy(
            "*",
            body(json!({
                "enabled": true,
                "captureInput": false,
                "maxPartBytes": 64 * 1024 * 1024,
                "maxParts": 10,
            })),
        )
        .await
        .unwrap();
    let handle = sandbox
        .backend
        .open_session(connect(json!({ "kind": "local", "shell": "/bin/sh" })));
    let setup = events_until(&handle, is_ready).await;
    let session_id = setup
        .iter()
        .find_map(|event| match message(event) {
            Some(TerminalServerMessage::LoggingState { session_id, .. }) => session_id.clone(),
            _ => None,
        })
        .expect("the session is recorded from its start");
    handle.send_data(
        format!("stty -echo; yes 0123456789abcdef0123456789abcdef | head -c {FLOOD_BYTES}; exit\r")
            .into_bytes(),
    );
    let mut received = 0u64;
    let mut warnings = Vec::new();
    let flood = async {
        loop {
            match handle
                .next_event()
                .await
                .expect("the session is still open")
            {
                SessionEvent::Data(data) => received += data.len() as u64,
                SessionEvent::Message(TerminalServerMessage::LoggingState {
                    warning: Some(warning),
                    ..
                }) => warnings.push(warning),
                SessionEvent::Message(_) => {}
                SessionEvent::Closed { .. } => return,
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(120), flood)
        .await
        .expect("the flood ends");
    assert_eq!(warnings, Vec::<String>::new());
    // Every line gains a carriage return on its way through the terminal.
    assert!(received >= FLOOD_BYTES, "{received}");

    let recorded = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let page = sandbox
                .backend
                .session_history(SessionHistoryQuery::default())
                .await
                .unwrap();
            if let Some(summary) = page.sessions.into_iter().find(|s| s.id == session_id)
                && summary.status != muxus_core::api::SessionLogStatus::Active
            {
                return summary;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the record finishes");
    assert_eq!(recorded.status, SessionEndStatus::Completed.into());
    assert!(recorded.raw_bytes >= FLOOD_BYTES, "{}", recorded.raw_bytes);
    sandbox.stop().await;
}

#[tokio::test]
async fn a_first_message_other_than_connect_dial_or_attach_ends_the_handle() {
    let sandbox = start().await;
    let handle = sandbox
        .backend
        .open_session(TerminalClientMessage::Resize { cols: 80, rows: 24 });
    assert_eq!(
        next_event(&handle).await,
        SessionEvent::Closed {
            reason: Some("expected connect or attach".into())
        }
    );
    let gone = sandbox.backend.attach_session("terminal-missing", 80, 24);
    let events = events_until(&gone, |event| matches!(event, SessionEvent::Closed { .. })).await;
    assert_eq!(
        exit_of(&events),
        (
            Some(1),
            Some("The terminal session is no longer available.".into()),
            ExitReason::Disconnected
        )
    );
    sandbox.stop().await;
}

#[tokio::test]
async fn a_failed_setup_is_an_exit_with_reason_failed() {
    let sandbox = start().await;
    let handle = sandbox.backend.open_session(connect(
        json!({ "kind": "ssh", "target": "gone", "profileId": "missing" }),
    ));
    let events = events_until(&handle, |event| {
        matches!(event, SessionEvent::Closed { .. })
    })
    .await;
    assert_eq!(
        exit_of(&events),
        (
            Some(1),
            Some("saved SSH profile \"missing\" was not found".into()),
            ExitReason::Failed
        )
    );
    sandbox.stop().await;
}

// --- telnet ------------------------------------------------------------------------------------

#[tokio::test]
async fn a_telnet_session_exchanges_bytes_and_puts_iac_brk_on_the_wire() {
    let sandbox = start().await;
    let console = Console::start().await;
    let handle = sandbox.backend.open_session(connect(console.profile()));
    let setup = events_until(&handle, is_ready).await;
    assert!(setup.iter().any(|event| matches!(
        message(event),
        Some(TerminalServerMessage::Status { message, transient: Some(true) })
            if message == &format!("Connecting to 127.0.0.1:{} over Telnet …", console.port)
    )));
    match message(setup.last().unwrap()) {
        Some(TerminalServerMessage::Ready { conn_id, .. }) => {
            assert!(conn_id.starts_with("telnet-"))
        }
        _ => unreachable!(),
    }
    output_until(&handle, "router> ").await;
    handle.send_data(b"show version\r".to_vec());
    console.wait_for(b"show version\r").await;
    output_until(&handle, "show version").await;

    handle.send(TerminalClientMessage::SendBreak);
    console.wait_for(&[0xff, 0xf3]).await;
    let answer = events_until(&handle, |event| {
        matches!(
            message(event),
            Some(TerminalServerMessage::BreakResult { .. })
        )
    })
    .await;
    assert_eq!(
        message(answer.last().unwrap()),
        Some(&TerminalServerMessage::BreakResult {
            ok: true,
            message: None
        })
    );
    handle.close();
    sandbox.stop().await;
}

#[tokio::test]
async fn paced_pastes_wait_for_the_telnet_socket_and_report_progress() {
    let sandbox = start().await;
    let console = Console::start().await;
    let handle = sandbox.backend.open_session(connect(console.profile()));
    events_until(&handle, is_ready).await;
    handle.send(body(json!({
        "op": "paste", "text": "interface ge-0/0/1\ndescription uplink\n",
        "bracketed": false, "lineDelayMs": 50, "charDelayMs": 0,
    })));
    let events = events_until(&handle, |event| {
        matches!(
            message(event),
            Some(TerminalServerMessage::PasteProgress {
                state: PasteProgressState::Done,
                ..
            })
        )
    })
    .await;
    assert!(events.iter().any(|event| matches!(
        message(event),
        Some(TerminalServerMessage::PasteProgress {
            state: PasteProgressState::Running,
            line: 2,
            lines: 2,
            ..
        })
    )));
    console
        .wait_for(b"interface ge-0/0/1\r\ndescription uplink\r\n")
        .await;
    handle.close();
    sandbox.stop().await;
}

/// `terminal-socket-paste`: "sends focus reports and keys that come inside a bracketed paste
/// once it has closed" and "sends keys at once while a paste without a bracket is typed".
#[tokio::test]
async fn keys_and_focus_reports_inside_a_bracketed_paste_follow_its_end_marker() {
    let sandbox = start().await;
    let console = Console::start().await;
    let handle = sandbox.backend.open_session(connect(console.profile()));
    events_until(&handle, is_ready).await;
    handle.send(body(json!({
        "op": "paste", "text": "one\ntwo\nthree",
        "bracketed": true, "lineDelayMs": 150, "charDelayMs": 0,
    })));
    console.wait_for(b"\x1b[200~one\r").await;
    // The terminal has its focus back from the paste preview while line one is out.
    handle.send_data(b"\x1b[I".to_vec());
    handle.send_data(b"\x1b[O".to_vec());
    handle.send_data(b"x".to_vec());
    console.wait_for(b"three\x1b[201~\x1b[I\x1b[Ox").await;
    let received = String::from_utf8_lossy(&console.received()).replace("\r\n", "\r");
    assert_eq!(received, "\x1b[200~one\rtwo\rthree\x1b[201~\x1b[I\x1b[Ox");
    handle.send_data(b"y".to_vec());
    console.wait_for(b"\x1b[Oxy").await;

    // Without a bracket the program reads keys as keys: they go out at once.
    handle.send(body(json!({
        "op": "paste", "text": "four\nfive\n",
        "bracketed": false, "lineDelayMs": 300, "charDelayMs": 0,
    })));
    console.wait_for(b"four\r\n").await;
    handle.send_data(b"\x03".to_vec());
    console.wait_for(b"four\r\n\x03").await;
    console.wait_for(b"\x03five\r\n").await;
    handle.close();
    sandbox.stop().await;
}

#[tokio::test]
async fn vault_secrets_are_typed_into_live_sessions_without_reaching_the_logs() {
    let sandbox = start().await;
    let backend = &sandbox.backend;
    backend.create_vault("master-pass-12", None).await.unwrap();
    let secret = backend
        .create_vault_secret(body(json!({
            "name": "Enable", "value": "s3cret", "masterPassword": "master-pass-12",
        })))
        .await
        .unwrap()
        .secret;
    let console = Console::start().await;
    let handle = backend.open_session(connect(console.profile()));
    events_until(&handle, is_ready).await;
    let sent = backend
        .send_vault_secret(
            &secret.id,
            body(json!({ "terminalIds": [handle.terminal_id(), "terminal-gone"], "enter": true })),
        )
        .await
        .unwrap();
    assert_eq!(sent.sent, 1);
    console.wait_for(b"s3cret\r").await;
    let unavailable = backend
        .send_vault_secret(
            &secret.id,
            body(json!({ "terminalIds": ["terminal-gone"], "enter": false })),
        )
        .await
        .unwrap_err();
    assert_eq!(unavailable.code.as_deref(), Some("terminal-unavailable"));
    handle.close();
    sandbox.stop().await;
}

#[tokio::test]
async fn session_logging_records_the_session_into_history() {
    let sandbox = start().await;
    let console = Console::start().await;
    let handle = sandbox.backend.open_session(connect(console.profile()));
    events_until(&handle, is_ready).await;
    handle.send(body(json!({ "op": "set-logging", "enabled": true })));
    let state = events_until(&handle, |event| {
        matches!(
            message(event),
            Some(TerminalServerMessage::LoggingState { enabled: true, .. })
        )
    })
    .await;
    let session_id = match message(state.last().unwrap()) {
        Some(TerminalServerMessage::LoggingState { session_id, .. }) => session_id.clone().unwrap(),
        _ => unreachable!(),
    };
    handle.send(body(json!({ "op": "set-title", "title": "Core switch" })));
    handle.send_data(b"show clock\r".to_vec());
    output_until(&handle, "show clock").await;
    handle.close();
    // The record finishes as disconnected (the tab closed) and holds the echoed command.
    let found = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let page = sandbox
                .backend
                .session_history(SessionHistoryQuery {
                    query: Some("clock".into()),
                    ..SessionHistoryQuery::default()
                })
                .await
                .unwrap();
            if let Some(summary) = page.sessions.into_iter().find(|s| s.id == session_id)
                && summary.status != muxus_core::api::SessionLogStatus::Active
            {
                return summary;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(found.title, "Core switch");
    assert_eq!(found.status, SessionEndStatus::Disconnected.into());
    sandbox.stop().await;
}

/// `cancelled-dial` and "tells the login when the window closes the terminal": a terminal
/// closed while it connects gives the attempt up, and a host that hangs is hung up on at once
/// instead of when the handshake times out.
#[tokio::test]
async fn closing_a_connecting_terminal_hangs_up_on_a_host_that_does_not_answer() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let sandbox = start().await;
    let handle = sandbox.backend.open_session(connect(json!({
        "kind": "ssh",
        "target": format!("root@127.0.0.1:{port}"),
        "useConfig": false,
    })));
    let (mut socket, _) = tokio::time::timeout(Duration::from_secs(10), listener.accept())
        .await
        .expect("the host is dialed")
        .unwrap();
    handle.close();
    let hung_up = tokio::time::timeout(Duration::from_secs(3), async {
        let mut buffer = [0u8; 256];
        // The client's own greeting may still be on its way.
        while !matches!(socket.read(&mut buffer).await, Ok(0) | Err(_)) {}
    })
    .await;
    assert!(
        hung_up.is_ok(),
        "the attempt went on after the terminal closed"
    );

    // The next attempt dials anew and waits for nothing that was given up.
    let again = sandbox.backend.open_session(connect(json!({
        "kind": "ssh",
        "target": format!("root@127.0.0.1:{port}"),
        "useConfig": false,
    })));
    tokio::time::timeout(Duration::from_secs(10), listener.accept())
        .await
        .expect("the host is dialed again")
        .unwrap();
    let mut statuses = Vec::new();
    while let Some(event) = again.try_next_event() {
        if let Some(TerminalServerMessage::Status { message, .. }) = message(&event) {
            statuses.push(message.clone());
        }
    }
    assert!(
        statuses
            .iter()
            .all(|status| !status.starts_with("Waiting for the SSH connection")),
        "{statuses:?}"
    );
    again.close();
    sandbox.stop().await;
}

/// A tab redialed after a drop sends the logging its session had: the new session goes on
/// paused, recording input and writing the same file, whatever the stored policy says.
#[tokio::test]
async fn a_redial_goes_on_with_the_logging_of_the_dropped_session() {
    let sandbox = start().await;
    let console = Console::start().await;
    let file = sandbox.dir.path().join("carried.log");
    std::fs::write(&file, "earlier session").unwrap();
    let handle = sandbox.backend.open_session(body(json!({
        "op": "connect",
        "profile": console.profile(),
        "logging": {
            "enabled": true,
            "paused": true,
            "captureInput": true,
            "logFilePath": file.to_string_lossy(),
        },
        "cols": 80,
        "rows": 24,
    })));
    let setup = events_until(&handle, is_ready).await;
    let state = setup
        .iter()
        .find_map(|event| match message(event) {
            Some(TerminalServerMessage::LoggingState {
                enabled,
                paused,
                capture_input,
                file_path,
                ..
            }) => Some((*enabled, *paused, *capture_input, file_path.clone())),
            _ => None,
        })
        .expect("the logging state");
    assert_eq!(
        state,
        (true, true, true, Some(file.to_string_lossy().into_owned()))
    );
    handle.close();
    let text = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let text = std::fs::read_to_string(&file).unwrap();
            if text.contains("Logging to file ended") {
                return text;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        text.starts_with("earlier session\nLogging to file started: "),
        "{text}"
    );
    assert!(text.contains("Session logging paused.\n"), "{text}");
    sandbox.stop().await;
}

// --- moving a session between windows ------------------------------------------------------------

#[tokio::test]
async fn handoff_output_is_held_until_attach_and_released_on_cancel() {
    let sandbox = start().await;
    let console = Console::start().await;
    let source = sandbox.backend.open_session(connect(console.profile()));
    events_until(&source, is_ready).await;
    output_until(&source, "router> ").await;

    source.send(TerminalClientMessage::PrepareTransfer);
    until_transfer_ready(&source).await;
    source.send_data(b"held\r".to_vec());
    console.wait_for(b"held\r").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        source.try_next_event(),
        None,
        "output is held while a transfer is prepared"
    );
    source.send(TerminalClientMessage::CancelTransfer);
    output_until(&source, "held").await;

    // Let the rest of the echo arrive before the next handoff starts.
    tokio::time::sleep(Duration::from_millis(100)).await;
    while source.try_next_event().is_some() {}
    source.send(TerminalClientMessage::PrepareTransfer);
    until_transfer_ready(&source).await;
    source.send_data(b"moved\r".to_vec());
    console.wait_for(b"moved\r").await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let destination = sandbox
        .backend
        .attach_session(source.terminal_id(), 120, 40);
    assert_eq!(
        next_event(&source).await,
        SessionEvent::Closed {
            reason: Some("terminal transferred".into())
        }
    );
    // The destination first learns the session's state, then gets the held output.
    let replay = events_until(&destination, |event| matches!(event, SessionEvent::Data(_))).await;
    let ops: Vec<&TerminalServerMessage> = replay.iter().filter_map(message).collect();
    assert!(matches!(ops[0], TerminalServerMessage::Session { .. }));
    assert!(
        ops.iter()
            .any(|m| matches!(m, TerminalServerMessage::Ready { .. }))
    );
    assert!(
        ops.iter()
            .any(|m| matches!(m, TerminalServerMessage::LoggingState { .. }))
    );
    assert!(
        !ops.iter()
            .any(|m| matches!(m, TerminalServerMessage::Status { .. }))
    );
    match replay.last().unwrap() {
        SessionEvent::Data(data) => assert!(String::from_utf8_lossy(data).contains("moved")),
        _ => unreachable!(),
    }
    // The old window's input goes nowhere; the new one's reaches the console.
    source.send_data(b"stale\r".to_vec());
    destination.send_data(b"fresh\r".to_vec());
    console.wait_for(b"fresh\r").await;
    assert!(!String::from_utf8_lossy(&console.received()).contains("stale"));
    destination.close();
    sandbox.stop().await;
}

#[tokio::test]
async fn a_session_survives_an_unexpected_window_loss_for_the_grace_period() {
    let sandbox =
        support::start_with(|options| options.reattach_grace = Duration::from_millis(300)).await;
    let console = Console::start().await;
    let first = sandbox.backend.open_session(connect(console.profile()));
    events_until(&first, is_ready).await;
    let terminal_id = first.terminal_id().to_string();
    drop(first);
    tokio::time::sleep(Duration::from_millis(50)).await;
    let second = sandbox.backend.attach_session(&terminal_id, 80, 24);
    events_until(&second, is_ready).await;
    second.send_data(b"after\r".to_vec());
    console.wait_for(b"after\r").await;

    second.detach();
    tokio::time::sleep(Duration::from_millis(600)).await;
    let late = sandbox.backend.attach_session(&terminal_id, 80, 24);
    let events = events_until(&late, |event| matches!(event, SessionEvent::Closed { .. })).await;
    assert_eq!(exit_of(&events).2, ExitReason::Disconnected);
    sandbox.stop().await;
}

#[tokio::test]
async fn a_closed_session_ends_at_once() {
    let sandbox = start().await;
    let console = Console::start().await;
    let handle = sandbox.backend.open_session(connect(console.profile()));
    events_until(&handle, is_ready).await;
    let terminal_id = handle.terminal_id().to_string();
    handle.close();
    let closed = events_until(&handle, |event| {
        matches!(event, SessionEvent::Closed { .. })
    })
    .await;
    assert_eq!(closed.last(), Some(&SessionEvent::Closed { reason: None }));
    let late = sandbox.backend.attach_session(&terminal_id, 80, 24);
    let events = events_until(&late, |event| matches!(event, SessionEvent::Closed { .. })).await;
    assert!(is_exit(&events[0]));
    sandbox.stop().await;
}

// --- ssh ---------------------------------------------------------------------------------------

#[tokio::test]
async fn an_ssh_session_signs_in_exchanges_bytes_and_reports_its_exit() {
    let (sandbox, server) = ssh_lab(&[]).await;
    let handle = sandbox
        .backend
        .open_session(connect(json!({ "kind": "ssh", "target": "lab" })));
    let setup = sign_in(&handle).await;
    assert!(
        setup
            .iter()
            .any(|event| matches!(message(event), Some(TerminalServerMessage::HostKey(_))))
    );
    assert!(
        setup
            .iter()
            .any(|event| matches!(message(event), Some(TerminalServerMessage::AuthPrompt(_))))
    );
    let (conn_id, summary) = match message(setup.last().unwrap()) {
        Some(TerminalServerMessage::Ready {
            conn_id,
            host,
            user,
            sftp_available,
            summary,
            ..
        }) => {
            assert_eq!(host.as_deref(), Some("127.0.0.1"));
            assert_eq!(user.as_deref(), Some("tester"));
            assert_eq!(*sftp_available, Some(true));
            (conn_id.clone(), summary.clone().unwrap())
        }
        _ => unreachable!(),
    };
    assert_eq!(summary.user, "tester");
    assert_eq!(summary.auth_methods, vec!["password".to_string()]);
    assert!(summary.forwards.is_empty());
    assert_eq!(
        sandbox
            .backend
            .connections_list()
            .await
            .unwrap()
            .connections[0]
            .id,
        conn_id
    );
    output_until(&handle, "shell ok").await;
    handle.send_data(b"ls\r".to_vec());
    output_until(&handle, "ls").await;
    handle.send(TerminalClientMessage::Resize {
        cols: 120,
        rows: 40,
    });

    // The host stats command runs over the live transport; this server does not run it.
    let stats = sandbox.backend.ssh_host_stats(&conn_id).await.unwrap();
    assert!(matches!(
        stats,
        muxus_core::api::HostStatsResponse::Unsupported { .. }
    ));
    assert_eq!(
        sandbox
            .backend
            .ssh_host_stats("gone")
            .await
            .unwrap_err()
            .status,
        404
    );

    handle.send(TerminalClientMessage::SendBreak);
    let answer = events_until(&handle, |event| {
        matches!(
            message(event),
            Some(TerminalServerMessage::BreakResult { .. })
        )
    })
    .await;
    assert_eq!(
        message(answer.last().unwrap()),
        Some(&TerminalServerMessage::BreakResult {
            ok: false,
            message: Some("BREAK is not available over SSH.".into())
        })
    );

    handle.send_data(b"exit\r".to_vec());
    let end = events_until(&handle, |event| {
        matches!(event, SessionEvent::Closed { .. })
    })
    .await;
    assert_eq!(exit_of(&end), (Some(3), None, ExitReason::Completed));
    assert!(
        server
            .events()
            .contains(&"window-change 120x40".to_string())
    );
    sandbox.stop().await;
}

#[tokio::test]
async fn a_lost_ssh_transport_ends_the_session_as_disconnected() {
    let (sandbox, server) = ssh_lab(&["  StrictHostKeyChecking accept-new"]).await;
    let handle = sandbox
        .backend
        .open_session(connect(json!({ "kind": "ssh", "target": "lab" })));
    sign_in(&handle).await;
    output_until(&handle, "shell ok").await;
    // A paste in flight stops with the connection.
    handle.send(body(json!({
        "op": "paste", "text": "a\nb\nc\nd\n", "bracketed": false, "lineDelayMs": 2000, "charDelayMs": 0,
    })));
    output_until(&handle, "a").await;
    server.disconnect_all().await;
    let end = events_until(&handle, |event| {
        matches!(event, SessionEvent::Closed { .. })
    })
    .await;
    let (_, message, reason) = exit_of(&end);
    assert_eq!(reason, ExitReason::Disconnected);
    assert!(message.is_some());
    sandbox.stop().await;
}

#[tokio::test]
async fn the_ssh_summary_lists_the_config_forwards_that_started() {
    let blocker = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let taken = blocker.local_addr().unwrap().port();
    let free = {
        let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        probe.local_addr().unwrap().port()
    };
    let forward = format!("  LocalForward {free} 127.0.0.1:9");
    let conflicting = format!("  DynamicForward {taken}");
    let (sandbox, _server) =
        ssh_lab(&["  StrictHostKeyChecking accept-new", &forward, &conflicting]).await;
    let handle = sandbox
        .backend
        .open_session(connect(json!({ "kind": "ssh", "target": "lab" })));
    let setup = sign_in(&handle).await;
    assert!(setup.iter().any(|event| matches!(
        message(event),
        Some(TerminalServerMessage::Status { message, .. }) if message.starts_with(&format!("forward -D {taken} failed:"))
    )));
    let summary = match message(setup.last().unwrap()) {
        Some(TerminalServerMessage::Ready { summary, .. }) => summary.clone().unwrap(),
        _ => unreachable!(),
    };
    assert_eq!(summary.forwards.len(), 1);
    assert_eq!(summary.forwards[0].bind_port, free);
    assert_eq!(summary.forwards[0].target_port, Some(9));
    assert_eq!(sandbox.backend.forwards(None).await.unwrap().len(), 1);
    // The session's forwards stop with the last terminal on the connection, even while a
    // background login shares the transport.
    let background = sandbox.backend.open_session(body(json!({
        "op": "dial", "profile": { "kind": "ssh", "target": "lab" }, "quiet": true,
    })));
    events_until(&background, is_ready).await;
    handle.close();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !sandbox.backend.forwards(None).await.unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(background.try_next_event().is_none());
    background.close();
    drop(blocker);
    sandbox.stop().await;
}

#[tokio::test]
async fn a_dial_announces_readiness_and_hands_the_transport_to_a_forward() {
    let (sandbox, _server) = ssh_lab(&["  StrictHostKeyChecking accept-new"]).await;
    let dial = sandbox.backend.open_session(body(json!({
        "op": "dial", "profile": { "kind": "ssh", "target": "lab" },
    })));
    let setup = sign_in(&dial).await;
    assert!(!setup.iter().any(|event| matches!(
        message(event),
        Some(TerminalServerMessage::LoggingState { .. })
    )));
    let conn_id = match message(setup.last().unwrap()) {
        Some(TerminalServerMessage::Ready {
            conn_id, summary, ..
        }) => {
            assert!(summary.is_none());
            conn_id.clone()
        }
        _ => unreachable!(),
    };
    let bind_port = {
        let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        probe.local_addr().unwrap().port()
    };
    let forward = sandbox
        .backend
        .start_forward(body(
            json!({ "connId": conn_id, "type": "dynamic", "bindPort": bind_port }),
        ))
        .await
        .unwrap();
    dial.close();
    tokio::time::sleep(Duration::from_millis(200)).await;
    // The forward's own lease keeps the transport.
    let connections = sandbox
        .backend
        .connections_list()
        .await
        .unwrap()
        .connections;
    assert_eq!(connections.len(), 1);
    assert_eq!(connections[0].id, conn_id);
    sandbox.backend.stop_forward(&forward.id).await.unwrap();
    sandbox.stop().await;
}

/// `terminal-socket-dial`: a shell-less login is let go with its window, where a terminal
/// waits for a window to come back.
#[tokio::test]
async fn a_background_login_is_released_at_once_when_its_window_goes_away() {
    let (sandbox, _server) = ssh_lab(&["  StrictHostKeyChecking accept-new"]).await;
    let dial = sandbox.backend.open_session(body(json!({
        "op": "dial", "profile": { "kind": "ssh", "target": "lab" },
    })));
    sign_in(&dial).await;
    assert_eq!(
        sandbox
            .backend
            .connections_list()
            .await
            .unwrap()
            .connections
            .len(),
        1
    );
    dial.detach();
    // Far inside the fifteen seconds a terminal is kept for.
    tokio::time::timeout(Duration::from_secs(3), async {
        while !sandbox.backend.terminal_ids().is_empty()
            || !sandbox
                .backend
                .connections_list()
                .await
                .unwrap()
                .connections
                .is_empty()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the login and its connection are let go");
    sandbox.stop().await;
}

#[tokio::test]
async fn a_folder_login_sequence_runs_over_the_ssh_shell() {
    let (sandbox, _server) = ssh_lab(&["  StrictHostKeyChecking accept-new"]).await;
    let backend = &sandbox.backend;
    backend
        .patch_ssh_host_metadata("lab", body(json!({ "group": "Lab" })))
        .await
        .unwrap();
    backend
        .put_folder_settings(body(json!({
            "path": "Lab",
            "auth": {},
            "loginSequence": { "steps": [
                { "id": "w", "kind": "wait", "pattern": "shell ok", "timeoutSeconds": 5 },
                { "id": "s", "kind": "send", "text": "terminal length 0", "enter": true },
            ] },
        })))
        .await
        .unwrap();
    let handle = backend.open_session(connect(json!({ "kind": "ssh", "target": "lab" })));
    let setup = sign_in(&handle).await;
    // The tab learns a sequence runs before `ready`.
    assert!(setup.iter().any(|event| matches!(
        message(event),
        Some(TerminalServerMessage::LoginSequence {
            state: LoginSequenceState::Running,
            ..
        })
    )));
    let (mut echoed, mut done) = (String::new(), false);
    while !(done && echoed.contains("terminal length 0")) {
        match next_event(&handle).await {
            SessionEvent::Data(data) => echoed.push_str(&String::from_utf8_lossy(&data)),
            SessionEvent::Message(TerminalServerMessage::LoginSequence { state, .. }) => {
                assert_ne!(state, LoginSequenceState::Failed);
                done |= state == LoginSequenceState::Done;
            }
            SessionEvent::Message(_) => {}
            SessionEvent::Closed { reason } => panic!("closed: {reason:?}"),
        }
    }
    handle.close();
    sandbox.stop().await;
}

#[tokio::test]
async fn saved_tunnels_start_with_the_backend_from_a_vault_password() {
    let server = start_sshd(
        ServerSpec::new()
            .password("pw")
            .methods(&[russh::MethodKind::Password]),
    )
    .await;
    // One credential store across the restart, as the OS store would be.
    let keys: Arc<dyn muxus_store::vault::VaultKeyStore> =
        Arc::new(muxus_store::vault::MemoryVaultKeyStore::new());
    let shared_keys = keys.clone();
    let sandbox =
        support::start_with(move |options| options.vault_key_store = Some(shared_keys)).await;
    sandbox.write_ssh_config(&[
        "Host lab",
        "  HostName 127.0.0.1",
        "  User tester",
        &format!("  Port {}", server.port()),
    ]);
    let backend = &sandbox.backend;
    backend.create_vault("master-pass-12", None).await.unwrap();
    let account = muxus_store::vault::ssh_password_account("tester", "127.0.0.1", server.port());
    backend
        .vault()
        .remember_ssh_password(&account, "tester@127.0.0.1", "pw", None)
        .unwrap();
    // Trust the host the way the forwarding panel's interactive dial does.
    let dial = backend.open_session(body(
        json!({ "op": "dial", "profile": { "kind": "ssh", "target": "lab" } }),
    ));
    sign_in(&dial).await;
    dial.close();
    let echo = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let echo_port = echo.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = echo.accept().await {
            tokio::spawn(async move {
                let mut buffer = [0u8; 64];
                while let Ok(read) = socket.read(&mut buffer).await {
                    if read == 0 || socket.write_all(&buffer[..read]).await.is_err() {
                        break;
                    }
                }
            });
        }
    });
    let bind_port = {
        let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        probe.local_addr().unwrap().port()
    };
    backend
        .save_tunnel(body(json!({
            "target": "lab", "type": "local", "bindPort": bind_port,
            "targetHost": "127.0.0.1", "targetPort": echo_port, "autoStart": true,
        })))
        .await
        .unwrap();
    let Sandbox { dir, backend } = sandbox;
    backend.shutdown().await;

    let sandbox = support::start_in(dir, move |options| options.vault_key_store = Some(keys)).await;
    let active = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let forwards = sandbox.backend.forwards(None).await.unwrap();
            if let Some(forward) = forwards.first()
                && forward.status == muxus_core::api::ForwardStatus::Active
            {
                return forward.clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the tunnel starts with the backend");
    assert_eq!(active.bind_port, bind_port);
    let mut socket = tokio::net::TcpStream::connect(("127.0.0.1", bind_port))
        .await
        .unwrap();
    socket.write_all(b"through").await.unwrap();
    let mut reply = [0u8; 7];
    socket.read_exact(&mut reply).await.unwrap();
    assert_eq!(&reply, b"through");
    sandbox.stop().await;
}

/// What a quiet dial ended with: the window's questions it was sent, and its exit.
async fn quiet_dial(
    sandbox: &Sandbox,
    target: serde_json::Value,
) -> (usize, Option<TerminalServerMessage>) {
    let dial = sandbox.backend.open_session(body(json!({
        "op": "dial", "profile": target, "quiet": true,
    })));
    let events = events_until(&dial, |event| matches!(event, SessionEvent::Closed { .. })).await;
    let questions = events
        .iter()
        .filter(|event| {
            matches!(
                message(event),
                Some(TerminalServerMessage::HostKey(_) | TerminalServerMessage::AuthPrompt(_))
            )
        })
        .count();
    let exit = events.iter().rev().find_map(|event| match message(event) {
        Some(exit @ TerminalServerMessage::Exit { .. }) => Some(exit.clone()),
        _ => None,
    });
    (questions, exit)
}

/// `a quiet dial`: a connection nobody asked for puts no question to anybody. It ends where
/// the login would ask one and says that an answer was wanted.
#[tokio::test]
async fn a_quiet_dial_asks_nobody_and_says_that_an_answer_was_wanted() {
    let unanswered = TerminalServerMessage::Exit {
        code: Some(1),
        message: Some("The login asks for something only you can give.".into()),
        reason: ExitReason::Failed,
        unanswered: Some(true),
    };
    let lab = json!({ "kind": "ssh", "target": "lab" });
    // A host key nobody has accepted: it is not trusted by itself.
    let (sandbox, _server) = ssh_lab(&[]).await;
    assert_eq!(
        quiet_dial(&sandbox, lab.clone()).await,
        (0, Some(unanswered.clone()))
    );
    sandbox.stop().await;
    // A password nobody has saved.
    let (sandbox, _server) = ssh_lab(&["  StrictHostKeyChecking accept-new"]).await;
    assert_eq!(
        quiet_dial(&sandbox, lab.clone()).await,
        (0, Some(unanswered))
    );

    // A host that cannot be reached is no question of answers: the window is told why.
    let closed = {
        let probe = TcpListener::bind("127.0.0.1:0").await.unwrap();
        probe.local_addr().unwrap().port()
    };
    let (questions, exit) = quiet_dial(
        &sandbox,
        json!({ "kind": "ssh", "target": format!("root@127.0.0.1:{closed}"), "useConfig": false }),
    )
    .await;
    assert_eq!(questions, 0);
    match exit {
        Some(TerminalServerMessage::Exit {
            code: Some(1),
            message: Some(message),
            reason: ExitReason::Failed,
            unanswered: None,
        }) => assert!(!message.is_empty() && !message.contains("only you can give")),
        other => panic!("{other:?}"),
    }

    // A person's dial is asked.
    let dial = sandbox
        .backend
        .open_session(body(json!({ "op": "dial", "profile": lab })));
    sign_in(&dial).await;
    dial.close();
    sandbox.stop().await;
}

#[tokio::test]
async fn a_dial_announces_readiness_only_after_post_auth_password_saving() {
    let (sandbox, _server) = ssh_lab(&["  StrictHostKeyChecking accept-new"]).await;
    let backend = &sandbox.backend;
    let dial = backend.open_session(body(
        json!({ "op": "dial", "profile": { "kind": "ssh", "target": "lab" } }),
    ));
    let mut asked_to_create = false;
    loop {
        let event = next_event(&dial).await;
        match message(&event) {
            Some(TerminalServerMessage::AuthPrompt(info)) => {
                let purpose = info.purpose;
                let answers =
                    if purpose == Some(muxus_core::protocol::AuthPromptPurpose::VaultCreate) {
                        asked_to_create = true;
                        vec!["master-pass-12".to_string(), "master-pass-12".to_string()]
                    } else {
                        vec!["pw".to_string()]
                    };
                dial.send(TerminalClientMessage::AuthResponse(AuthPromptResponse {
                    answers,
                    remember_password: Some(true),
                    skipped: None,
                }));
            }
            Some(TerminalServerMessage::Ready { summary, .. }) => {
                assert!(summary.is_none());
                break;
            }
            Some(TerminalServerMessage::Exit { message, .. }) => panic!("dial failed: {message:?}"),
            _ => {}
        }
    }
    assert!(
        asked_to_create,
        "remembering a password creates the vault first"
    );
    // The password is saved by the time the dial says it is ready.
    assert_eq!(backend.vault_status().await.unwrap().credential_count, 1);

    // A dial session moves between windows like any other.
    let destination = backend.attach_session(dial.terminal_id(), 100, 30);
    assert_eq!(
        next_event(&dial).await,
        SessionEvent::Closed {
            reason: Some("terminal transferred".into())
        }
    );
    events_until(&destination, is_ready).await;
    assert_eq!(
        backend.connections_list().await.unwrap().connections.len(),
        1
    );
    destination.close();
    tokio::time::timeout(Duration::from_secs(10), async {
        while !backend
            .connections_list()
            .await
            .unwrap()
            .connections
            .is_empty()
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the last lease closes the transport");
    sandbox.stop().await;
}

// --- host keys, anti-idle and prompt waiting (terminal-socket-host-keys, -anti-idle, -paste) ----

#[tokio::test]
async fn an_ssh_hosts_keys_reach_the_pty_request_the_login_sequence_and_vault_secrets() {
    let (sandbox, server) = ssh_lab(&["  StrictHostKeyChecking accept-new"]).await;
    let backend = &sandbox.backend;
    backend
        .patch_ssh_host_metadata(
            "lab",
            body(json!({
                "backspaceKey": "ctrl-h", "enterKey": "lf",
                "loginSequence": { "steps": [
                    { "id": "w", "kind": "wait", "pattern": "shell ok", "timeoutSeconds": 5 },
                    { "id": "s", "kind": "send", "text": "terminal length 0", "enter": true },
                ] },
            })),
        )
        .await
        .unwrap();
    backend.create_vault("master-pass-12", None).await.unwrap();
    let secret = backend
        .create_vault_secret(body(json!({
            "name": "Enable", "value": "s3cret", "masterPassword": "master-pass-12",
        })))
        .await
        .unwrap()
        .secret;
    let handle = backend.open_session(connect(json!({ "kind": "ssh", "target": "lab" })));
    sign_in(&handle).await;
    // The pty advertises the ^H the window sends for Backspace.
    let (_, _, _, modes) = server.log.lock().unwrap().ptys.last().unwrap().clone();
    assert!(modes.contains(&(russh::Pty::VERASE, 0x08)));
    // The login sequence presses the host's Enter: LF.
    output_until(&handle, "terminal length 0\n").await;
    backend
        .send_vault_secret(
            &secret.id,
            body(json!({ "terminalIds": [handle.terminal_id()], "enter": true })),
        )
        .await
        .unwrap();
    output_until(&handle, "s3cret\n").await;
    handle.close();
    sandbox.stop().await;
}

/// A Telnet console that answers each line with the IOS prompt, or rejects a line starting
/// with "bogus"; it keeps every line it received.
async fn ios_console() -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = lines.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let sink = sink.clone();
            tokio::spawn(async move {
                let _ = socket.write_all(b"R1#").await;
                let mut buffer = [0u8; 4096];
                let mut line = Vec::new();
                while let Ok(read) = socket.read(&mut buffer).await {
                    if read == 0 {
                        break;
                    }
                    for &byte in &buffer[..read] {
                        match byte {
                            b'\r' => {
                                let text = String::from_utf8_lossy(&line).into_owned();
                                line.clear();
                                sink.lock().unwrap().push(text.clone());
                                let answer = if text.starts_with("bogus") {
                                    format!(
                                        "{text}\r\n% Invalid input detected at '^' marker.\r\n\r\nR1#"
                                    )
                                } else {
                                    format!("{text}\r\nR1#")
                                };
                                if socket.write_all(answer.as_bytes()).await.is_err() {
                                    return;
                                }
                            }
                            b'\n' | 0 => {}
                            // Telnet negotiation and other controls carry no line text.
                            byte if (0x20..0x7f).contains(&byte) => line.push(byte),
                            _ => {}
                        }
                    }
                }
            });
        }
    });
    (port, lines)
}

#[tokio::test]
async fn a_paste_waits_for_the_telnet_prompt_and_stops_at_the_line_the_device_rejects() {
    let sandbox = start().await;
    let (port, lines) = ios_console().await;
    let handle = sandbox.backend.open_session(connect(
        json!({ "kind": "telnet", "host": "127.0.0.1", "port": port }),
    ));
    events_until(&handle, is_ready).await;
    output_until(&handle, "R1#").await;
    handle.send(body(json!({
        "op": "paste", "text": "interface ge-0/0/1\nbogus command\nshutdown\n",
        "bracketed": false, "lineDelayMs": 0, "charDelayMs": 0,
        "prompt": {
            "promptPattern": "[>#$]\\s*$", "timeoutMs": 5000,
            "errorPattern": "^%\\s*(Invalid|Incomplete|Ambiguous)",
        },
    })));
    let events = events_until(&handle, |event| {
        matches!(
            message(event),
            Some(TerminalServerMessage::PasteProgress {
                state: PasteProgressState::Stopped,
                ..
            })
        )
    })
    .await;
    match message(events.last().unwrap()) {
        Some(TerminalServerMessage::PasteProgress {
            line,
            message,
            stop_id,
            ..
        }) => {
            assert_eq!(*line, 2);
            assert_eq!(*stop_id, Some(1));
            assert_eq!(
                message.as_deref(),
                Some(
                    "Line 2 of 3 (“bogus command”) was answered with “% Invalid input detected at '^' marker.”"
                )
            );
        }
        _ => unreachable!(),
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        *lines.lock().unwrap(),
        vec!["interface ge-0/0/1".to_string(), "bogus command".into()]
    );
    handle.close();
    sandbox.stop().await;
}

#[tokio::test]
async fn anti_idle_waits_for_the_first_input_on_a_saved_telnet_host_then_types_its_text() {
    let sandbox = start().await;
    let backend = &sandbox.backend;
    let console = Console::start().await;
    let saved = backend
        .save_saved_host(body(json!({
            "name": "Console",
            "profile": { "kind": "telnet", "host": "127.0.0.1", "port": console.port },
        })))
        .await
        .unwrap();
    backend
        .patch_saved_host_metadata(
            &saved.id,
            body(json!({
                "antiIdle": { "intervalSeconds": 10, "text": "show clock", "enter": true },
            })),
        )
        .await
        .unwrap();
    let handle = backend.open_session(connect(json!({
        "kind": "telnet", "host": "127.0.0.1", "port": console.port, "profileId": saved.id,
    })));
    events_until(&handle, is_ready).await;
    output_until(&handle, "router> ").await;
    // Left at the login prompt: nothing is typed as a username.
    tokio::time::sleep(Duration::from_millis(10_500)).await;
    assert!(
        !console
            .received()
            .windows(b"show clock".len())
            .any(|window| window == b"show clock")
    );
    handle.send_data(b"admin".to_vec());
    console.wait_for(b"admin").await;
    // Anti-idle types a full interval (10 s) after that input, so the wait must outlast it;
    // the default 10 s wait raced the timer and failed whenever the machine was busy.
    console
        .wait_for_within(b"adminshow clock\r\n", Duration::from_secs(20))
        .await;
    handle.close();
    sandbox.stop().await;
}

// --- serial ------------------------------------------------------------------------------------

#[cfg(unix)]
mod serial {
    use std::io::{Read, Write};

    use serialport::{SerialPort, TTYPort};

    use super::*;

    /// Read the far end of the pty until `until` arrived.
    fn read_line_end(port: &mut TTYPort, until: &[u8]) -> Vec<u8> {
        let mut received = Vec::new();
        let mut buffer = [0u8; 256];
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !received.windows(until.len()).any(|window| window == until) {
            assert!(
                std::time::Instant::now() < deadline,
                "timed out: {received:?}"
            );
            match port.read(&mut buffer) {
                Ok(read) => received.extend_from_slice(&buffer[..read]),
                Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {}
                Err(error) => panic!("{error}"),
            }
        }
        received
    }

    #[tokio::test]
    async fn a_serial_session_carries_bytes_paced_pastes_and_break_answers() {
        let sandbox = start().await;
        let (mut device, line) = TTYPort::pair().unwrap();
        let path = line.name().unwrap();
        let handle = sandbox.backend.open_session(connect(json!({
            "kind": "serial", "path": path, "baudRate": 9600,
        })));
        let setup = events_until(&handle, is_ready).await;
        assert!(setup.iter().any(|event| matches!(
            message(event),
            Some(TerminalServerMessage::Status { message, transient: Some(true) })
                if message == &format!("Opening {path} at 9600 baud …")
        )));
        match message(setup.last().unwrap()) {
            Some(TerminalServerMessage::Ready { conn_id, .. }) => {
                assert!(conn_id.starts_with("serial-"))
            }
            _ => unreachable!(),
        }
        device.write_all(b"login: ").unwrap();
        output_until(&handle, "login: ").await;
        handle.send_data(b"admin\r".to_vec());
        let mut device = tokio::task::spawn_blocking(move || {
            read_line_end(&mut device, b"admin\r");
            device
        })
        .await
        .unwrap();

        // A paced paste waits for each line to leave the line before its delay.
        handle.send(body(json!({
            "op": "paste", "text": "conf t\nend\n", "bracketed": false,
            "lineDelayMs": 20, "charDelayMs": 0,
        })));
        let reader = tokio::task::spawn_blocking(move || {
            read_line_end(&mut device, b"conf t\rend\r");
            device
        });
        events_until(&handle, |event| {
            matches!(
                message(event),
                Some(TerminalServerMessage::PasteProgress {
                    state: PasteProgressState::Done,
                    ..
                })
            )
        })
        .await;
        let _device = reader.await.unwrap();

        // A pty takes the break but has no modem lines, so the BREAK is answered as failed.
        handle.send(TerminalClientMessage::SendBreak);
        let answer = events_until(&handle, |event| {
            matches!(
                message(event),
                Some(TerminalServerMessage::BreakResult { .. })
            )
        })
        .await;
        match message(answer.last().unwrap()) {
            Some(TerminalServerMessage::BreakResult { ok, message }) => {
                assert!(!ok);
                assert!(
                    message
                        .as_deref()
                        .unwrap()
                        .starts_with("Could not send BREAK: ")
                );
            }
            _ => unreachable!(),
        }
        handle.close();
        drop(line);
        sandbox.stop().await;
    }
}

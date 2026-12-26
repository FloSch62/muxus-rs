//! The `RexControl` and `RexDataStream` cases of `tests/unit/server/rex-protocol.test.ts`.
//! Its `crc32c`, `SnapshotSkipper` and `RexStreamFilter` cases are with those modules.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::{client, eventually, wait};
use crate::control::RexControl;
use crate::data_stream::{RexDataEvent, RexDataStream};
use crate::protocol::{RexClientInfo, RexDial, RexSessionEvent, RexStreamMessage};
use crate::testing::{FakeBlock, FakeRex, snapshot_bytes};

mod rex_control {
    use super::*;

    #[tokio::test]
    async fn introduces_itself_briefly_and_asks_for_the_revision_it_speaks() {
        let rex = FakeRex::start().await;
        let wordy = RexClientInfo {
            name: "M".repeat(200),
            label: Some("L".repeat(200)),
            ..client()
        };
        let control = RexControl::open(&rex.dial(), &wordy).await.unwrap();
        let hello = rex.hellos()[0].clone();
        assert_eq!(hello["type"], "hello");
        assert_eq!(hello["api_revision"], 37);
        assert_eq!(hello["client"]["kind"], "app");
        assert_eq!(hello["client"]["version"], "0.0.0-test");
        assert!(hello.to_string().len() < 512, "{hello}");
        assert_eq!(control.revision(), 37);
        control.close();
        rex.stop().await;
    }

    #[tokio::test]
    async fn matches_answers_to_requests_sent_side_by_side() {
        let rex = FakeRex::start().await;
        rex.add_session("one", vec![]);
        let control = RexControl::open(&rex.dial(), &client()).await.unwrap();
        let (list, all, again) = tokio::join!(
            control.request("session.list", None),
            control.request(
                "session.attach_all",
                Some(json!({ "event_scope": "session" }))
            ),
            control.request("session.list", None),
        );
        assert_eq!(list.unwrap()["sessions"].as_array().unwrap().len(), 1);
        assert_eq!(all.unwrap(), json!({}));
        assert_eq!(again.unwrap()["sessions"].as_array().unwrap().len(), 1);
        control.close();
        rex.stop().await;
    }

    #[tokio::test]
    async fn turns_a_refusal_into_an_error_with_the_servers_code() {
        let rex = FakeRex::start().await;
        let control = RexControl::open(&rex.dial(), &client()).await.unwrap();
        let error = control
            .request(
                "session.attach",
                Some(json!({ "session_id": "session:gone" })),
            )
            .await
            .unwrap_err();
        assert!(error.is(&["session_not_found"]), "{error:?}");
        assert!(error.message.contains("session:gone"), "{error:?}");
        control.close();
        rex.stop().await;
    }

    #[tokio::test]
    async fn delivers_the_events_of_an_attached_session() {
        let rex = FakeRex::start().await;
        let block = rex.add_block("shell", "");
        let session = rex.add_session("watched", vec![vec![block.clone()]]);
        let control = RexControl::open(&rex.dial(), &client()).await.unwrap();
        control
            .request(
                "session.attach",
                Some(json!({ "session_id": session.id() })),
            )
            .await
            .unwrap();
        let events: Arc<Mutex<Vec<RexSessionEvent>>> = Arc::default();
        let heard = events.clone();
        control.on_event(move |event| heard.lock().unwrap().push(event.clone()));
        rex.close_block(&block);
        let expected = vec![RexSessionEvent {
            session_id: session.id().to_string(),
            event_type: "block_closed".into(),
            payload: json!({ "block_id": block.id() })
                .as_object()
                .unwrap()
                .clone(),
        }];
        eventually("the event arrives", || *events.lock().unwrap() == expected).await;
        control.close();
        rex.stop().await;
    }

    #[tokio::test]
    async fn fails_what_waits_and_says_so_once_when_the_server_goes_away() {
        let rex = FakeRex::start().await;
        rex.set_write_delay(Duration::from_secs(5));
        let block = rex.add_block("shell", "");
        let session = rex.add_session("s", vec![vec![block.clone()]]);
        let control = RexControl::open(&rex.dial(), &client()).await.unwrap();
        control
            .request(
                "session.attach",
                Some(json!({ "session_id": session.id() })),
            )
            .await
            .unwrap();
        let reasons: Arc<Mutex<Vec<String>>> = Arc::default();
        let said = reasons.clone();
        control.on_close(move |reason| said.lock().unwrap().push(reason.to_string()));
        let waiting = {
            let control = control.clone();
            let (session, block) = (session.id().to_string(), block.id().to_string());
            tokio::spawn(async move {
                control
                    .terminal(&session, &block, "write", json!({ "data": "x" }))
                    .await
            })
        };
        eventually("the write is held", || rex.writes_in_flight() == 1).await;
        rex.drop_controls();
        let error = waiting.await.unwrap().unwrap_err();
        assert!(error.is(&["connection"]), "{error:?}");
        assert_eq!(reasons.lock().unwrap().len(), 1);
        assert!(control.closed());
        let after = control.request("session.list", None).await.unwrap_err();
        assert_eq!(after.code, "connection");
        rex.stop().await;
    }

    #[tokio::test]
    async fn gives_up_on_a_request_the_server_never_answers() {
        let rex = FakeRex::start().await;
        rex.set_write_delay(Duration::from_secs(5));
        let block = rex.add_block("shell", "");
        let session = rex.add_session("s", vec![vec![block.clone()]]);
        let control = RexControl::open(&rex.dial(), &client()).await.unwrap();
        control
            .request(
                "session.attach",
                Some(json!({ "session_id": session.id() })),
            )
            .await
            .unwrap();
        let error = control
            .terminal_within(
                session.id(),
                block.id(),
                "write",
                json!({ "data": "x" }),
                Duration::from_millis(50),
            )
            .await
            .unwrap_err();
        assert_eq!(error.code, "timeout");
        control.close();
        rex.stop().await;
    }

    #[tokio::test]
    async fn explains_a_server_that_speaks_no_common_revision() {
        let rex = FakeRex::start().await;
        rex.set_refuse_hello(Some("no common api revision"));
        let error = RexControl::open(&rex.dial(), &client()).await.unwrap_err();
        assert!(error.message.contains("Update Rex or Muxus"), "{error:?}");
        rex.stop().await;
    }

    #[tokio::test]
    async fn reports_a_socket_nothing_listens_on_as_a_connection_failure() {
        let rex = FakeRex::start().await;
        rex.stop().await;
        let error = RexControl::open(&rex.dial(), &client()).await.unwrap_err();
        assert!(error.is_connection(), "{error:?}");
    }
}

mod rex_data_stream {
    use super::*;

    /// A terminal, a connection attached to its session, and a ticket for its stream.
    async fn ticket_for(rex: &FakeRex) -> (FakeBlock, RexControl, String) {
        let block = rex.add_block("shell", "");
        let session = rex.add_session("s", vec![vec![block.clone()]]);
        let control = RexControl::open(&rex.dial(), &client()).await.unwrap();
        control
            .request(
                "session.attach",
                Some(json!({ "session_id": session.id() })),
            )
            .await
            .unwrap();
        let answer = control
            .request(
                "data.connect",
                Some(json!({
                    "session_id": session.id(),
                    "block_id": block.id(),
                    "data_ref_id": "terminal",
                    "subprotocol": "rex.data.terminal.v1",
                })),
            )
            .await
            .unwrap();
        let ticket = answer["ticket"].as_str().unwrap().to_string();
        (block, control, ticket)
    }

    /// What a stream said so far.
    #[derive(Default)]
    struct Seen {
        output: Vec<u8>,
        messages: Vec<RexStreamMessage>,
        closed: Vec<(u16, String)>,
    }

    impl Seen {
        fn text(&self) -> String {
            String::from_utf8_lossy(&self.output).into_owned()
        }

        /// Read the stream until `check` holds.
        async fn until(
            &mut self,
            stream: &RexDataStream,
            what: &str,
            check: impl Fn(&Seen) -> bool,
        ) {
            while !check(self) {
                let next = tokio::time::timeout(Duration::from_secs(3), stream.next()).await;
                match next {
                    Ok(Some(RexDataEvent::Output(data))) => self.output.extend_from_slice(&data),
                    Ok(Some(RexDataEvent::Message(message))) => self.messages.push(message),
                    Ok(Some(RexDataEvent::Closed { code, reason })) => {
                        self.closed.push((code, reason));
                    }
                    Ok(None) => panic!("the stream is over before {what}"),
                    Err(_) => panic!("waited in vain: {what}"),
                }
            }
        }
    }

    fn message(value: Value) -> RexStreamMessage {
        value.as_object().unwrap().clone()
    }

    #[tokio::test]
    async fn skips_the_snapshot_reads_the_size_and_then_carries_the_output() {
        let rex = FakeRex::start().await;
        let (block, control, ticket) = ticket_for(&rex).await;
        let mut seen = Seen::default();
        let stream = RexDataStream::open(&rex.dial(), &ticket).await.unwrap();
        stream.live().await;
        let size = message(json!({ "type": "resize", "cols": 80, "rows": 24, "owner": null }));
        seen.until(&stream, "the size is told", |seen| {
            !seen.messages.is_empty()
        })
        .await;
        assert_eq!(seen.messages, vec![size]);
        rex.output(&block, "hello ");
        rex.message(&block, json!({ "type": "theme", "background": "#000000" }));
        rex.output(&block, "world");
        seen.until(&stream, "the output arrives", |seen| {
            seen.output.len() >= "hello world".len()
        })
        .await;
        assert_eq!(seen.text(), "hello world");
        assert_eq!(
            seen.messages.last(),
            Some(&message(
                json!({ "type": "theme", "background": "#000000" })
            ))
        );
        stream.close();
        control.close();
        rex.stop().await;
    }

    #[tokio::test]
    async fn reports_how_the_server_ended_the_stream() {
        let rex = FakeRex::start().await;
        let (block, control, ticket) = ticket_for(&rex).await;
        let mut seen = Seen::default();
        let stream = RexDataStream::open(&rex.dial(), &ticket).await.unwrap();
        stream.live().await;
        rex.drop_streams(&block, 4000, "block closed");
        seen.until(&stream, "the end is told", |seen| !seen.closed.is_empty())
            .await;
        assert_eq!(seen.closed, vec![(4000, "block closed".to_string())]);
        // Nothing follows the end.
        assert_eq!(stream.next().await, None);
        control.close();
        rex.stop().await;
    }

    #[tokio::test]
    async fn does_not_report_an_end_it_asked_for() {
        let rex = FakeRex::start().await;
        let (_block, control, ticket) = ticket_for(&rex).await;
        let stream = RexDataStream::open(&rex.dial(), &ticket).await.unwrap();
        stream.close();
        wait(50).await;
        while let Some(event) = stream.next().await {
            assert!(!matches!(event, RexDataEvent::Closed { .. }), "{event:?}");
        }
        control.close();
        rex.stop().await;
    }

    #[tokio::test]
    async fn explains_a_refused_ticket() {
        let rex = FakeRex::start().await;
        let (_block, control, ticket) = ticket_for(&rex).await;
        rex.set_reject_data(Some(1));
        let error = RexDataStream::open(&rex.dial(), &ticket).await.unwrap_err();
        assert!(
            error.message.contains("refused the terminal stream"),
            "{error:?}"
        );
        control.close();
        rex.stop().await;
    }

    #[tokio::test]
    async fn refuses_a_ticket_of_the_wrong_size_before_dialing() {
        let rex = FakeRex::start().await;
        let dialed = Arc::new(AtomicUsize::new(0));
        let dial: RexDial = {
            let (dialed, dial) = (dialed.clone(), rex.dial());
            Arc::new(move || {
                dialed.fetch_add(1, Ordering::SeqCst);
                dial()
            })
        };
        let error = RexDataStream::open(&dial, "c2hvcnQ").await.unwrap_err();
        assert_eq!(error.code, "bad_request");
        assert_eq!(dialed.load(Ordering::SeqCst), 0);
        rex.stop().await;
    }

    #[tokio::test]
    async fn ends_the_stream_when_the_snapshot_is_in_a_format_it_does_not_read() {
        let rex = FakeRex::start().await;
        let (_block, control, ticket) = ticket_for(&rex).await;
        rex.set_snapshot(Some(snapshot_bytes(&[], 9)));
        let mut seen = Seen::default();
        let stream = RexDataStream::open(&rex.dial(), &ticket).await.unwrap();
        stream.live().await;
        seen.until(&stream, "the end is told", |seen| !seen.closed.is_empty())
            .await;
        assert_eq!(seen.closed.len(), 1);
        assert_eq!(seen.closed[0].0, 1002);
        assert!(
            seen.closed[0].1.contains("newer format"),
            "{:?}",
            seen.closed
        );
        control.close();
        rex.stop().await;
    }

    /// Not upstream's case: a stream that ends without a closing word has no reason to give.
    #[tokio::test]
    async fn reports_a_stream_that_just_broke_by_its_code_alone() {
        let rex = FakeRex::start().await;
        let (_block, control, ticket) = ticket_for(&rex).await;
        let mut seen = Seen::default();
        let stream = RexDataStream::open(&rex.dial(), &ticket).await.unwrap();
        stream.live().await;
        // The server goes away with its sockets, none of which says goodbye.
        rex.stop().await;
        seen.until(&stream, "the end is told", |seen| !seen.closed.is_empty())
            .await;
        assert_eq!(seen.closed, vec![(1006, String::new())]);
        control.close();
    }
}

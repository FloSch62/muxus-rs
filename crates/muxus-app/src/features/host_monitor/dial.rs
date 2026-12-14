//! The monitor's own connections (`dialProfile` in `client/src/api/dial.ts`): an SSH transport
//! with no terminal, held until it is closed. Without someone to ask, every sign-in question is
//! refused, and the failure says that the user is needed.

use std::cell::Cell;
use std::rc::Rc;

use futures_lite::future::BoxedLocal;
use muxus_core::protocol::{TerminalClientMessage, TerminalServerMessage};
use muxus_session::{Backend, SessionEvent, SessionHandle};

use crate::features::forwarding::start::{DialAnswer, DialPrompt, dial_connection};
use crate::model::SshProfile;

/// Answers a dial's sign-in questions through the user.
pub type Ask = Rc<dyn Fn(DialPrompt) -> BoxedLocal<DialAnswer>>;

/// Why a dial did not come up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DialFailure {
    pub message: String,
    /// A question was refused because nobody may be asked.
    pub needs_user: bool,
}

/// The answer given when nobody may be asked: cancel the sign-in, distrust the key.
pub fn refusal(prompt: &DialPrompt) -> DialAnswer {
    match prompt {
        DialPrompt::Auth(_) => DialAnswer::Auth(None),
        DialPrompt::HostKey(_) => DialAnswer::HostKey(false),
    }
}

/// The dial message: the profile without an environment to enter, with the keepalive
/// preference.
pub fn dial_message(profile: &SshProfile, keepalive_seconds: f64) -> TerminalClientMessage {
    let mut profile = SshProfile {
        environment: None,
        ..profile.clone()
    };
    // A disabled keepalive is left out, so a stale value can never outvote it.
    profile.keepalive_interval_seconds =
        (keepalive_seconds > 0.).then(|| keepalive_seconds.round() as u32);
    TerminalClientMessage::Dial { profile }
}

/// Dial `profile`. With `ask`, its questions go to the user; without, they are refused. The
/// returned session holds the connection until it is closed.
pub async fn dial_profile(
    backend: &Backend,
    profile: &SshProfile,
    keepalive_seconds: f64,
    ask: Option<Ask>,
) -> Result<(SessionHandle, String), DialFailure> {
    let needs_user = Cell::new(false);
    dial_connection(
        backend,
        dial_message(profile, keepalive_seconds),
        |_| {},
        |prompt| -> BoxedLocal<DialAnswer> {
            match &ask {
                Some(ask) => ask(prompt),
                None => {
                    needs_user.set(true);
                    Box::pin(std::future::ready(refusal(&prompt)))
                }
            }
        },
    )
    .await
    .map_err(|message| DialFailure {
        message,
        needs_user: needs_user.get(),
    })
}

/// Wait until the transport of a dial that came up goes away; the backend's reason, when it
/// gave one.
pub async fn closed(handle: &SessionHandle) -> Option<String> {
    let mut reason = None;
    while let Some(event) = handle.next_event().await {
        match event {
            SessionEvent::Message(TerminalServerMessage::Exit { message, .. }) => {
                reason = message.filter(|message| !message.is_empty());
            }
            SessionEvent::Closed { .. } => break,
            _ => {}
        }
    }
    reason
}

#[cfg(test)]
mod tests {
    use super::*;
    use muxus_core::protocol::{AuthPromptInfo, HostKeyChallenge, TrustState};

    #[test]
    fn refuses_every_question_when_nobody_may_be_asked() {
        assert_eq!(
            refusal(&DialPrompt::Auth(AuthPromptInfo::default())),
            DialAnswer::Auth(None)
        );
        assert_eq!(
            refusal(&DialPrompt::HostKey(HostKeyChallenge {
                host: "web-01".into(),
                port: 22,
                key_type: "ssh-ed25519".into(),
                fingerprint: "SHA256:x".into(),
                state: TrustState::New,
                previous: None,
                hop: None,
            })),
            DialAnswer::HostKey(false)
        );
    }

    #[test]
    fn sends_the_keepalive_only_when_it_is_on() {
        let profile = SshProfile::new("web-01");
        let TerminalClientMessage::Dial { profile: sent } = dial_message(&profile, 14.6) else {
            panic!("not a dial");
        };
        assert_eq!(sent.keepalive_interval_seconds, Some(15));
        let TerminalClientMessage::Dial { profile: sent } = dial_message(&profile, 0.) else {
            panic!("not a dial");
        };
        assert_eq!(sent.keepalive_interval_seconds, None);
    }
}

//! The registry's one `POST /device/capabilities`, and what its answer says besides the grants.

use std::sync::Arc;

use aiden_json::{Object, Value};
use tokio_util::sync::CancellationToken;

use super::{PEER_MAX_CAPABILITIES, PeerClient, PeerHostRegistry, PeerRegistryError, StoredPeerHost};
use crate::event_loop_stall::parse_event_loop_stall;
use crate::pairing::{parse_iso_ms, peer_record, peer_strings};
use crate::transport::{PeerRequest, PeerTransportErrorCode};
use crate::types::PeerHostEventLoopStall;

impl PeerHostRegistry {
    /// The pause `id` reported while its grants were asked for, handed out once: an answer from an
    /// earlier connection must not replace a newer pause.
    pub fn take_event_loop_stall(&self, id: &str) -> Option<PeerHostEventLoopStall> {
        self.lock_state().event_loop_stalls.remove(id)
    }

    /// Reads the `serverTime` of a `/server` answer that just came.
    pub(super) fn note_clock(&self, id: &str, server: &Object) {
        let Some(theirs) = server.get("serverTime").and_then(Value::as_str).and_then(parse_iso_ms) else { return };
        let ahead = theirs.saturating_sub(self.now_ms());
        self.lock_state().clocks_ahead.insert(id.to_owned(), ahead);
    }

    /// How far the clock of a computer is ahead of this one's, as far as it told.
    pub(crate) fn clock_ahead_ms(&self, id: &str) -> i64 {
        self.lock_state().clocks_ahead.get(id).copied().unwrap_or_default()
    }

    fn note_event_loop_stall(&self, id: &str, stall: Option<PeerHostEventLoopStall>) {
        let mut state = self.lock_state();
        let clock_ahead_ms = state.clocks_ahead.get(id).copied().unwrap_or_default();
        let stall = stall.map(|stall| PeerHostEventLoopStall { clock_ahead_ms, ..stall });
        match stall {
            Some(stall) => state.event_loop_stalls.insert(id.to_owned(), stall),
            None => state.event_loop_stalls.remove(id),
        };
    }

    /// `requestGrants`: one `POST /device/capabilities`; the host answers with every grant this device
    /// now holds, and with its latest pause if it had one.
    pub(super) async fn request_grants(
        &self,
        host: &StoredPeerHost,
        client: &Arc<dyn PeerClient>,
        accepts: Vec<String>,
        features: &[String],
        signal: CancellationToken,
        current: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Result<(), PeerRegistryError> {
        let mut body = Object::new();
        body.insert("accepts".to_owned(), Value::Array(accepts.into_iter().map(Value::from).collect()));
        match client
            .json(PeerRequest {
                method: Some("POST".to_owned()),
                path: "/device/capabilities".to_owned(),
                credential: Some(host.credential.clone()),
                signal: Some(signal),
                body: Some(Value::Object(body)),
                ..Default::default()
            })
            .await
        {
            Ok(raw) => {
                if let Ok(upgraded) = peer_record(&raw)
                    && let Ok(caps) = peer_strings(upgraded.get("capabilities"), PEER_MAX_CAPABILITIES)
                    && current()
                {
                    let stall = parse_event_loop_stall(upgraded.get("lastEventLoopStall"));
                    self.note_event_loop_stall(&host.id, stall);
                    let _ignored = self.refresh_grants(&host.id, caps, features.to_vec(), current).await;
                }
                Ok(())
            }
            Err(err) => {
                let answered = err.code == PeerTransportErrorCode::RequestFailed && err.status.unwrap_or(500) < 500;
                if !answered {
                    self.lock_state().negotiated.remove(&host.id);
                }
                if err.code == PeerTransportErrorCode::AuthenticationRequired {
                    self.lock_state().clear_verification(&host.id);
                    return Err(PeerRegistryError::Transport(err));
                }
                Ok(())
            }
        }
    }
}

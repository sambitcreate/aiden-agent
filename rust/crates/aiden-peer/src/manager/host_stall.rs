//! The question whether a computer that is back had stopped answering on its own side.

use tokio_util::sync::CancellationToken;

use super::{ManagerInner, PEER_HOST_STATE_CHANNEL};
use crate::event_loop_stall::parse_event_loop_stall;
use crate::registry::{PeerRegistryRequestOptions, PeerRegistryResponse};
use crate::transport::PeerRequest;
use crate::types::PeerHostEventLoopStall;

/// How long the question may take.
const HOST_STALL_TIMEOUT_MS: u64 = 3_000;

impl ManagerInner {
    /// `refreshHostStall`: after a lost connection, asks the computer whether its own app had stopped
    /// answering. It is asked here and not only for its grants, which are asked for once.
    pub(super) async fn refresh_host_stall(&self, host_id: &str, generation: u64, signal: CancellationToken) {
        let request = PeerRequest {
            path: "/health?detail=host".to_owned(),
            timeout_ms: Some(HOST_STALL_TIMEOUT_MS),
            signal: Some(signal),
            ..Default::default()
        };
        // An explanation is optional: no failure here touches the connection.
        let Ok(PeerRegistryResponse::Json(health)) =
            self.registry.request(host_id, request, None, PeerRegistryRequestOptions::default()).await
        else {
            return;
        };
        let Some(health) = health.as_object() else { return };
        let clock_ahead_ms = self.registry.clock_ahead_ms(host_id);
        let stall = parse_event_loop_stall(health.get("lastEventLoopStall"))
            .map(|stall| PeerHostEventLoopStall { clock_ahead_ms, ..stall });
        let status = {
            let mut st = self.lock_state();
            let Some(sup) = st.supervisors.get_mut(host_id).filter(|sup| sup.generation == generation) else {
                return;
            };
            if sup.last_event_loop_stall == stall {
                return;
            }
            sup.last_event_loop_stall = stall;
            sup.status()
        };
        self.emit(PEER_HOST_STATE_CHANNEL, status);
    }
}

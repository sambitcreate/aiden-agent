//! `peerHostFreezeNotice` and `createHostFreezeNoticeTracker` (`renderer/lib/peer-connections.ts`):
//! why a paired computer stopped answering for a while, said once for each time it happened.

use std::collections::VecDeque;

use super::peer_connections::seconds_text;
use crate::pairing::parse_iso_ms;
use crate::types::{PeerHostEventLoopStall, PeerHostStatus, PeerHostView, PeerSupervisorState};

/// `PEER_HOST_FREEZE_NOTICE_MIN_MS`: a shorter pause is not worth a word.
pub const PEER_HOST_FREEZE_NOTICE_MIN_MS: f64 = 5_000.0;
/// `PEER_HOST_FREEZE_NOTICE_WINDOW_MS`: an older one explains nothing about now.
pub const PEER_HOST_FREEZE_NOTICE_WINDOW_MS: i64 = 5 * 60 * 1_000;
/// `MAX_SEEN_HOST_FREEZE_KEYS`.
const MAX_SEEN_HOST_FREEZE_KEYS: usize = 128;

/// `PeerHostFreezeNotice`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerHostFreezeNotice {
    /// One pause of one computer: `<hostId>:<detectedAt>`.
    pub key: String,
    pub host_id: String,
    pub title: String,
    pub description: String,
}

/// Tenths below ten seconds, whole seconds from there on.
fn duration_text(ms: f64) -> String {
    let tenths = (ms / 100.0).round() / 10.0;
    if tenths >= 10.0 {
        return seconds_text(ms as i64);
    }
    format!("{} seconds", aiden_json::js_number_to_string(tenths))
}

/// `peerHostFreezeNotice`.
pub fn peer_host_freeze_notice(
    host: &PeerHostView,
    stall: Option<&PeerHostEventLoopStall>,
    now_ms: i64,
) -> Option<PeerHostFreezeNotice> {
    let stall = stall.filter(|stall| stall.duration_ms >= PEER_HOST_FREEZE_NOTICE_MIN_MS)?;
    let detected_at = parse_iso_ms(&stall.detected_at)?;
    // Both times on that computer's clock. Main compares its time with ours.
    let now_ms = now_ms.saturating_add(stall.clock_ahead_ms);
    if now_ms.saturating_sub(detected_at) > PEER_HOST_FREEZE_NOTICE_WINDOW_MS {
        return None;
    }
    let cause = match stall.load_average.filter(|load| *load > stall.cpu_count as f64) {
        Some(load) => format!(
            "the host CPU was overloaded (load {} across {} {})",
            aiden_json::js_to_fixed(load, 1),
            stall.cpu_count,
            if stall.cpu_count == 1 { "core" } else { "cores" }
        ),
        None => "the Aiden main process was busy".to_owned(),
    };
    Some(PeerHostFreezeNotice {
        key: format!("{}:{}", host.id, stall.detected_at),
        host_id: host.id.clone(),
        title: format!("{} briefly froze", host.name),
        description: format!(
            "{} was unresponsive for {} because {cause}.",
            host.name,
            duration_text(stall.duration_ms)
        ),
    })
}

/// `createHostFreezeNoticeTracker`: which pauses were already said.
#[derive(Debug, Default)]
pub struct HostFreezeNoticeTracker {
    seen: VecDeque<String>,
}

impl HostFreezeNoticeTracker {
    /// `collect`: the pauses of connected computers that were not said yet. Each is returned once.
    pub fn collect(
        &mut self,
        hosts: &[PeerHostView],
        statuses: &[PeerHostStatus],
        now_ms: i64,
    ) -> Vec<PeerHostFreezeNotice> {
        let mut notices = Vec::new();
        for status in statuses {
            if !matches!(status.state, PeerSupervisorState::Connected { .. }) {
                continue;
            }
            let Some(host) = hosts.iter().find(|host| host.id == status.host_id) else { continue };
            let Some(notice) = peer_host_freeze_notice(host, status.last_event_loop_stall.as_ref(), now_ms) else {
                continue;
            };
            if self.seen.contains(&notice.key) {
                continue;
            }
            if self.seen.len() >= MAX_SEEN_HOST_FREEZE_KEYS {
                self.seen.pop_front();
            }
            self.seen.push_back(notice.key.clone());
            notices.push(notice);
        }
        notices
    }
}

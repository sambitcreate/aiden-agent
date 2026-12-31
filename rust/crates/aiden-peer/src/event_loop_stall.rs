//! `parseAidenRemoteEventLoopStall` (`main/services/remote-protocol/server-pairing.ts`): the pause a
//! paired computer reports about its own app, in the answers of `POST /device/capabilities` and
//! `GET /health?detail=host`. This app reads such reports and makes none about itself.

use aiden_json::Value;

use crate::pairing::parse_iso_ms;
use crate::types::PeerHostEventLoopStall;

fn positive(value: &Value) -> Option<f64> {
    value.as_f64().filter(|number| number.is_finite() && *number > 0.0)
}

/// The report, or `None` when there is none or any part of it is malformed.
pub fn parse_event_loop_stall(value: Option<&Value>) -> Option<PeerHostEventLoopStall> {
    let record = value?.as_object()?;
    let detected_at = record.get("detectedAt")?.as_str()?;
    if detected_at.len() > 64 {
        return None;
    }
    parse_iso_ms(detected_at)?;
    let duration_ms = positive(record.get("durationMs")?)?;
    let cpu_count = positive(record.get("cpuCount")?).filter(|count| count.fract() == 0.0)?;
    let load_average = match record.get("loadAverage") {
        Some(load) => Some(positive(load)?),
        None => None,
    };
    Some(PeerHostEventLoopStall {
        detected_at: detected_at.to_owned(),
        duration_ms: (duration_ms + 0.5).floor(),
        load_average,
        cpu_count: cpu_count as u64,
        clock_ahead_ms: 0,
    })
}

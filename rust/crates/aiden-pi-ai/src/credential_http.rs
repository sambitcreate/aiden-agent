//! The small requests that turn a stored sign-in into something that signs or authorizes a model
//! request: AWS and Google Cloud exchange theirs for a short-lived one first.

use std::time::Duration;

use aiden_json::Value;

/// These answers are a few kilobytes.
const MAX_REPLY_BYTES: usize = 256 * 1024;

/// A request without a body has `None` for it.
pub struct CredentialRequest<'a> {
    pub method: &'a str,
    pub url: &'a str,
    pub headers: &'a [(String, String)],
    pub body: Option<&'a str>,
    pub timeout: Duration,
}

/// The status and the text of the answer.
#[derive(Debug)]
pub struct CredentialReply {
    pub status: u16,
    pub body: String,
}

impl CredentialReply {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    /// The answer as JSON.
    pub fn json(&self) -> Option<Value> {
        aiden_json::parse(&self.body).ok()
    }

    /// Why the service refused, in its words: `fields` are the names it can have for them.
    pub fn refusal(&self, fields: &[&str]) -> String {
        let said = self.json().and_then(|body| {
            fields.iter().find_map(|field| body.get(field).and_then(Value::as_str).map(str::to_owned))
        });
        said.unwrap_or_else(|| format!("the server answered with status {}", self.status))
    }
}

/// Sends `request`. No redirect is followed: these requests carry secrets.
pub fn send(request: &CredentialRequest<'_>) -> Result<CredentialReply, String> {
    let agent: ureq::Agent = aiden_net_trust::agent_config_for(request.url)
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_global(Some(request.timeout))
        .build()
        .into();
    let mut builder = ureq::http::Request::builder().method(request.method).uri(request.url);
    for (name, value) in request.headers {
        builder = builder.header(name.as_str(), value.as_str());
    }
    let response = match request.body {
        None => agent.run(builder.body(()).map_err(|error| error.to_string())?),
        Some(body) => agent.run(builder.body(body.to_owned()).map_err(|error| error.to_string())?),
    };
    let mut response = response.map_err(|error| error.to_string())?;
    let bytes =
        aiden_net_trust::read_bounded_body(response.body_mut(), MAX_REPLY_BYTES).map_err(|error| error.to_string())?;
    Ok(CredentialReply { status: response.status().as_u16(), body: String::from_utf8_lossy(&bytes).into_owned() })
}

/// The milliseconds of a date as services write it.
pub fn date_ms(text: &str) -> Option<f64> {
    let text = text.strip_suffix("UTC").map_or_else(|| text.to_owned(), |date| format!("{}Z", date.trim_end()));
    let format = &time::format_description::well_known::Rfc3339;
    let date = time::OffsetDateTime::parse(&text, format).ok()?;
    Some((date.unix_timestamp_nanos() / 1_000_000) as f64)
}

/// `new Date(ms).toISOString()`.
pub fn iso_date(ms: f64) -> String {
    let at = utc(ms);
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        at.year(),
        u8::from(at.month()),
        at.day(),
        at.hour(),
        at.minute(),
        at.second(),
        at.millisecond()
    )
}

/// The time `ms` after 1970; 1970 for one that no calendar has.
pub fn utc(ms: f64) -> time::OffsetDateTime {
    time::OffsetDateTime::from_unix_timestamp_nanos(ms as i128 * 1_000_000).unwrap_or(time::OffsetDateTime::UNIX_EPOCH)
}

/// `encodeURIComponent`, and the five characters it leaves alone encoded too.
pub fn encode_uri(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Lowercase hexadecimal.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_read_and_written_as_the_aws_cli_does() {
        assert_eq!(iso_date(1_767_225_600_123.0), "2026-01-01T00:00:00.123Z");
        assert_eq!(date_ms("2026-01-01T00:00:00Z"), Some(1_767_225_600_000.0));
        assert_eq!(date_ms("2026-01-01T00:00:00UTC"), Some(1_767_225_600_000.0));
        assert_eq!(date_ms("2026-01-01T01:00:00.500+01:00"), Some(1_767_225_600_500.0));
        assert_eq!(date_ms("soon"), None);
    }
}

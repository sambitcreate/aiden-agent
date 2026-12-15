//! Small support pieces `validate.ts` / `coverage.ts` need from `main/services/bot-rules/`.
//!
//! The full rules word tables are ported by another module (`crate::rules::words`); plans
//! only need the payment-host table and a minimal http(s) URL host parser for site coverage.

/// Hosts that take payments (`PAYMENT_HOSTS`): a form posting to one moves money.
pub const PAYMENT_HOSTS: [&str; 27] = [
    "stripe.com",
    "stripe.network",
    "paypal.com",
    "braintreegateway.com",
    "braintree-api.com",
    "adyen.com",
    "adyenpayments.com",
    "squareup.com",
    "square.link",
    "checkout.com",
    "authorize.net",
    "klarna.com",
    "afterpay.com",
    "affirm.com",
    "pay.google.com",
    "razorpay.com",
    "mollie.com",
    "worldpay.com",
    "2checkout.com",
    "paddle.com",
    "payu.com",
    "paystack.co",
    "flutterwave.com",
    "sumup.com",
    "shopifypay.com",
    "pay.shopify.com",
    "checkout.shopify.com",
];

/// Whether `host` is one of `hosts` or a subdomain of one.
fn host_in(host: &str, hosts: &[&str]) -> bool {
    let normalized = host.trim().to_lowercase();
    let normalized = normalized.strip_suffix('.').unwrap_or(&normalized);
    if normalized.is_empty() {
        return false;
    }
    hosts.iter().any(|candidate| normalized == *candidate || normalized.ends_with(&format!(".{candidate}")))
}

/// `isPaymentHost`.
pub fn is_payment_host(host: &str) -> bool {
    host_in(host, &PAYMENT_HOSTS)
}

/// A parsed http(s) site: the lowercased/punycoded hostname, plus whether it had credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedSite {
    /// Hostname, lowercased and IDNA ASCII.
    pub hostname: String,
    /// The scheme was http or https.
    pub http: bool,
    /// A user name or password was present.
    pub has_credentials: bool,
}

/// Parse a site the way `validate.ts` does: `new URL(site.includes("://") ? site : "https://"+site)`.
///
/// Only the hostname, scheme and credentials are needed. Invalid or non-http(s) URLs return
/// `None`; a syntactically usable but empty host returns `None` too.
pub fn parse_site_host(site: &str) -> Option<ParsedSite> {
    let (scheme, rest) = match site.split_once("://") {
        Some((scheme, rest)) => (scheme.to_ascii_lowercase(), rest),
        None => ("https".to_owned(), site),
    };
    if scheme != "http" && scheme != "https" {
        return None;
    }
    // The authority ends at the first /, ? or #.
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    let (credentials, host_port) = match authority.rsplit_once('@') {
        Some((credentials, host_port)) => (Some(credentials), host_port),
        None => (None, authority),
    };
    let has_credentials = credentials.is_some_and(|value| !value.is_empty());
    if host_port.is_empty() {
        return None;
    }
    let host = if let Some(without_bracket) = host_port.strip_prefix('[') {
        // IPv6 literals cannot be site hosts; refuse before looking for a port.
        let _ = without_bracket;
        return None;
    } else {
        match host_port.rsplit_once(':') {
            Some((host, port)) if !port.is_empty() && port.bytes().all(|b| b.is_ascii_digit()) => host,
            Some(_) => return None,
            None => host_port,
        }
    };
    if host.is_empty() {
        return None;
    }
    let hostname = idna_host(host)?;
    Some(ParsedSite { hostname, http: true, has_credentials })
}

/// Lowercase and IDNA-encode a hostname (only non-ASCII labels are punycoded).
pub fn idna_host(host: &str) -> Option<String> {
    let mut labels = Vec::new();
    for label in host.split('.') {
        if label.is_empty() {
            labels.push(String::new());
            continue;
        }
        if label.is_ascii() {
            labels.push(label.to_ascii_lowercase());
            continue;
        }
        let encoded = punycode_encode(label)?;
        labels.push(format!("xn--{encoded}"));
    }
    Some(labels.join("."))
}

/// RFC 3492 punycode encoding of one non-ASCII label.
fn punycode_encode(label: &str) -> Option<String> {
    const BASE: u32 = 36;
    const TMIN: u32 = 1;
    const TMAX: u32 = 26;
    const SKEW: u32 = 38;
    const DAMP: u32 = 700;
    const INITIAL_BIAS: u32 = 72;
    const INITIAL_N: u32 = 128;
    let input: Vec<char> = label.chars().collect();
    if input.iter().all(|c| c.is_ascii()) {
        return None;
    }
    let mut output = String::new();
    for ch in &input {
        if ch.is_ascii() {
            output.push(*ch);
        }
    }
    let basic = output.chars().count() as u32;
    let mut handled = basic;
    if basic > 0 {
        output.push('-');
    }
    let mut n = INITIAL_N;
    let mut delta: u32 = 0;
    let mut bias = INITIAL_BIAS;
    while (handled as usize) < input.len() {
        let next = input.iter().map(|c| *c as u32).filter(|code| *code >= n).min()?;
        delta = delta.checked_add((next - n).checked_mul(handled + 1)?)?;
        n = next;
        for ch in &input {
            let code = *ch as u32;
            if code < n {
                delta = delta.checked_add(1)?;
            }
            if code != n {
                continue;
            }
            let mut q = delta;
            let mut k = BASE;
            loop {
                let t = if k <= bias {
                    TMIN
                } else if k >= bias + TMAX {
                    TMAX
                } else {
                    k - bias
                };
                if q < t {
                    break;
                }
                let digit = t + (q - t) % (BASE - t);
                output.push(punycode_digit(digit));
                q = (q - t) / (BASE - t);
                k += BASE;
            }
            output.push(punycode_digit(q));
            bias = adapt(delta, handled + 1, handled == basic, DAMP, SKEW, BASE, TMIN, TMAX);
            delta = 0;
            handled += 1;
        }
        delta = delta.checked_add(1)?;
        n = n.checked_add(1)?;
    }
    Some(output)
}

fn punycode_digit(value: u32) -> char {
    if value < 26 { char::from(b'a' + value as u8) } else { char::from(b'0' + (value - 26) as u8) }
}

#[allow(clippy::too_many_arguments, reason = "RFC 3492 adapt() has fixed parameters")]
fn adapt(delta: u32, points: u32, first: bool, damp: u32, skew: u32, base: u32, tmin: u32, tmax: u32) -> u32 {
    let mut delta = if first { delta / damp } else { delta / 2 };
    delta += delta / points;
    let mut k = 0;
    while delta > ((base - tmin) * tmax) / 2 {
        delta /= base - tmin;
        k += base;
    }
    k + (((base - tmin + 1) * delta) / (delta + skew))
}

/// Plain SHA-256 hex of `text` (`createHash("sha256").update(text).digest("hex")`).
pub fn sha256_hex(text: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(text.as_bytes());
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// JS `JSON.stringify(value)` for a dynamic value.
pub fn json_stringify(value: &serde_json::Value) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

/// Canonical JSON: object keys sorted, `undefined` members omitted (arrays keep order).
pub fn canonical_json(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::Null => "null".to_owned(),
        serde_json::Value::Bool(value) => value.to_string(),
        serde_json::Value::Number(number) => number.to_string(),
        serde_json::Value::String(text) => serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned()),
        serde_json::Value::Array(items) => {
            let parts: Vec<String> = items.iter().map(canonical_json).collect();
            format!("[{}]", parts.join(","))
        }
        serde_json::Value::Object(object) => {
            let mut keys: Vec<&String> = object.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|field| {
                    let quoted = serde_json::to_string(field).unwrap_or_else(|_| "\"\"".to_owned());
                    format!("{quoted}:{}", canonical_json(&object[field.as_str()]))
                })
                .collect();
            format!("{{{}}}", parts.join(","))
        }
    }
}

//! What Amazon Bedrock needs of the AWS SDK for JavaScript (`@aws-sdk/client-bedrock-runtime`
//! 3.1126.0 and its credential providers): signed requests, the binary event stream, and the
//! credentials of a profile, a single sign-on or the machine.

pub mod credentials;
pub mod event_stream;
mod login;
pub mod profiles;
pub mod sigv4;
mod sso;

/// The domain of a region's services (`partitions.json`).
pub fn dns_suffix(region: &str) -> &'static str {
    match region {
        region if region.starts_with("cn-") => "amazonaws.com.cn",
        region if region.starts_with("us-iso-") => "c2s.ic.gov",
        region if region.starts_with("us-isob-") => "sc2s.sgov.gov",
        region if region.starts_with("us-isof-") => "csp.hci.ic.gov",
        region if region.starts_with("eu-isoe-") => "cloud.adc-e.uk",
        region if region.starts_with("eusc-") => "amazonaws.eu",
        _ => "amazonaws.com",
    }
}

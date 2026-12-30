//! What signs a request: the default credential chain of the AWS SDK
//! (`@aws-sdk/credential-provider-node` and the providers it asks).
//!
//! The chain asks the environment, the profile, a web identity and the machine in turn, and goes on
//! while one has nothing. Nothing is kept between requests: Pi makes a new client for each.

use std::time::Duration;

use aiden_core::spawn_lock::SpawnLocked as _;
use aiden_json::Value;
use aiden_shared::redaction::register_secret_values;

use super::profiles::{Profiles, Section, home, profile_name};
use super::sigv4::{Scope, Unsigned, sign};
use super::{dns_suffix, login, sso};
use crate::credential_http::{CredentialReply, CredentialRequest, date_ms, encode_uri, send};
use crate::provider_env::ProviderEnv;

/// How long a service of AWS may take.
pub(super) const SERVICE_TIMEOUT: Duration = Duration::from_secs(30);
/// How long the machine's own service may take. Most computers have none.
const MACHINE_TIMEOUT: Duration = Duration::from_secs(1);
const NOTHING_FOUND: &str = "Could not load credentials from any providers";

/// Keys of AWS. `Debug` leaves them out.
#[derive(Clone, PartialEq, Eq)]
pub struct Credentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials").finish_non_exhaustive()
    }
}

impl Credentials {
    /// Keys to sign with. No error text shows them from here on.
    pub fn new(access_key_id: &str, secret_access_key: &str, session_token: Option<&str>) -> Self {
        let session_token = session_token.filter(|token| !token.is_empty());
        register_secret_values("aws", [Some(secret_access_key), session_token].into_iter().flatten());
        Self {
            access_key_id: access_key_id.to_owned(),
            secret_access_key: secret_access_key.to_owned(),
            session_token: session_token.map(str::to_owned),
        }
    }

    /// The members `names` of `value`: the id, the key and the session.
    pub(super) fn from_json(value: &Value, names: [&str; 3]) -> Option<Self> {
        let text = |name: &str| value.get(name).and_then(Value::as_str).filter(|text| !text.is_empty());
        Some(Self::new(text(names[0])?, text(names[1])?, text(names[2])))
    }
}

/// Why one link of the chain has no credentials.
#[derive(Debug)]
pub(super) struct Failure {
    pub message: String,
    /// `tryNextLink`: another link may have them.
    pub next: bool,
}

impl Failure {
    pub fn next(message: impl Into<String>) -> Self {
        Self { message: message.into(), next: true }
    }

    pub fn last(message: impl Into<String>) -> Self {
        Self { message: message.into(), next: false }
    }
}

pub(super) type Found = Result<Credentials, Failure>;

/// `getConfiguredBedrockCredentials(env)`: both keys, or none.
pub fn environment_keys(env: &ProviderEnv) -> Option<Credentials> {
    let (id, secret) = (env.get("AWS_ACCESS_KEY_ID")?, env.get("AWS_SECRET_ACCESS_KEY")?);
    Some(Credentials::new(id, secret, env.get("AWS_SESSION_TOKEN")))
}

/// Who asks for credentials.
pub(super) struct Chain<'a> {
    pub env: &'a ProviderEnv,
    /// The region of the client that needs them.
    pub region: &'a str,
    pub now_ms: f64,
    pub profiles: Profiles,
}

/// `defaultProvider({ profile })`. `region` is the one of the request to sign.
pub fn resolve(env: &ProviderEnv, region: &str, now_ms: f64) -> Result<Credentials, String> {
    let chain = Chain { env, region, now_ms, profiles: Profiles::load(env) };
    let chosen = env.get("AWS_PROFILE").is_some();
    let mut reason = None;
    if !chosen && let Some(keys) = environment_keys(env) {
        return Ok(keys);
    }
    let links: [&dyn Fn() -> Found; 3] =
        [&|| chain.profile(profile_name(env), &mut Vec::new(), false), &|| chain.token_file(), &|| chain.machine()];
    for link in links {
        match link() {
            Ok(credentials) => return Ok(credentials),
            Err(failure) if !failure.next => return Err(failure.message),
            // The SDK drops it. With a profile chosen it is what the person has to repair.
            Err(failure) => reason = reason.or(chosen.then_some(failure.message)),
        }
    }
    Err(reason.map_or_else(|| NOTHING_FOUND.to_owned(), |reason| format!("{NOTHING_FOUND}: {reason}")))
}

fn text<'s>(section: &'s Section, name: &str) -> Option<&'s str> {
    section.get(name).map(String::as_str)
}

fn static_keys(section: &Section) -> Option<Credentials> {
    let (id, secret) = (text(section, "aws_access_key_id")?, text(section, "aws_secret_access_key")?);
    Some(Credentials::new(id, secret, text(section, "aws_session_token")))
}

/// A profile that names where its keys are, and no role to take with them.
fn only_names_a_source(section: &Section) -> bool {
    !section.contains_key("role_arn") && section.contains_key("credential_source")
}

impl Chain<'_> {
    /// `resolveProfileData`. `visited` are the profiles that led here.
    fn profile(&self, name: &str, visited: &mut Vec<String>, source_only: bool) -> Found {
        let empty = Section::new();
        let section = self.profiles.get(name).unwrap_or(&empty);
        if !visited.is_empty()
            && let Some(keys) = static_keys(section)
        {
            return Ok(keys);
        }
        let one_source = section.contains_key("source_profile") != section.contains_key("credential_source");
        if source_only || (section.contains_key("role_arn") && one_source) {
            return self.assume_role(name, section, visited);
        }
        if let Some(keys) = static_keys(section) {
            return Ok(keys);
        }
        if let (Some(file), Some(role)) = (text(section, "web_identity_token_file"), text(section, "role_arn")) {
            return self.web_identity(file, role, text(section, "role_session_name"));
        }
        if let Some(command) = text(section, "credential_process") {
            return self.process(name, command);
        }
        if section.keys().any(|key| {
            matches!(key.as_str(), "sso_start_url" | "sso_account_id" | "sso_session" | "sso_region" | "sso_role_name")
        }) {
            return sso::credentials(self, name, section);
        }
        if let Some(session) = text(section, "login_session") {
            return login::credentials(self, session, text(section, "region").unwrap_or(self.region));
        }
        Err(Failure::next(format!(
            "Could not resolve credentials using profile: [{name}] in configuration/credentials file(s)."
        )))
    }

    /// `resolveAssumeRoleCredentials`.
    fn assume_role(&self, name: &str, section: &Section, visited: &mut Vec<String>) -> Found {
        let source = match text(section, "source_profile") {
            Some(source) if visited.iter().any(|seen| seen == source) => {
                return Err(Failure::next(format!(
                    "Detected a cycle attempting to resolve credentials for profile {}. Profiles visited: {}",
                    profile_name(self.env),
                    visited.join(", ")
                )));
            }
            Some(source) => {
                visited.push(source.to_owned());
                let source_only = self.profiles.get(source).is_some_and(only_names_a_source);
                self.profile(source, visited, source_only)?
            }
            None => self.credential_source(name, text(section, "credential_source").unwrap_or_default())?,
        };
        let Some(role) = text(section, "role_arn") else { return Ok(source) };
        if section.contains_key("mfa_serial") {
            return Err(Failure::last(format!(
                "Profile {name} requires multi-factor authentication, but no MFA code callback was provided."
            )));
        }
        let session =
            text(section, "role_session_name").map_or_else(|| format!("aws-sdk-js-{}", self.now_ms), str::to_owned);
        let mut form = vec![
            ("Action", "AssumeRole".to_owned()),
            ("RoleArn", role.to_owned()),
            ("RoleSessionName", session),
            ("DurationSeconds", text(section, "duration_seconds").unwrap_or("3600").to_owned()),
        ];
        form.extend(text(section, "external_id").map(|id| ("ExternalId", id.to_owned())));
        self.token_service(text(section, "region").unwrap_or(self.region), &form, Some(&source))
    }

    /// `resolveCredentialSource`.
    fn credential_source(&self, name: &str, source: &str) -> Found {
        match source {
            "EcsContainer" => self.container(),
            "Ec2InstanceMetadata" => self.instance(),
            "Environment" => environment_keys(self.env)
                .ok_or_else(|| Failure::next("Unable to find environment variable credentials.")),
            other => Err(Failure::next(format!(
                "Unsupported credential source in profile {name}. Got {other}, expected EcsContainer or \
                 Ec2InstanceMetadata or Environment."
            ))),
        }
    }

    /// `fromTokenFile` with the environment.
    fn token_file(&self) -> Found {
        let of = |name: &str| self.env.from_environment(name);
        let (Some(file), Some(role)) = (of("AWS_WEB_IDENTITY_TOKEN_FILE"), of("AWS_ROLE_ARN")) else {
            return Err(Failure::next("Web identity configuration not specified"));
        };
        self.web_identity(file, role, of("AWS_ROLE_SESSION_NAME"))
    }

    /// `fromWebToken` with the token in `file`.
    fn web_identity(&self, file: &str, role: &str, session: Option<&str>) -> Found {
        let token =
            std::fs::read_to_string(file).map_err(|error| Failure::last(format!("Could not read {file}: {error}")))?;
        register_secret_values("aws", [token.trim()]);
        let session = session.map_or_else(|| format!("aws-sdk-js-session-{}", self.now_ms), str::to_owned);
        let form = [
            ("Action", "AssumeRoleWithWebIdentity".to_owned()),
            ("RoleArn", role.to_owned()),
            ("RoleSessionName", session),
            ("WebIdentityToken", token),
        ];
        self.token_service(self.region, &form, None)
    }

    /// The address of one of AWS's own services, or the one the environment names for it.
    pub fn service(&self, variable: &str, host: String) -> String {
        let named = self.env.from_environment(variable).map(|url| url.trim_end_matches('/').to_owned());
        named.unwrap_or_else(|| format!("https://{host}"))
    }

    /// A request to the Security Token Service (its query protocol), signed when `signer` is there.
    fn token_service(&self, region: &str, form: &[(&str, String)], signer: Option<&Credentials>) -> Found {
        let base = self.service("AWS_ENDPOINT_URL_STS", format!("sts.{region}.{}", dns_suffix(region)));
        let body: String = [("Version", "2011-06-15".to_owned())]
            .iter()
            .chain(form)
            .map(|(name, value)| format!("{name}={}", encode_uri(value)))
            .collect::<Vec<_>>()
            .join("&");
        let mut headers = vec![("content-type".to_owned(), "application/x-www-form-urlencoded".to_owned())];
        if let Some(signer) = signer {
            let host = base.split_once("://").map_or(base.as_str(), |(_, host)| host);
            let request = Unsigned { method: "POST", host, path: "/", headers: &headers, body: &body };
            let signature = sign(&request, signer, &Scope { region, service: "sts", now_ms: self.now_ms });
            headers.extend(signature);
        }
        let url = format!("{base}/");
        let reply = send(&CredentialRequest {
            method: "POST",
            url: &url,
            headers: &headers,
            body: Some(&body),
            timeout: SERVICE_TIMEOUT,
        })
        .map_err(Failure::last)?;
        let part = |name: &str| xml_text(&reply.body, name);
        if !reply.ok() {
            let refused = format!("the server answered with status {}", reply.status);
            return Err(Failure::last(part("Message").unwrap_or(refused)));
        }
        let keys = (part("AccessKeyId"), part("SecretAccessKey"));
        let (Some(id), Some(secret)) = keys else {
            let role = form.iter().find(|(name, _)| *name == "RoleArn").map_or("", |(_, role)| role);
            return Err(Failure::last(format!("Invalid response from STS.assumeRole call with role {role}")));
        };
        Ok(Credentials::new(&id, &secret, part("SessionToken").as_deref()))
    }

    /// `fromProcess`: a program of the person's that prints credentials.
    fn process(&self, name: &str, command: &str) -> Found {
        let mut shell = if cfg!(windows) {
            let mut shell = std::process::Command::new("cmd");
            shell.args(["/d", "/s", "/c", command]);
            shell
        } else {
            let mut shell = std::process::Command::new("/bin/sh");
            shell.args(["-c", command]);
            shell
        };
        let output = shell.output_locked().map_err(|error| Failure::next(error.to_string()))?;
        if !output.status.success() {
            let said = String::from_utf8_lossy(&output.stderr);
            return Err(Failure::next(format!("Command failed: {command}\n{}", said.trim())));
        }
        let data = aiden_json::parse(String::from_utf8_lossy(&output.stdout).trim())
            .map_err(|_| Failure::next(format!("Profile {name} credential_process returned invalid JSON.")))?;
        if data.get("Version").and_then(Value::as_f64) != Some(1.0) {
            return Err(Failure::next(format!("Profile {name} credential_process did not return Version 1.")));
        }
        let expires = data.get("Expiration").and_then(Value::as_str).and_then(date_ms);
        if expires.is_some_and(|expires| expires < self.now_ms) {
            return Err(Failure::next(format!("Profile {name} credential_process returned expired credentials.")));
        }
        Credentials::from_json(&data, ["AccessKeyId", "SecretAccessKey", "SessionToken"])
            .ok_or_else(|| Failure::next(format!("Profile {name} credential_process returned invalid credentials.")))
    }

    /// `remoteProvider`: a container's credentials, else the ones of a machine at Amazon.
    fn machine(&self) -> Found {
        let of = |name: &str| self.env.from_environment(name);
        let in_container =
            of("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI").or(of("AWS_CONTAINER_CREDENTIALS_FULL_URI")).is_some();
        if in_container {
            return self.container();
        }
        if of("AWS_EC2_METADATA_DISABLED").is_some_and(|value| value != "false") {
            return Err(Failure::next("EC2 Instance Metadata Service access disabled"));
        }
        self.instance()
    }

    /// `fromHttp`.
    fn container(&self) -> Found {
        let of = |name: &str| self.env.from_environment(name);
        let url = match (of("AWS_CONTAINER_CREDENTIALS_RELATIVE_URI"), of("AWS_CONTAINER_CREDENTIALS_FULL_URI")) {
            (Some(path), _) => format!("http://169.254.170.2{path}"),
            (None, Some(url)) => url.to_owned(),
            (None, None) => return Err(Failure::next("No HTTP credential provider host provided.")),
        };
        if !may_ask(&url) {
            return Err(Failure::next(
                "URL not accepted. It must either be HTTPS or a loopback, ECS or EKS container address.",
            ));
        }
        let token = match of("AWS_CONTAINER_AUTHORIZATION_TOKEN_FILE") {
            Some(file) => Some(
                std::fs::read_to_string(file)
                    .map_err(|error| Failure::last(format!("Could not read {file}: {error}")))?,
            ),
            None => of("AWS_CONTAINER_AUTHORIZATION_TOKEN").map(str::to_owned),
        };
        register_secret_values("aws", token.iter());
        let headers: Vec<_> = token.map(|token| ("authorization".to_owned(), token)).into_iter().collect();
        self.ask_machine("GET", &url, &headers).and_then(|reply| machine_keys(&reply))
    }

    /// `fromInstanceMetadata`.
    fn instance(&self) -> Found {
        let base = self.env.from_environment("AWS_EC2_METADATA_SERVICE_ENDPOINT").unwrap_or("http://169.254.169.254");
        let base = base.trim_end_matches('/');
        let lifetime = [("x-aws-ec2-metadata-token-ttl-seconds".to_owned(), "21600".to_owned())];
        let token = self.ask_machine("PUT", &format!("{base}/latest/api/token"), &lifetime)?;
        // An older service has no tokens.
        let headers: Vec<_> =
            if token.ok() { vec![("x-aws-ec2-metadata-token".to_owned(), token.body)] } else { Vec::new() };
        let list = format!("{base}/latest/meta-data/iam/security-credentials/");
        let role = self.ask_machine("GET", &list, &headers)?;
        if !role.ok() || role.body.trim().is_empty() {
            return Err(Failure::next("This machine has no role with credentials."));
        }
        let url = format!("{list}{}", role.body.trim());
        self.ask_machine("GET", &url, &headers).and_then(|reply| machine_keys(&reply))
    }

    fn ask_machine(&self, method: &str, url: &str, headers: &[(String, String)]) -> Result<CredentialReply, Failure> {
        send(&CredentialRequest { method, url, headers, body: None, timeout: MACHINE_TIMEOUT }).map_err(Failure::next)
    }

    /// The folder of the AWS CLI.
    pub fn aws_folder(&self) -> std::path::PathBuf {
        home(self.env).join(".aws")
    }
}

/// What a container's or a machine's service answers.
fn machine_keys(reply: &CredentialReply) -> Found {
    if !reply.ok() {
        return Err(Failure::next(format!("Server responded with status: {}", reply.status)));
    }
    let keys = reply.json().and_then(|body| Credentials::from_json(&body, ["AccessKeyId", "SecretAccessKey", "Token"]));
    keys.ok_or_else(|| Failure::next("HTTP credential provider response not of the required format."))
}

/// `checkUrl`: only the machine itself is asked without encryption.
fn may_ask(url: &str) -> bool {
    let Ok(url) = url::Url::parse(url) else { return false };
    if url.scheme() == "https" {
        return true;
    }
    match url.host() {
        Some(url::Host::Domain(name)) => name == "localhost",
        Some(url::Host::Ipv4(address)) => address.is_loopback() || matches!(address.octets(), [169, 254, 170, 2 | 23]),
        Some(url::Host::Ipv6(address)) => {
            address.is_loopback() || address == std::net::Ipv6Addr::new(0xfd00, 0xec2, 0, 0, 0, 0, 0, 0x23)
        }
        None => false,
    }
}

/// The text of the first `<name>` in one of the token service's answers.
fn xml_text(xml: &str, name: &str) -> Option<String> {
    let (_, rest) = xml.split_once(&format!("<{name}>"))?;
    let (text, _) = rest.split_once(&format!("</{name}>"))?;
    let text = text.trim().replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'");
    Some(text.replace("&#39;", "'").replace("&amp;", "&"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_machine_itself_is_asked_without_encryption() {
        for url in [
            "https://example.test/x",
            "http://localhost:1/x",
            "http://127.9.0.1/x",
            "http://[::1]/x",
            "http://169.254.170.2/x",
            "http://169.254.170.23/x",
            "http://[fd00:ec2::23]/x",
        ] {
            assert!(may_ask(url), "{url}");
        }
        for url in ["http://example.test/x", "http://169.254.169.254/x", "http://10.0.0.1/", "nonsense"] {
            assert!(!may_ask(url), "{url}");
        }
    }

    #[test]
    fn keys_are_not_in_debug_text() {
        let shown = format!("{:?}", Credentials::new("AKIDSHOWN", "secret-shown-value", Some("session-shown-value")));
        assert!(!shown.contains("shown") && !shown.contains("SHOWN"), "{shown}");
    }
}

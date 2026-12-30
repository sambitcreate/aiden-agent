//! How a Bedrock request is signed: every way the AWS SDK's credential chain can find keys, against
//! one server on this computer that plays Bedrock and the services that hand out keys. No profile,
//! no key and no service of the person's is used: HOME is a temporary folder.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on malformed fixtures")]

use std::path::Path;
use std::sync::Arc;

use aiden_core::FakeClock;
use aiden_json::{Value, json};
use aiden_pi_ai::provider_env::ProviderEnv;
use aiden_pi_ai::transport::{Client, stream_simple};
use aiden_pi_ai::{AbortHandle, AssistantMessage, AssistantMessageEvent, Context, Model, SimpleStreamOptions};
use aiden_testkit::net::{FakeHttp, Request, Response};
use base64::Engine as _;
use p256::pkcs8::LineEnding;
use sha1::Digest as _;

const NOW: i64 = 1_767_225_600_000;

/// The answer that was recorded for `bedrock-text`.
fn answer() -> Vec<u8> {
    let text = aiden_testkit::repo_file("rust/parity/fixtures/provider-protocol/cloud-golden.json");
    let fixture = aiden_json::parse(&text).unwrap();
    let cases = fixture.get("cases").and_then(Value::as_array).unwrap();
    let case = cases.iter().find(|case| case.get("name").and_then(Value::as_str) == Some("bedrock-text")).unwrap();
    let chunks = case.get("response").and_then(|response| response.get("chunksBase64")).and_then(Value::as_array);
    let decode = |chunk: &Value| base64::engine::general_purpose::STANDARD.decode(chunk.as_str().unwrap()).unwrap();
    chunks.unwrap().iter().flat_map(decode).collect()
}

/// A person's home folder and the server that plays every service of AWS.
struct Aws {
    home: tempfile::TempDir,
    server: FakeHttp,
    env: Vec<(String, String)>,
}

impl Aws {
    /// `services` answers everything but the model request.
    fn new(services: impl Fn(&Request) -> Response + Send + Sync + 'static) -> Self {
        let body = answer();
        let server = FakeHttp::start(move |request| {
            if request.path.ends_with("/converse-stream") {
                return Response {
                    status: 200,
                    headers: Vec::new(),
                    chunks: vec![body.clone()],
                    ..Response::text(200, "")
                };
            }
            services(request)
        });
        let home = tempfile::tempdir().unwrap();
        let mut aws = Self { home, server, env: Vec::new() };
        for service in ["STS", "SSO", "SSO_OIDC", "SIGNIN"] {
            aws.set(&format!("AWS_ENDPOINT_URL_{service}"), &aws.server.url());
        }
        // Nothing may ask the network for the keys of a machine at Amazon.
        aws.set("AWS_EC2_METADATA_DISABLED", "true");
        aws
    }

    fn without_services() -> Self {
        Self::new(|request| Response::text(500, format!("not expected: {}", request.path)))
    }

    fn set(&mut self, name: &str, value: &str) {
        self.env.retain(|(known, _)| known != name);
        self.env.push((name.to_owned(), value.to_owned()));
    }

    fn write(&self, path: &str, text: &str) {
        let path = self.home.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn read(&self, path: &str) -> Value {
        aiden_json::parse(&std::fs::read_to_string(self.home.path().join(path)).unwrap()).unwrap()
    }

    /// One message to a model, with the profile a person chose at sign-in.
    fn ask(&self, stored_profile: Option<&str>) -> AssistantMessage {
        let stored = stored_profile.map(|profile| json!({ "AWS_PROFILE": profile, "AWS_REGION": "eu-west-1" }));
        let environment = |name: &str| {
            let home = || self.home.path().display().to_string();
            let own = self.env.iter().find(|(known, _)| known == name).map(|(_, value)| value.clone());
            if name == "HOME" { Some(home()) } else { own }
        };
        let env = ProviderEnv::of("amazon-bedrock", stored.as_ref().and_then(Value::as_object), &environment);
        let model = Model {
            id: "amazon.nova-2-lite-v1:0".to_owned(),
            api: "bedrock-converse-stream".to_owned(),
            provider: "amazon-bedrock".to_owned(),
            base_url: self.server.url(),
            ..Model::default()
        };
        let options = SimpleStreamOptions { env, ..SimpleStreamOptions::default() };
        let client = Client::new(Arc::new(FakeClock::new(NOW)));
        let mut events = stream_simple(&client, &model, &Context::default(), &options, AbortHandle::new()).unwrap();
        while let Some(event) = events.next_event() {
            match event {
                AssistantMessageEvent::Done { message, .. } | AssistantMessageEvent::Error { error: message, .. } => {
                    return message;
                }
                _ => {}
            }
        }
        panic!("the stream ended without a message");
    }

    /// The key id, the region and the service that signed the request to `path`.
    fn signed_by(&self, path: &str) -> String {
        let requests = self.server.requests();
        let request = requests.iter().rev().find(|request| request.path.ends_with(path)).expect("the request was sent");
        let authorization = request.header("authorization").expect("the request is signed");
        let scope = authorization.strip_prefix("AWS4-HMAC-SHA256 Credential=").expect("a signature").to_owned();
        scope.split_once("/aws4_request").unwrap().0.to_owned()
    }

    fn model_signed_by(&self) -> String {
        self.signed_by("/converse-stream")
    }

    fn sent(&self, path: &str) -> Vec<Request> {
        self.server.requests().into_iter().filter(|request| request.path.starts_with(path)).collect()
    }
}

fn worked(message: &AssistantMessage) {
    assert_eq!(message.error_message, None);
}

fn failed(message: &AssistantMessage, reason: &str) {
    let said = message.error_message.as_deref().unwrap_or("it worked");
    assert!(said.contains(reason), "{said:?} doesn't say {reason:?}");
}

const ROLE_ANSWER: &str = "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>AKIDROLE</AccessKeyId>\
    <SecretAccessKey>role-secret</SecretAccessKey><SessionToken>role&amp;session</SessionToken></Credentials>\
    </AssumeRoleResult></AssumeRoleResponse>";

#[test]
fn the_keys_of_the_environment_sign_a_request() {
    let mut aws = Aws::without_services();
    aws.set("AWS_ACCESS_KEY_ID", "AKIDENV");
    aws.set("AWS_SECRET_ACCESS_KEY", "env-secret");
    aws.set("AWS_SESSION_TOKEN", "env-session");
    aws.set("AWS_REGION", "eu-central-1");
    worked(&aws.ask(None));
    assert_eq!(aws.model_signed_by(), "AKIDENV/20260101/eu-central-1/bedrock");
    assert_eq!(aws.sent("/model")[0].header("x-amz-security-token"), Some("env-session"));
}

#[test]
fn the_profile_of_the_sign_in_wins_over_the_keys_of_the_environment() {
    let mut aws = Aws::without_services();
    aws.set("AWS_ACCESS_KEY_ID", "AKIDENV");
    aws.set("AWS_SECRET_ACCESS_KEY", "env-secret");
    aws.write(".aws/credentials", "[work]\naws_access_key_id = AKIDWORK\naws_secret_access_key = work-secret\n");
    worked(&aws.ask(Some("work")));
    assert_eq!(aws.model_signed_by(), "AKIDWORK/20260101/eu-west-1/bedrock");
    // A profile of the environment does not.
    aws.set("AWS_PROFILE", "work");
    aws.set("AWS_REGION", "eu-west-1");
    worked(&aws.ask(None));
    assert_eq!(aws.model_signed_by(), "AKIDENV/20260101/eu-west-1/bedrock");
}

#[test]
fn a_profile_takes_a_role_with_the_keys_of_another() {
    let aws = Aws::new(|_| Response::text(200, ROLE_ANSWER));
    aws.write(
        ".aws/config",
        "[profile work]\nrole_arn = arn:aws:iam::1:role/dev\nsource_profile = base\nregion = us-west-2\n\
         external_id = a+b\nrole_session_name = me\n[profile base]\naws_access_key_id = AKIDBASE\n\
         aws_secret_access_key = base-secret\n",
    );
    worked(&aws.ask(Some("work")));
    assert_eq!(aws.signed_by("/"), "AKIDBASE/20260101/us-west-2/sts");
    assert_eq!(
        aws.sent("/")[0].body_text(),
        "Version=2011-06-15&Action=AssumeRole&RoleArn=arn%3Aaws%3Aiam%3A%3A1%3Arole%2Fdev&RoleSessionName=me\
         &DurationSeconds=3600&ExternalId=a%2Bb"
    );
    assert_eq!(aws.model_signed_by(), "AKIDROLE/20260101/eu-west-1/bedrock");
    assert_eq!(aws.sent("/model")[0].header("x-amz-security-token"), Some("role&session"));
}

#[test]
fn a_role_that_cannot_be_taken_says_why() {
    let refused =
        "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Not allowed</Message></Error></ErrorResponse>";
    let aws = Aws::new(move |_| Response::text(403, refused));
    aws.write(
        ".aws/config",
        "[profile work]\nrole_arn = r\nsource_profile = base\n[profile base]\naws_access_key_id = AKIDBASE\n\
         aws_secret_access_key = base-secret\n[profile code]\nrole_arn = r\nsource_profile = base\nmfa_serial = m\n\
         [profile one]\nrole_arn = r\nsource_profile = two\n[profile two]\nrole_arn = r\nsource_profile = one\n",
    );
    failed(&aws.ask(Some("work")), "Not allowed");
    failed(&aws.ask(Some("code")), "Profile code requires multi-factor authentication");
    failed(&aws.ask(Some("one")), "Detected a cycle attempting to resolve credentials for profile one");
    failed(&aws.ask(Some("missing")), "Could not resolve credentials using profile: [missing]");
    assert!(aws.sent("/model").is_empty());
}

#[test]
fn a_profile_can_name_the_environment_as_its_source() {
    let mut aws = Aws::new(|_| Response::text(200, ROLE_ANSWER));
    aws.set("AWS_ACCESS_KEY_ID", "AKIDENV");
    aws.set("AWS_SECRET_ACCESS_KEY", "env-secret");
    aws.write(".aws/config", "[profile work]\nrole_arn = r\ncredential_source = Environment\n");
    worked(&aws.ask(Some("work")));
    assert_eq!(aws.signed_by("/"), "AKIDENV/20260101/eu-west-1/sts");
    assert_eq!(aws.model_signed_by(), "AKIDROLE/20260101/eu-west-1/bedrock");
}

#[test]
fn a_web_identity_is_exchanged_for_keys() {
    let mut aws = Aws::new(|_| Response::text(200, ROLE_ANSWER));
    aws.write("token", "web-token");
    aws.set("AWS_WEB_IDENTITY_TOKEN_FILE", &aws.home.path().join("token").display().to_string());
    aws.set("AWS_ROLE_ARN", "role-1");
    aws.set("AWS_ROLE_SESSION_NAME", "pod");
    worked(&aws.ask(None));
    let request = &aws.sent("/")[0];
    assert_eq!(
        request.body_text(),
        "Version=2011-06-15&Action=AssumeRoleWithWebIdentity&RoleArn=role-1&RoleSessionName=pod\
         &WebIdentityToken=web-token"
    );
    assert_eq!(request.header("authorization"), None);
    assert_eq!(aws.model_signed_by(), "AKIDROLE/20260101/us-east-1/bedrock");
}

#[test]
#[cfg(unix)]
fn a_program_of_the_profile_prints_the_keys() {
    let aws = Aws::without_services();
    let print = |expires: &str| {
        format!(
            "[profile work]\ncredential_process = echo '{{\"Version\": 1, \"AccessKeyId\": \"AKIDPROGRAM\", \
             \"SecretAccessKey\": \"printed-secret\", \"Expiration\": \"{expires}\"}}'\n\
             [profile broken]\ncredential_process = echo nothing\n"
        )
    };
    aws.write(".aws/config", &print("2026-01-01T01:00:00Z"));
    worked(&aws.ask(Some("work")));
    assert_eq!(aws.model_signed_by(), "AKIDPROGRAM/20260101/eu-west-1/bedrock");
    failed(&aws.ask(Some("broken")), "Profile broken credential_process returned invalid JSON.");
    aws.write(".aws/config", &print("2025-12-31T23:00:00Z"));
    failed(&aws.ask(Some("work")), "Profile work credential_process returned expired credentials.");
}

const SSO_CONFIG: &str = "[profile work]\nsso_session = company\nsso_account_id = 1234\nsso_role_name = Dev Role\n\
    [sso-session company]\nsso_region = eu-north-1\nsso_start_url = https://company.example\n";

fn sso_file(id: &str) -> String {
    let name: String = sha1::Sha1::digest(id.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect();
    format!(".aws/sso/cache/{name}.json")
}

fn single_sign_on(request: &Request) -> Response {
    if request.path == "/token" {
        return Response::json(r#"{"accessToken":"renewed-token","expiresIn":28800,"refreshToken":"refresh-2"}"#);
    }
    Response::json(
        r#"{"roleCredentials":{"accessKeyId":"AKIDSSO","secretAccessKey":"sso-secret","sessionToken":"sso-session","expiration":1767229200000}}"#,
    )
}

#[test]
fn a_single_sign_on_is_exchanged_for_keys() {
    let aws = Aws::new(single_sign_on);
    aws.write(".aws/config", SSO_CONFIG);
    aws.write(&sso_file("company"), r#"{"accessToken":"first-token","expiresAt":"2026-01-01T06:00:00Z"}"#);
    worked(&aws.ask(Some("work")));
    let asked = &aws.sent("/federation")[0];
    assert_eq!(asked.path, "/federation/credentials?role_name=Dev%20Role&account_id=1234");
    assert_eq!(asked.header("x-amz-sso_bearer_token"), Some("first-token"));
    assert_eq!(aws.model_signed_by(), "AKIDSSO/20260101/eu-west-1/bedrock");
    assert!(aws.sent("/token").is_empty());
}

#[test]
fn a_single_sign_on_about_to_end_is_renewed_once_and_kept() {
    let aws = Aws::new(single_sign_on);
    aws.write(".aws/config", SSO_CONFIG);
    let file = sso_file("company");
    aws.write(
        &file,
        r#"{"startUrl":"kept","accessToken":"first-token","expiresAt":"2026-01-01T00:01:00Z","clientId":"id","clientSecret":"client-secret","refreshToken":"refresh-1"}"#,
    );
    worked(&aws.ask(Some("work")));
    worked(&aws.ask(Some("work")));
    let renewals = aws.sent("/token");
    assert_eq!(renewals.len(), 1);
    let asked = aiden_json::parse(&renewals[0].body_text()).unwrap();
    assert_eq!(asked.get("refreshToken").and_then(Value::as_str), Some("refresh-1"));
    assert_eq!(aws.sent("/federation")[1].header("x-amz-sso_bearer_token"), Some("renewed-token"));
    let kept = aws.read(&file);
    let text = |name: &str| kept.get(name).and_then(Value::as_str).unwrap().to_owned();
    assert_eq!(
        (&*text("startUrl"), &*text("expiresAt"), &*text("refreshToken")),
        ("kept", "2026-01-01T08:00:00.000Z", "refresh-2")
    );
}

#[test]
fn an_ended_single_sign_on_says_how_to_repair_it() {
    let aws = Aws::new(single_sign_on);
    aws.write(".aws/config", SSO_CONFIG);
    failed(&aws.ask(Some("work")), "run 'aws sso login'");
    aws.write(&sso_file("company"), r#"{"accessToken":"old","expiresAt":"2025-01-01T00:00:00Z"}"#);
    failed(&aws.ask(Some("work")), "has expired. To refresh this SSO session run 'aws sso login'");
    assert!(aws.sent("/model").is_empty());
}

fn login_file(session: &str) -> String {
    let name: String = sha2::Sha256::digest(session.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect();
    format!(".aws/login/cache/{name}.json")
}

fn login_token(expires: &str) -> String {
    let key = p256::SecretKey::from_slice(&[7; 32]).unwrap();
    let pem = key.to_sec1_pem(LineEnding::LF).unwrap().to_string();
    aiden_json::to_string(&json!({
        "accessToken": {
            "accessKeyId": "AKIDLOGIN", "secretAccessKey": "login-secret", "sessionToken": "login-session",
            "accountId": "1234", "expiresAt": expires,
        },
        "clientId": "cli", "refreshToken": "spend-1", "dpopKey": pem,
    }))
}

#[test]
fn the_keys_of_aws_login_are_used_and_renewed_with_a_proof() {
    let aws = Aws::new(|_| {
        Response::json(
            r#"{"accessToken":{"accessKeyId":"AKIDRENEWED","secretAccessKey":"renewed-secret","sessionToken":"renewed-session"},"expiresIn":900,"refreshToken":"spend-2"}"#,
        )
    });
    aws.write(".aws/config", "[profile work]\nlogin_session = arn:me\nregion = us-east-2\n");
    let file = login_file("arn:me");
    aws.write(&file, &login_token("2026-01-01T00:10:00Z"));
    worked(&aws.ask(Some("work")));
    assert_eq!(aws.model_signed_by(), "AKIDLOGIN/20260101/eu-west-1/bedrock");
    aws.write(&file, &login_token("2026-01-01T00:01:00Z"));
    worked(&aws.ask(Some("work")));
    assert_eq!(aws.model_signed_by(), "AKIDRENEWED/20260101/eu-west-1/bedrock");

    let renewal = &aws.sent("/v1/token")[0];
    assert_eq!(renewal.body_text(), r#"{"clientId":"cli","grantType":"refresh_token","refreshToken":"spend-1"}"#);
    let proof: Vec<&str> = renewal.header("dpop").unwrap().split('.').collect();
    let part = |text: &str| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(text).unwrap();
    let claims = aiden_json::parse(&String::from_utf8(part(proof[1])).unwrap()).unwrap();
    let url = format!("{}/v1/token", aws.server.url());
    assert_eq!(claims.get("htu").and_then(Value::as_str), Some(&*url));
    assert_eq!(claims.get("iat").and_then(Value::as_f64), Some(1_767_225_600.0));
    let key = p256::ecdsa::SigningKey::from(p256::SecretKey::from_slice(&[7; 32]).unwrap());
    let signature = p256::ecdsa::Signature::from_slice(&part(proof[2])).unwrap();
    use p256::ecdsa::signature::Verifier as _;
    key.verifying_key().verify(format!("{}.{}", proof[0], proof[1]).as_bytes(), &signature).unwrap();

    let kept = aws.read(&file);
    assert_eq!(kept.get("refreshToken").and_then(Value::as_str), Some("spend-2"));
    let keys = kept.get("accessToken").unwrap();
    let text = |name: &str| keys.get(name).and_then(Value::as_str);
    assert_eq!((text("accountId"), text("expiresAt")), (Some("1234"), Some("2026-01-01T00:15:00.000Z")));
    private(&aws.home.path().join(file));
}

#[cfg(unix)]
fn private(path: &Path) {
    use std::os::unix::fs::PermissionsExt as _;
    assert_eq!(std::fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600);
}

#[cfg(not(unix))]
fn private(_: &Path) {}

#[test]
fn an_ended_aws_login_says_so() {
    let aws = Aws::new(|_| Response::text(403, r#"{"error":"TOKEN_EXPIRED","message":"x"}"#));
    aws.write(".aws/config", "[profile work]\nlogin_session = arn:me\n");
    failed(&aws.ask(Some("work")), "Please re-authenticate using `aws login`.");
    aws.write(&login_file("arn:me"), &login_token("2026-01-01T00:01:00Z"));
    failed(&aws.ask(Some("work")), "Your session has expired. Please reauthenticate.");
}

const MACHINE_ANSWER: &str = r#"{"AccessKeyId":"AKIDMACHINE","SecretAccessKey":"machine-secret","Token":"machine-session","Expiration":"2026-01-01T06:00:00Z"}"#;

#[test]
fn a_container_gives_its_keys_for_its_token() {
    let mut aws = Aws::new(|_| Response::json(MACHINE_ANSWER));
    aws.set("AWS_CONTAINER_CREDENTIALS_FULL_URI", &format!("{}/keys", aws.server.url()));
    aws.set("AWS_CONTAINER_AUTHORIZATION_TOKEN", "container-token");
    worked(&aws.ask(None));
    assert_eq!(aws.sent("/keys")[0].header("authorization"), Some("container-token"));
    assert_eq!(aws.model_signed_by(), "AKIDMACHINE/20260101/us-east-1/bedrock");
    aws.set("AWS_CONTAINER_CREDENTIALS_FULL_URI", "http://example.invalid/keys");
    failed(&aws.ask(None), "Could not load credentials from any providers");
}

#[test]
fn a_machine_at_amazon_gives_the_keys_of_its_role() {
    let mut aws = Aws::new(|request| match request.path.as_str() {
        "/latest/api/token" => Response::text(200, "metadata-token"),
        "/latest/meta-data/iam/security-credentials/" => Response::text(200, "server-role"),
        "/latest/meta-data/iam/security-credentials/server-role" => Response::json(MACHINE_ANSWER),
        other => Response::text(404, other),
    });
    aws.set("AWS_EC2_METADATA_SERVICE_ENDPOINT", &aws.server.url());
    failed(&aws.ask(None), "Could not load credentials from any providers");
    aws.set("AWS_EC2_METADATA_DISABLED", "false");
    worked(&aws.ask(None));
    let asked = aws.sent("/latest");
    assert_eq!(asked[0].method, "PUT");
    assert_eq!(asked[2].header("x-aws-ec2-metadata-token"), Some("metadata-token"));
    assert_eq!(aws.model_signed_by(), "AKIDMACHINE/20260101/us-east-1/bedrock");
}

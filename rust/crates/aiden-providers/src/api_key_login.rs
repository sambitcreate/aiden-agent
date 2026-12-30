//! `auth.apiKey.login`: setting a built-in provider up with a key, for the window and for the
//! terminal. Most providers only ask for the key. Cloudflare needs account ids beside it, and AWS and
//! Google Cloud can also use credentials that are on the computer already.

use aiden_json::{Object, Value, json};

use crate::auth_flow::{AuthEvent, AuthFailure, AuthInteraction, AuthLink, AuthPrompt, AuthPromptKind};
use crate::oauth::choose;

/// Asks for one value. Pi stores an empty one, which then looks like a provider nobody set up.
fn ask(interaction: &AuthInteraction, kind: AuthPromptKind, question: &str) -> Result<Value, AuthFailure> {
    let answer = interaction.prompt(AuthPrompt::new(kind, question))?;
    match answer.trim() {
        "" => Err(AuthFailure::new("Nothing was entered. Start again and answer every question.")),
        answer => Ok(Value::from(answer)),
    }
}

fn secret(interaction: &AuthInteraction, question: &str) -> Result<Value, AuthFailure> {
    ask(interaction, AuthPromptKind::Secret, question)
}

fn text(interaction: &AuthInteraction, question: &str) -> Result<Value, AuthFailure> {
    ask(interaction, AuthPromptKind::Text, question)
}

fn explain(interaction: &AuthInteraction, message: &str, label: &str, url: &str) -> Result<(), AuthFailure> {
    let links = vec![AuthLink { url: url.to_owned(), label: Some(label.to_owned()) }];
    interaction.notify(AuthEvent::Info { message: message.to_owned(), links })
}

fn settings<const N: usize>(values: [(&str, Value); N]) -> Value {
    Value::Object(Object::from_iter(values.map(|(name, value)| (name.to_owned(), value))))
}

fn bedrock(interaction: &AuthInteraction) -> Result<Value, AuthFailure> {
    let methods = [
        ("bearer-token", "Bearer token"),
        ("aws-profile", "AWS profile"),
        ("credential-chain", "Existing AWS credential chain"),
    ];
    let method = choose(interaction, "Select Amazon Bedrock authentication method:", &methods)?;
    if method == "bearer-token" {
        let key = secret(interaction, "Enter Amazon Bedrock bearer token")?;
        return Ok(json!({ "type": "api_key", "key": key }));
    }
    if method != "aws-profile" && method != "credential-chain" {
        return Err(AuthFailure::new(format!("Unknown Amazon Bedrock auth method: {method}")));
    }
    explain(
        interaction,
        "Amazon Bedrock supports AWS profiles, IAM credentials, and role-based credentials.",
        "AWS credential provider chain",
        "https://docs.aws.amazon.com/sdkref/latest/guide/standardized-credentials.html",
    )?;
    if method == "aws-profile" {
        let env = settings([("AWS_PROFILE", text(interaction, "Enter AWS profile name")?)]);
        return Ok(json!({ "type": "api_key", "env": env }));
    }
    let ready = "Configure AWS credentials, then press Enter to continue";
    interaction.prompt(AuthPrompt::new(AuthPromptKind::Text, ready))?;
    Ok(json!({ "type": "api_key" }))
}

fn vertex(interaction: &AuthInteraction) -> Result<Value, AuthFailure> {
    let methods = [
        ("api-key", "Google Cloud API key"),
        ("adc", "Application Default Credentials"),
        ("service-account", "Service account credentials file"),
    ];
    let method = choose(interaction, "Select Google Vertex AI authentication method:", &methods)?;
    let first = match method.as_str() {
        "api-key" => {
            let key = secret(interaction, "Enter Google Cloud API key")?;
            return Ok(json!({ "type": "api_key", "key": key }));
        }
        "adc" => "Run `gcloud auth application-default login`, then provide the project and location.",
        "service-account" => "Provide a service account credentials file, project, and location.",
        other => return Err(AuthFailure::new(format!("Unknown Google Vertex AI auth method: {other}"))),
    };
    let page = "https://cloud.google.com/docs/authentication/provide-credentials-adc";
    explain(interaction, first, "Application Default Credentials", page)?;
    let project = text(interaction, "Enter Google Cloud project ID")?;
    let location = text(interaction, "Enter Google Cloud location")?;
    let mut env = Object::new();
    env.insert("GOOGLE_CLOUD_PROJECT", project);
    env.insert("GOOGLE_CLOUD_LOCATION", location);
    if method == "service-account" {
        let file = text(interaction, "Enter service account credentials file path")?;
        env.insert("GOOGLE_APPLICATION_CREDENTIALS", file);
    }
    Ok(json!({ "type": "api_key", "env": Value::Object(env) }))
}

fn cloudflare(interaction: &AuthInteraction, gateway: bool) -> Result<Value, AuthFailure> {
    let key = secret(interaction, "Enter Cloudflare API key")?;
    let mut env = Object::new();
    env.insert("CLOUDFLARE_ACCOUNT_ID", text(interaction, "Enter Cloudflare account ID")?);
    if gateway {
        env.insert("CLOUDFLARE_GATEWAY_ID", text(interaction, "Enter Cloudflare AI Gateway ID")?);
    }
    Ok(json!({ "type": "api_key", "key": key, "env": Value::Object(env) }))
}

/// Asks what `provider_id` needs and answers its `api_key` credential, without storing anything.
/// `name` is what the provider calls its key.
///
/// # Errors
/// The person cancelled or left a question open.
pub fn login(provider_id: &str, name: &str, interaction: &AuthInteraction) -> Result<Value, AuthFailure> {
    match provider_id {
        "amazon-bedrock" => bedrock(interaction),
        "google-vertex" => vertex(interaction),
        "cloudflare-workers-ai" => cloudflare(interaction, false),
        "cloudflare-ai-gateway" => cloudflare(interaction, true),
        _ => Ok(json!({ "type": "api_key", "key": secret(interaction, &format!("Enter {name}"))? })),
    }
}

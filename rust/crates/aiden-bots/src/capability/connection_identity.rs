//! Host-owned connection capability identity: `main/services/bot-connection-capability-identity.ts`.

/// `COMPOSIO_SERVICE_ACCESS_IDENTITY`.
pub const COMPOSIO_SERVICE_ACCESS_IDENTITY: &str = "composio-service-v1";
/// `COMPOSIO_SERVICE_SERVER_ID`.
pub const COMPOSIO_SERVICE_SERVER_ID: &str = "preset-composio";
/// `COMPOSIO_SERVICE_TOOL_NAME`.
pub const COMPOSIO_SERVICE_TOOL_NAME: &str = "composio";

/// `isComposioServiceCapability` over the trusted source id and host-authored access identity.
pub fn is_composio_service_capability(source_id: &str, access_identity: Option<&str>) -> bool {
    source_id == COMPOSIO_SERVICE_SERVER_ID && access_identity == Some(COMPOSIO_SERVICE_ACCESS_IDENTITY)
}

/// `parseBotConnectionAccessIdentity` over `(sourceId, tools)`.
pub fn parse_bot_connection_access_identity(
    value: Option<&str>,
    source_id: &str,
    tools: &[(String, String)],
) -> Result<Option<String>, String> {
    let Some(value) = value else { return Ok(None) };
    let valid_tools = tools.len() <= 1
        && tools.iter().all(|(name, effect)| name == COMPOSIO_SERVICE_TOOL_NAME && effect == "mutating");
    if value != COMPOSIO_SERVICE_ACCESS_IDENTITY || source_id != COMPOSIO_SERVICE_SERVER_ID || !valid_tools {
        return Err("Invalid host-owned Bot connection access identity.".to_owned());
    }
    Ok(Some(value.to_owned()))
}

/// `botConnectionCapabilityIdentity`: the service allowance is distinct from the raw tool choice.
pub fn bot_connection_capability_identity(source_id: &str, access_identity: Option<&str>) -> String {
    if is_composio_service_capability(source_id, access_identity) {
        format!("{source_id}\0{COMPOSIO_SERVICE_ACCESS_IDENTITY}")
    } else {
        source_id.to_owned()
    }
}

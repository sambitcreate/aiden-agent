//! What Find sources offers a task (`discoverTaskConnectorSources` in
//! `main/services/bot-routine-events/connector-discovery.ts`): Mail connectors, then Composio ones,
//! four asked at a time. A connector that fails says why and holds up nobody else.

use crate::connector_trigger::{BotConnectorWatchError, ConnectorDiscovery, ConnectorWatchBinding};
use crate::server_requests::ask_servers;
use crate::tool::ToolMcpServerDetails;

/// How one connector's search ended without sources.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectorDiscoveryError {
    /// The connector layer's own words, safe to show.
    Refused(BotConnectorWatchError),
    /// Anything else may carry raw provider text and is replaced.
    Other,
}

/// What this computer can search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiscoveryScope {
    /// Mail sources are a Mac's own.
    pub mail: bool,
    /// The verified Calendar reads are installed.
    pub calendar: bool,
}

const MAIL_UNAVAILABLE: &str =
    "Mail sources are unavailable. Finish existing access in Settings → Skills & Connectors → Connectors.";
const CALENDAR_UNAVAILABLE: &str =
    "Calendar sources are unavailable. Review Composio in Settings → Skills & Connectors → Connectors.";
const CALENDAR_NOT_HERE: &str = "Calendar sources aren't available on this computer yet.";

/// Asks every open Mail and Composio connector among `servers` for its sources.
pub async fn discover_task_connector_sources<'a, M, C>(
    servers: &'a [ToolMcpServerDetails],
    scope: DiscoveryScope,
    discover_mail: impl Fn(&'a ToolMcpServerDetails) -> M,
    discover_calendar: impl Fn(&'a ToolMcpServerDetails) -> C,
) -> ConnectorDiscovery
where
    M: Future<Output = Result<Vec<ConnectorWatchBinding>, ConnectorDiscoveryError>>,
    C: Future<Output = Result<Vec<ConnectorWatchBinding>, ConnectorDiscoveryError>>,
{
    let made_from = |preset: &'static str| {
        servers
            .iter()
            .filter(|server| server.server.enabled && server.offers_tools())
            .filter(move |server| server.authority.preset_id.as_deref() == Some(preset))
    };
    let mail: Vec<_> = made_from("imcp").filter(|_| scope.mail).map(|server| (server, true)).collect();
    let composio: Vec<_> = made_from("composio").map(|server| (server, false)).collect();
    let nothing_to_ask = mail.is_empty() && composio.is_empty();
    let calendar_missing = !scope.calendar && !composio.is_empty();
    let asked = mail.into_iter().chain(composio.into_iter().filter(|_| scope.calendar));

    let answers = ask_servers(asked, |(server, is_mail)| {
        let (mail, calendar) =
            if is_mail { (Some(discover_mail(server)), None) } else { (None, Some(discover_calendar(server))) };
        async move {
            match (mail, calendar) {
                (Some(mail), _) => mail.await.map_err(|error| (error, MAIL_UNAVAILABLE)),
                (_, Some(calendar)) => calendar.await.map_err(|error| (error, CALENDAR_UNAVAILABLE)),
                (None, None) => Ok(Vec::new()),
            }
        }
    })
    .await;

    let mut found = ConnectorDiscovery::default();
    for answer in answers {
        match answer {
            Ok(bindings) => found.bindings.extend(bindings),
            Err((ConnectorDiscoveryError::Refused(error), _)) => found.unavailable_reasons.push(error.0),
            Err((ConnectorDiscoveryError::Other, generic)) => found.unavailable_reasons.push(generic.to_owned()),
        }
    }
    if calendar_missing {
        found.unavailable_reasons.push(CALENDAR_NOT_HERE.to_owned());
    }
    if nothing_to_ask {
        let connect = if scope.mail { "iMCP or Composio" } else { "Composio" };
        found
            .unavailable_reasons
            .push(format!("Connect {connect} in Settings → Skills & Connectors → Connectors first."));
    }
    found
}

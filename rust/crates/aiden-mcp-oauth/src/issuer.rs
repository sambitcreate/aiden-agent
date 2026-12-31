//! Which issuer may answer for the authorization server a sign-in selected
//! (`matchesMcpOAuthTenantTemplate` and the issuer checks of `mcp-oauth-session.ts`).

use url::Url;

use crate::session::same_mcp_oauth_issuer;

/// The placeholder Microsoft Entra writes for the tenant in a multi-tenant issuer.
const TENANT_PLACEHOLDER: &str = "{tenantid}";

/// `matchesMcpOAuthTenantTemplate`: whether `template_issuer`
/// (`https://login.microsoftonline.com/{tenantid}/v2.0`) stands for `concrete_issuer`
/// (`…/organizations/v2.0`, or the GUID of a tenant). Only in this direction, and only when both have
/// the same origin and trailing slash, no credentials, query or fragment, the literal placeholder as
/// the template's first path segment, one plain segment in its place, and the same other segments.
pub fn matches_mcp_oauth_tenant_template(template_issuer: Option<&str>, concrete_issuer: Option<&str>) -> bool {
    let (Some(template), Some(concrete)) = (template_issuer, concrete_issuer) else { return false };
    // An empty query or fragment is gone after parsing.
    if [template, concrete].iter().any(|issuer| issuer.contains(['?', '#'])) {
        return false;
    }
    let (Ok(template), Ok(concrete)) = (Url::parse(template), Url::parse(concrete)) else { return false };
    let has_credentials = |url: &Url| !url.username().is_empty() || url.password().is_some_and(|it| !it.is_empty());
    if template.origin() != concrete.origin() || has_credentials(&template) || has_credentials(&concrete) {
        return false;
    }
    let (template, concrete) = (template.path(), concrete.path());
    if template.ends_with('/') != concrete.ends_with('/') {
        return false;
    }
    let (template, concrete) = (path_segments(template), path_segments(concrete));
    let (Some((placeholder, template_rest)), Some((tenant, concrete_rest))) =
        (template.split_first(), concrete.split_first())
    else {
        return false;
    };
    decode_segment(placeholder).as_deref() == Some(TENANT_PLACEHOLDER)
        && decode_segment(tenant).is_some_and(|tenant| is_tenant(&tenant))
        && template_rest == concrete_rest
}

/// Whether `issuer`, from a document of the selected authorization server, is that server's.
pub fn accepts_discovered_mcp_oauth_issuer(issuer: &str, authorization_server_url: &str) -> bool {
    same_mcp_oauth_issuer(Some(issuer), Some(authorization_server_url))
        || matches_mcp_oauth_tenant_template(Some(issuer), Some(authorization_server_url))
}

/// Whether the `iss` parameters of a callback (RFC 9207) fit the issuer this sign-in expects: at most
/// one, one when the server said it sends it, and the expected one or a tenant of its template.
pub fn accepts_mcp_oauth_callback_issuers(issuers: &[String], expected: Option<&str>, required: bool) -> bool {
    match issuers {
        [] => !required,
        [issuer] => {
            same_mcp_oauth_issuer(Some(issuer), expected) || matches_mcp_oauth_tenant_template(expected, Some(issuer))
        }
        _ => false,
    }
}

fn path_segments(path: &str) -> Vec<&str> {
    let path = path.strip_prefix('/').unwrap_or(path);
    path.strip_suffix('/').unwrap_or(path).split('/').collect()
}

/// A segment that can stand for a tenant, and for nothing that changes the path.
fn is_tenant(segment: &str) -> bool {
    !matches!(segment, "" | "." | "..") && !segment.contains(['\\', '/', '{', '}', '%'])
}

/// `decodeURIComponent`; `None` where it throws.
fn decode_segment(segment: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(segment.len());
    let mut rest = segment.as_bytes();
    while let Some((&first, after)) = rest.split_first() {
        if first != b'%' {
            bytes.push(first);
            rest = after;
            continue;
        }
        let (digits, after) = after.split_first_chunk::<2>()?;
        let digit = |byte: u8| char::from(byte).to_digit(16);
        let value = digit(digits[0])? * 16 + digit(digits[1])?;
        bytes.push(u8::try_from(value).ok()?);
        rest = after;
    }
    String::from_utf8(bytes).ok()
}

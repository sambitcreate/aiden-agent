//! Child MCP HTTP/SSE bounded fetch boundary
//! (1:1 port of `main/services/subagents/subagent-mcp-bounded-fetch.ts`).

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

pub const MAX_SUBAGENT_MCP_RAW_RESPONSE_BYTES: usize = 256 * 1024;
const OVERSIZED_RESPONSE: &str = "MCP response exceeded the subagent transport limit.";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchRedirectPolicy {
    Follow,
    Error,
    Manual,
}

#[derive(Debug, Clone, Default)]
pub struct BoundedFetchInit {
    pub method: Option<String>,
    pub headers: BTreeMap<String, String>,
    pub body: Option<Vec<u8>>,
    pub redirect: Option<FetchRedirectPolicy>,
}

pub type ReadChunkFuture<'a> = Pin<Box<dyn Future<Output = Result<Option<Vec<u8>>, String>> + Send + 'a>>;

/// Async streaming body matching Web `ReadableStream<Uint8Array>` semantics (pull + cancel).
pub trait BoundedByteStream: Send + Sync {
    fn read_chunk(&self) -> ReadChunkFuture<'_>;
    fn cancel(&self, reason: Option<String>) -> Pin<Box<dyn Future<Output = ()> + Send + '_>>;
}

pub struct BoundedFetchResponse {
    pub status: u16,
    pub status_text: String,
    pub headers: BTreeMap<String, String>,
    pub body: Option<Arc<dyn BoundedByteStream>>,
}

impl BoundedFetchResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        let lower = name.to_ascii_lowercase();
        self.headers.iter().find(|(k, _)| k.to_ascii_lowercase() == lower).map(|(_, v)| v.as_str())
    }

    pub async fn text(&self) -> Result<String, String> {
        let Some(ref body) = self.body else {
            return Ok(String::new());
        };
        let mut out = Vec::new();
        while let Some(chunk) = body.read_chunk().await? {
            out.extend_from_slice(&chunk);
        }
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
}

pub type BoundedFetchFn = Arc<
    dyn Fn(String, BoundedFetchInit) -> Pin<Box<dyn Future<Output = Result<BoundedFetchResponse, String>> + Send>>
        + Send
        + Sync,
>;

fn parse_content_length(response: &BoundedFetchResponse) -> Result<Option<usize>, String> {
    let Some(raw) = response.header("content-length") else {
        return Ok(None);
    };
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return Err(OVERSIZED_RESPONSE.to_owned());
    }
    let val = raw.parse::<usize>().map_err(|_| OVERSIZED_RESPONSE.to_owned())?;
    Ok(Some(val))
}

struct CountingByteStream {
    inner: Arc<dyn BoundedByteStream>,
    maximum_bytes: usize,
    observed: Mutex<usize>,
}

impl BoundedByteStream for CountingByteStream {
    fn read_chunk(&self) -> Pin<Box<dyn Future<Output = Result<Option<Vec<u8>>, String>> + Send + '_>> {
        Box::pin(async move {
            let next = self.inner.read_chunk().await?;
            let Some(chunk) = next else {
                return Ok(None);
            };
            let exceeded = {
                let mut obs = self.observed.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                *obs = obs.saturating_add(chunk.len());
                *obs > self.maximum_bytes
            };
            if exceeded {
                self.inner.cancel(Some(OVERSIZED_RESPONSE.to_owned())).await;
                return Err(OVERSIZED_RESPONSE.to_owned());
            }
            Ok(Some(chunk))
        })
    }

    fn cancel(&self, reason: Option<String>) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        let inner = Arc::clone(&self.inner);
        Box::pin(async move {
            inner.cancel(reason).await;
        })
    }
}

/// `createBoundedSubagentMcpFetch`.
pub fn create_bounded_subagent_mcp_fetch(
    fetch_impl: BoundedFetchFn,
    maximum_bytes: usize,
) -> Result<BoundedFetchFn, String> {
    if maximum_bytes < 1 {
        return Err("Invalid subagent MCP transport limit.".to_owned());
    }
    Ok(Arc::new(move |url: String, mut init: BoundedFetchInit| {
        let fetch_impl = Arc::clone(&fetch_impl);
        Box::pin(async move {
            init.redirect = Some(FetchRedirectPolicy::Error);
            let response = fetch_impl(url, init).await?;
            let declared = parse_content_length(&response)?;
            if let Some(len) = declared
                && len > maximum_bytes
            {
                if let Some(ref body) = response.body {
                    body.cancel(Some(OVERSIZED_RESPONSE.to_owned())).await;
                }
                return Err(OVERSIZED_RESPONSE.to_owned());
            }
            let wrapped_body: Option<Arc<dyn BoundedByteStream>> = response.body.map(|inner| {
                let stream: Arc<dyn BoundedByteStream> =
                    Arc::new(CountingByteStream { inner, maximum_bytes, observed: Mutex::new(0) });
                stream
            });
            Ok(BoundedFetchResponse {
                status: response.status,
                status_text: response.status_text,
                headers: response.headers,
                body: wrapped_body,
            })
        })
    }))
}

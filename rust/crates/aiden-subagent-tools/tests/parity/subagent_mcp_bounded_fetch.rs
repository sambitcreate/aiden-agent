//! port-of: main/services/subagents/subagent-mcp-bounded-fetch.test.ts

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_subagent_tools::mcp::bounded_fetch::{
    BoundedByteStream, BoundedFetchFn, BoundedFetchInit, BoundedFetchResponse, FetchRedirectPolicy,
    create_bounded_subagent_mcp_fetch,
};

struct VecByteStream {
    chunks: Mutex<std::collections::VecDeque<Vec<u8>>>,
    cancelled: Arc<AtomicBool>,
    cancel_reason: Arc<Mutex<Option<String>>>,
}

impl VecByteStream {
    fn new(chunks: Vec<Vec<u8>>) -> (Self, Arc<AtomicBool>, Arc<Mutex<Option<String>>>) {
        let cancelled = Arc::new(AtomicBool::new(false));
        let reason = Arc::new(Mutex::new(None));
        (
            Self {
                chunks: Mutex::new(chunks.into_iter().collect()),
                cancelled: Arc::clone(&cancelled),
                cancel_reason: Arc::clone(&reason),
            },
            cancelled,
            reason,
        )
    }
}

impl BoundedByteStream for VecByteStream {
    fn read_chunk(&self) -> Pin<Box<dyn Future<Output = Result<Option<Vec<u8>>, String>> + Send + '_>> {
        Box::pin(async move { Ok(self.chunks.lock().unwrap().pop_front()) })
    }

    fn cancel(&self, reason: Option<String>) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        self.cancelled.store(true, Ordering::SeqCst);
        *self.cancel_reason.lock().unwrap() = reason;
        Box::pin(async {})
    }
}

/// ts: bounded child MCP fetch rejects declared oversized responses and redirects
#[tokio::test]
async fn bounded_child_mcp_fetch_rejects_declared_oversized_responses_and_redirects() {
    let observed_redirect = Arc::new(Mutex::new(None));
    let observed_c = Arc::clone(&observed_redirect);
    let (stream, cancelled, _) = VecByteStream::new(vec![]);
    let stream_arc: Arc<dyn BoundedByteStream> = Arc::new(stream);

    let inner: BoundedFetchFn = Arc::new(move |_url, init| {
        *observed_c.lock().unwrap() = init.redirect;
        let body = Arc::clone(&stream_arc);
        Box::pin(async move {
            let mut headers = BTreeMap::new();
            headers.insert("content-length".to_owned(), "9".to_owned());
            Ok(BoundedFetchResponse { status: 200, status_text: "OK".to_owned(), headers, body: Some(body) })
        })
    });

    let guarded = create_bounded_subagent_mcp_fetch(inner, 8).unwrap();
    let err = guarded("https://mcp.test".to_owned(), BoundedFetchInit::default()).await.err().unwrap();
    assert!(err.contains("transport limit"), "got {err}");
    assert_eq!(*observed_redirect.lock().unwrap(), Some(FetchRedirectPolicy::Error));
    assert!(cancelled.load(Ordering::SeqCst));
}

/// ts: bounded child MCP fetch rejects a chunked decoded stream before materialization
#[tokio::test]
async fn bounded_child_mcp_fetch_rejects_a_chunked_decoded_stream_before_materialization() {
    let (stream, _, _) = VecByteStream::new(vec![b"1234".to_vec(), b"56789".to_vec()]);
    let stream_arc: Arc<dyn BoundedByteStream> = Arc::new(stream);

    let inner: BoundedFetchFn = Arc::new(move |_url, _init| {
        let body = Arc::clone(&stream_arc);
        Box::pin(async move {
            Ok(BoundedFetchResponse {
                status: 200,
                status_text: "OK".to_owned(),
                headers: BTreeMap::new(),
                body: Some(body),
            })
        })
    });

    let guarded = create_bounded_subagent_mcp_fetch(inner, 8).unwrap();
    let response = guarded("https://mcp.test".to_owned(), BoundedFetchInit::default()).await.unwrap();
    let err = response.text().await.unwrap_err();
    assert!(err.contains("transport limit"), "got {err}");
}

/// ts: bounded child MCP fetch preserves in-budget response metadata and cancellation
#[tokio::test]
async fn bounded_child_mcp_fetch_preserves_in_budget_response_metadata_and_cancellation() {
    let (stream, _, cancel_reason) = VecByteStream::new(vec![b"safe".to_vec()]);
    let stream_arc: Arc<dyn BoundedByteStream> = Arc::new(stream);

    let inner: BoundedFetchFn = Arc::new(move |_url, _init| {
        let body = Arc::clone(&stream_arc);
        Box::pin(async move {
            let mut headers = BTreeMap::new();
            headers.insert("x-test".to_owned(), "yes".to_owned());
            Ok(BoundedFetchResponse { status: 202, status_text: "Accepted".to_owned(), headers, body: Some(body) })
        })
    });

    let guarded = create_bounded_subagent_mcp_fetch(inner, 8).unwrap();
    let response = guarded("https://mcp.test".to_owned(), BoundedFetchInit::default()).await.unwrap();
    assert_eq!(response.status, 202);
    assert_eq!(response.status_text, "Accepted");
    assert_eq!(response.header("x-test"), Some("yes"));
    response.body.as_ref().unwrap().cancel(Some("stop".to_owned())).await;
    assert_eq!(cancel_reason.lock().unwrap().as_deref(), Some("stop"));
}

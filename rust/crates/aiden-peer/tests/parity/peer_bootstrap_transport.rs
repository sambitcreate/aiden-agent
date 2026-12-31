//! port-of: main/services/peer-bootstrap-transport.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aiden_json::json;
use aiden_peer::{
    PeerBootstrapClient as _, PeerBootstrapMode, PeerBootstrapOptions, PeerBootstrapRequest, PeerBootstrapTransport,
    PeerTransportError, PeerTransportErrorCode,
};
use aiden_remote_crypto::{OsRandom, generate_pairing_request_key_pair};
use pretty_assertions::assert_eq;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::support::{PeerTestHost, PeerTestHostOptions};

fn expect_transport_err<T: std::fmt::Debug>(res: Result<T, PeerTransportError>) -> PeerTransportError {
    res.expect_err("expected the request to fail")
}

/// ts: an unverified session pins the first key it sees and sends nothing to a different one
#[tokio::test]
async fn an_unverified_session_pins_the_first_key_it_sees_and_sends_nothing_to_a_different_one() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let session = PeerBootstrapTransport::new(PeerBootstrapOptions {
        endpoint: host.lan_endpoint.clone(),
        mode: PeerBootstrapMode::Unverified,
        ca_pem: None,
    })
    .unwrap();
    assert_eq!(session.observed_spki(), None);
    let health = session
        .json(PeerBootstrapRequest { path: "/health?detail=host".to_owned(), ..Default::default() })
        .await
        .unwrap();
    assert_eq!(health.get("instanceId").and_then(aiden_json::Value::as_str), Some(host.instance_id.as_str()));
    assert_eq!(session.observed_spki().as_deref(), Some(host.server_spki_sha256().as_str()));

    host.impersonate();
    let served = host.seen.lock().unwrap().len();
    let kp = generate_pairing_request_key_pair(&OsRandom).unwrap();
    let err = expect_transport_err(
        session
            .json(PeerBootstrapRequest {
                method: Some("POST".to_owned()),
                path: "/pairing/requests".to_owned(),
                body: Some(json!({
                    "deviceName": "Laptop",
                    "deviceType": "mac",
                    "publicKey": kp.public_key,
                })),
                ..Default::default()
            })
            .await,
    );
    assert_eq!(err.code, PeerTransportErrorCode::IdentityChanged);
    assert_eq!(host.seen.lock().unwrap().len(), served, "the impersonating server received no request");
    assert_eq!(host.requests.list().len(), 0);
    host.close().await;
}

/// ts: a WebPKI session requires a chain to a trusted root for the exact name
#[tokio::test]
async fn a_webpki_session_requires_a_chain_to_a_trusted_root_for_the_exact_name() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let trusted = PeerBootstrapTransport::new(PeerBootstrapOptions {
        endpoint: host.tailscale_endpoint.clone(),
        mode: PeerBootstrapMode::Webpki,
        ca_pem: Some(host.ca_pem.clone()),
    })
    .unwrap();
    let health = trusted
        .json(PeerBootstrapRequest { path: "/health?detail=host".to_owned(), ..Default::default() })
        .await
        .unwrap();
    assert_eq!(health.get("pairingRequests").and_then(aiden_json::Value::as_bool), Some(true));
    assert_eq!(trusted.observed_spki().as_deref(), Some(host.server_spki_sha256().as_str()));

    let untrusted = PeerBootstrapTransport::new(PeerBootstrapOptions {
        endpoint: host.tailscale_endpoint.clone(),
        mode: PeerBootstrapMode::Webpki,
        ca_pem: None,
    })
    .unwrap();
    let err = expect_transport_err(
        untrusted.json(PeerBootstrapRequest { path: "/health".to_owned(), ..Default::default() }).await,
    );
    assert_eq!(err.code, PeerTransportErrorCode::IdentityChanged);
    assert_eq!(untrusted.observed_spki(), None);
    host.close().await;
}

/// ts: pairing routes receive the poll secret, and refusals keep their code and retry hint
#[tokio::test]
async fn pairing_routes_receive_the_poll_secret_and_refusals_keep_their_code_and_retry_hint() {
    let host = PeerTestHost::start(PeerTestHostOptions::default()).await;
    let session = PeerBootstrapTransport::new(PeerBootstrapOptions {
        endpoint: host.lan_endpoint.clone(),
        mode: PeerBootstrapMode::Unverified,
        ca_pem: None,
    })
    .unwrap();

    let create = || async {
        let kp = generate_pairing_request_key_pair(&OsRandom).unwrap();
        session
            .json(PeerBootstrapRequest {
                method: Some("POST".to_owned()),
                path: "/pairing/requests".to_owned(),
                body: Some(json!({
                    "deviceName": "Laptop",
                    "deviceType": "mac",
                    "publicKey": kp.public_key,
                })),
                ..Default::default()
            })
            .await
    };

    let created = create().await.unwrap();
    let req_id = created.get("requestId").unwrap().as_str().unwrap().to_owned();
    let poll_secret = created.get("pollSecret").unwrap().as_str().unwrap().to_owned();

    let wrong = expect_transport_err(
        session
            .json(PeerBootstrapRequest {
                path: format!("/pairing/requests/{req_id}"),
                pairing_secret: Some("x".repeat(43)),
                ..Default::default()
            })
            .await,
    );
    assert_eq!(wrong.status, Some(404));

    let cancelled = session
        .json(PeerBootstrapRequest {
            method: Some("DELETE".to_owned()),
            path: format!("/pairing/requests/{req_id}"),
            pairing_secret: Some(poll_secret.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(cancelled.get("state").and_then(aiden_json::Value::as_str), Some("cancelled"));

    let mut limited: Option<PeerTransportError> = None;
    for _ in 0..10 {
        match create().await {
            Ok(_) => {}
            Err(err) => {
                limited = Some(err);
                break;
            }
        }
    }
    let limited = limited.expect("rate limit should trigger");
    assert_eq!(limited.remote.as_ref().map(|r| r.code.as_str()), Some("rate_limited"));
    assert!(
        limited.remote.as_ref().and_then(|r| r.details.as_ref()).and_then(|d| d.retry_after_seconds).unwrap_or(0) >= 1
    );

    let received = host.received.lock().unwrap().clone();
    let request_routes: Vec<_> = received.iter().filter(|r| r.line.contains("/pairing/requests")).collect();
    assert!(request_routes.len() >= 3);
    for r in &request_routes {
        assert!(!r.line.contains('?'));
        assert!(!r.headers.contains_key("origin"));
        assert!(!r.headers.contains_key("aiden-protocol-version"));
        assert!(!r.line.contains(&poll_secret));
    }
    assert_eq!(
        request_routes
            .iter()
            .filter(|r| r.headers.get("aiden-pairing-secret").map(String::as_str) == Some(poll_secret.as_str()))
            .count(),
        1
    );
    host.close().await;
}

/// ts: an aborted request settles at once
#[tokio::test]
async fn an_aborted_request_settles_at_once() {
    let host = PeerTestHost::start(PeerTestHostOptions { poll_timeout_ms: Some(5_000), ..Default::default() }).await;
    let session = PeerBootstrapTransport::new(PeerBootstrapOptions {
        endpoint: host.lan_endpoint.clone(),
        mode: PeerBootstrapMode::Unverified,
        ca_pem: None,
    })
    .unwrap();
    let kp = generate_pairing_request_key_pair(&OsRandom).unwrap();
    let created = session
        .json(PeerBootstrapRequest {
            method: Some("POST".to_owned()),
            path: "/pairing/requests".to_owned(),
            body: Some(json!({
                "deviceName": "Laptop",
                "deviceType": "mac",
                "publicKey": kp.public_key,
            })),
            ..Default::default()
        })
        .await
        .unwrap();
    let req_id = created.get("requestId").unwrap().as_str().unwrap().to_owned();
    let poll_secret = created.get("pollSecret").unwrap().as_str().unwrap().to_owned();

    let signal = CancellationToken::new();
    let sig_cancel = signal.clone();
    let started_ms = super::support::now_ms();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(50)).await;
        sig_cancel.cancel();
    });
    let err = expect_transport_err(
        session
            .json(PeerBootstrapRequest {
                path: format!("/pairing/requests/{req_id}"),
                pairing_secret: Some(poll_secret),
                signal: Some(signal),
                ..Default::default()
            })
            .await,
    );
    assert_eq!(err.code, PeerTransportErrorCode::Unavailable);
    assert!(super::support::now_ms() - started_ms < 2_000);
    host.close().await;
}

/// rust-only: `response.on("error")` and `"close"` in peer-bootstrap-transport.ts:254-257: an answer that is
/// cut or stalls says "unavailable", which a pairing that waits for its approval asks for again.
#[tokio::test]
async fn an_answer_that_is_cut_or_stalls_is_unavailable_not_invalid() {
    let folder = tempfile::tempdir().unwrap();
    let hosts = ["127.0.0.1".to_owned()];
    let identity = aiden_remote_tls::load_or_create_tls_identity(&aiden_remote_tls::TlsIdentityOptions::new(
        folder.path(),
        &hosts,
        super::support::now_ms(),
    ))
    .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(aiden_remote_tls::server_config(&identity).unwrap());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("https://127.0.0.1:{}/api/aiden/v1", listener.local_addr().unwrap().port());
    let answers = ["Content-Length: 40", "Transfer-Encoding: chunked", "Content-Length: 40"];
    let server = tokio::spawn(async move {
        for (index, length) in answers.into_iter().enumerate() {
            let (socket, _) = listener.accept().await.unwrap();
            let mut phone = acceptor.accept(socket).await.unwrap();
            assert!(phone.read(&mut [0_u8; 4096]).await.unwrap() > 0);
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\n{length}\r\n\r\n");
            phone.write_all(head.as_bytes()).await.unwrap();
            phone.flush().await.unwrap();
            if index == 2 {
                // The rest never comes.
                assert_eq!(phone.read(&mut [0_u8; 1]).await.unwrap_or(0), 0);
            }
        }
    });
    let options = PeerBootstrapOptions { endpoint, mode: PeerBootstrapMode::Unverified, ca_pem: None };
    let session = PeerBootstrapTransport::new(options).unwrap();
    for _ in answers {
        let request = PeerBootstrapRequest { path: "/health".to_owned(), timeout_ms: Some(300), ..Default::default() };
        let refused = expect_transport_err(session.json(request).await);
        assert_eq!(refused.code, PeerTransportErrorCode::Unavailable);
    }
    server.await.unwrap();
}

/// ts: a timed-out or cancelled request closes a connection stuck in the TLS handshake
#[tokio::test]
async fn a_timed_out_or_cancelled_request_closes_a_connection_stuck_in_the_tls_handshake() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let open = Arc::new(AtomicUsize::new(0));
    let closed_notify = Arc::new(Notify::new());
    let stop = CancellationToken::new();

    let open_acc = open.clone();
    let closed_acc = closed_notify.clone();
    let stop_acc = stop.clone();
    let accept_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                () = stop_acc.cancelled() => break,
                res = listener.accept() => {
                    let Ok((mut sock, _)) = res else { break };
                    open_acc.fetch_add(1, Ordering::SeqCst);
                    let open_s = open_acc.clone();
                    let closed_s = closed_acc.clone();
                    let stop_s = stop_acc.clone();
                    tokio::spawn(async move {
                        let mut buf = [0u8; 256];
                        loop {
                            tokio::select! {
                                () = stop_s.cancelled() => break,
                                r = sock.read(&mut buf) => {
                                    match r {
                                        Ok(0) | Err(_) => break,
                                        Ok(_) => {}
                                    }
                                }
                            }
                        }
                        if open_s.fetch_sub(1, Ordering::SeqCst) == 1 {
                            closed_s.notify_waiters();
                        }
                    });
                }
            }
        }
    });

    let endpoint = format!("https://127.0.0.1:{port}/api/aiden/v1");
    let session = PeerBootstrapTransport::new(PeerBootstrapOptions {
        endpoint,
        mode: PeerBootstrapMode::Unverified,
        ca_pem: None,
    })
    .unwrap();

    let err = expect_transport_err(
        session
            .json(PeerBootstrapRequest { path: "/health".to_owned(), timeout_ms: Some(100), ..Default::default() })
            .await,
    );
    assert_eq!(err.code, PeerTransportErrorCode::Unavailable);

    tokio::time::timeout(Duration::from_secs(1), async {
        while open.load(Ordering::SeqCst) > 0 {
            closed_notify.notified().await;
        }
    })
    .await
    .expect("closing the timed-out connection");

    let cancel = CancellationToken::new();
    let req_cancel = cancel.clone();
    let open_wait = open.clone();
    tokio::spawn(async move {
        while open_wait.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        req_cancel.cancel();
    });
    let err = expect_transport_err(
        session
            .json(PeerBootstrapRequest { path: "/health".to_owned(), signal: Some(cancel), ..Default::default() })
            .await,
    );
    assert_eq!(err.code, PeerTransportErrorCode::Unavailable);

    tokio::time::timeout(Duration::from_secs(1), async {
        while open.load(Ordering::SeqCst) > 0 {
            closed_notify.notified().await;
        }
    })
    .await
    .expect("closing the cancelled connection");
    assert_eq!(session.observed_spki(), None);

    stop.cancel();
    let _ignored = accept_task.await;
}

//! port-of: main/services/transcript-image-fetch.test.ts

use std::net::IpAddr;
use std::sync::Arc;

use aiden_web::image::{fetch_transcript_image, transcript_image_url};
use aiden_web::transport::{AllowAddress, Lookup, WebFetchOptions};
use base64::Engine as _;

use crate::support::{RawServer, Reply, gzip, http};

const PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

fn png() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(PNG_B64).unwrap()
}

fn loopback_only() -> AllowAddress {
    Arc::new(|address: &str| address == "127.0.0.1")
}

fn fixture() -> RawServer {
    RawServer::start(|request| {
        let png = png();
        match request.path.as_str() {
            "/private" => Reply::Bytes(http(302, &[("location", "http://10.0.0.1/secret")], b"")),
            "/credentials" => Reply::Bytes(http(302, &[("location", "https://user:secret@example.test/image")], b"")),
            "/moved" => Reply::Bytes(http(302, &[("location", "/image")], b"")),
            "/loop" => Reply::Bytes(http(302, &[("location", "/loop")], b"")),
            "/svg" => Reply::Bytes(http(
                200,
                &[("content-type", "image/svg+xml")],
                br#"<svg xmlns="http://www.w3.org/2000/svg"><image href="http://10.0.0.1/private"/></svg>"#,
            )),
            "/spoof" => Reply::Bytes(http(200, &[("content-type", "image/png")], b"<html>Not an image</html>")),
            "/bomb" => {
                let mut huge = png.clone();
                huge[16..20].copy_from_slice(&100_000u32.to_be_bytes());
                Reply::Bytes(http(200, &[("content-type", "image/png")], &huge))
            }
            "/gzip" => {
                Reply::Bytes(http(200, &[("content-type", "image/png"), ("content-encoding", "gzip")], &gzip(&png)))
            }
            _ => Reply::Bytes(http(200, &[("content-type", "image/png")], &png)),
        }
    })
}

fn opts() -> WebFetchOptions {
    WebFetchOptions { allow_address: Some(loopback_only()), ..WebFetchOptions::default() }
}

fn err(result: Result<aiden_web::image::TranscriptImage, aiden_web::image::ImageFetchError>) -> String {
    match result {
        Err(e) => e.to_string(),
        Ok(image) => panic!("expected an error, got {image:?}"),
    }
}

/// ts: image transport returns exact verified bytes without credentials or referrer, including compressed and redirected images
#[test]
fn image_transport_returns_exact_verified_bytes_without_credentials_or_referrer_including_compressed_and_redirected_images()
 {
    let server = fixture();
    for path in ["/image", "/gzip", "/moved"] {
        let image = fetch_transcript_image(&format!("{}{path}", server.origin()), &opts()).unwrap();
        assert_eq!(image.data, PNG_B64);
        assert_eq!((image.width, image.height, image.mime_type.as_str()), (1, 1, "image/png"));
    }
    let requests = server.requests();
    assert_eq!(requests.len(), 4);
    for request in requests {
        for header in ["cookie", "authorization", "referer", "x-api-key"] {
            assert_eq!(request.header(header), None, "{header}");
        }
    }
}

fn resolves_to(addresses: &[&str]) -> Arc<dyn Lookup> {
    let list: Vec<IpAddr> = addresses.iter().map(|a| a.parse().unwrap()).collect();
    Arc::new(move |_: &str| -> std::io::Result<Vec<IpAddr>> { Ok(list.clone()) })
}

/// ts: production transport rejects private literals and private or mixed DNS before any request
#[test]
fn production_transport_rejects_private_literals_and_private_or_mixed_dns_before_any_request() {
    let server = fixture();
    assert!(err(fetch_transcript_image(&server.origin(), &WebFetchOptions::default())).contains("private network"));
    let port = server.port();
    let lookup = WebFetchOptions { lookup: Some(resolves_to(&["127.0.0.1"])), ..WebFetchOptions::default() };
    assert!(
        err(fetch_transcript_image(&format!("http://images.example:{port}/image"), &lookup))
            .contains("private network")
    );
    let mixed = WebFetchOptions { lookup: Some(resolves_to(&["8.8.8.8", "127.0.0.1"])), ..WebFetchOptions::default() };
    assert!(
        err(fetch_transcript_image(&format!("http://images.example:{port}/image"), &mixed)).contains("private network")
    );
    assert_eq!(server.hits(), 0);
}

/// ts: every image redirect is checked and only complete bounded raster responses can be decoded
#[test]
fn every_image_redirect_is_checked_and_only_complete_bounded_raster_responses_can_be_decoded() {
    let server = fixture();
    let origin = server.origin();
    let o = opts();
    assert!(err(fetch_transcript_image(&format!("{origin}/private"), &o)).contains("private network"));
    assert!(err(fetch_transcript_image(&format!("{origin}/credentials"), &o)).contains("unsupported address"));
    assert!(err(fetch_transcript_image(&format!("{origin}/loop"), &o)).contains("unsupported address"));
    assert!(err(fetch_transcript_image(&format!("{origin}/svg"), &o)).contains("PNG, JPEG and WebP"));
    assert!(err(fetch_transcript_image(&format!("{origin}/spoof"), &o)).contains("Only PNG"));
    assert!(err(fetch_transcript_image(&format!("{origin}/bomb"), &o)).contains("too large"));
    let small = WebFetchOptions { max_bytes: Some(32), ..opts() };
    assert!(err(fetch_transcript_image(&format!("{origin}/gzip"), &small)).contains("larger"));
}

/// ts: URL normalization never accepts local relative paths, credentials or non-HTTP schemes
#[test]
fn url_normalization_never_accepts_local_relative_paths_credentials_or_non_http_schemes() {
    assert_eq!(transcript_image_url("//example.com/chart.png").unwrap().as_str(), "https://example.com/chart.png");
    for url in [
        "/chart.png",
        "chart.png",
        "file:///secret",
        "data:image/png;base64,AA==",
        "https://user:password@example.com/a",
        "http:example.com/a",
    ] {
        assert!(transcript_image_url(url).is_err(), "{url}");
    }
}

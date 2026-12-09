//! port-of: main/services/aiden-remote-tailscale-route.test.ts

use std::collections::BTreeMap;

use aiden_remote_server::tailscale::route::{
    RouteClassification, RoutePlanAction, TailscaleHandler, TailscaleOwnership, TailscaleStatus, TailscaleTcpListener,
    TailscaleWebListener, aiden_tailscale_canonical_loopback_port, aiden_tailscale_canonical_loopback_targets,
    aiden_tailscale_health_endpoint, classify_aiden_tailscale_route, plan_aiden_tailscale_connect,
    plan_aiden_tailscale_disconnect,
};

const TARGET: &str = "http://127.0.0.1:43177/api/aiden/v1";

fn handler(proxy: &str) -> TailscaleHandler {
    TailscaleHandler { proxy: Some(proxy.to_owned()) }
}

/// `status(proxy?, funnel?)`: one HTTPS 443 listener with an unrelated `/other` handler.
fn status(proxy: Option<&str>, funnel: bool) -> TailscaleStatus {
    let mut handlers = BTreeMap::new();
    handlers.insert("/other".to_owned(), handler("http://127.0.0.1:9"));
    if let Some(proxy) = proxy {
        handlers.insert("/api/aiden/v1".to_owned(), handler(proxy));
    }
    let mut web = BTreeMap::new();
    web.insert("aiden-device.example.ts.net:443".to_owned(), TailscaleWebListener { handlers, funnel: Some(funnel) });
    let mut tcp = BTreeMap::new();
    tcp.insert("443".to_owned(), TailscaleTcpListener { https: Some(true) });
    TailscaleStatus { tcp, web, allow_funnel: BTreeMap::new() }
}

fn ownership(target: &str) -> TailscaleOwnership {
    aiden_remote_server::tailscale::route::aiden_ownership(target)
}

/// ts: Tailscale planning owns only the exact Aiden path and never resets or changes Funnel
#[test]
fn tailscale_planning_owns_only_the_exact_aiden_path_and_never_resets_or_changes_funnel() {
    let before = status(None, false);
    let unrelated = before.clone();
    let connect = plan_aiden_tailscale_connect(&before, TARGET, None, false).unwrap();
    assert_eq!(connect.action, RoutePlanAction::Set);
    assert_eq!(
        connect.args.as_deref(),
        Some(
            ["serve", "--https=443", "--set-path=/api/aiden/v1", "http://127.0.0.1:43177/api/aiden/v1",]
                .map(str::to_owned)
                .as_slice()
        )
    );
    assert_eq!(connect.ownership, Some(ownership(TARGET)));
    assert_eq!(before, unrelated, "planning must not mutate the reported status");

    let connected =
        plan_aiden_tailscale_connect(&status(Some(TARGET), false), TARGET, connect.ownership.as_ref(), false).unwrap();
    assert_eq!(connected.action, RoutePlanAction::Noop);
    let disconnect =
        plan_aiden_tailscale_disconnect(&status(Some(TARGET), false), TARGET, connect.ownership.as_ref()).unwrap();
    assert_eq!(disconnect.action, RoutePlanAction::Clear);
    assert_eq!(
        disconnect.args.as_deref(),
        Some(["serve", "--https=443", "--set-path=/api/aiden/v1", "off"].map(str::to_owned).as_slice())
    );
    assert_eq!(
        plan_aiden_tailscale_disconnect(&status(None, false), TARGET, None).unwrap().action,
        RoutePlanAction::Noop
    );
    assert_eq!(
        plan_aiden_tailscale_connect(&status(Some(TARGET), false), TARGET, None, false).unwrap_err(),
        "tailscale_route_conflict"
    );
    assert_eq!(
        plan_aiden_tailscale_disconnect(&status(Some(TARGET), false), TARGET, None).unwrap_err(),
        "tailscale_route_conflict"
    );
    assert_eq!(
        plan_aiden_tailscale_connect(&status(Some("http://127.0.0.1:2/api/aiden/v1"), false), TARGET, None, false)
            .unwrap_err(),
        "tailscale_route_conflict"
    );
    assert_eq!(
        plan_aiden_tailscale_disconnect(&status(Some("http://127.0.0.1:2/api/aiden/v1"), false), TARGET, None)
            .unwrap_err(),
        "tailscale_route_conflict"
    );
    assert_eq!(
        plan_aiden_tailscale_connect(&status(None, true), TARGET, None, false).unwrap_err(),
        "tailscale_funnel_conflict"
    );
    assert_eq!(
        plan_aiden_tailscale_disconnect(&status(Some(TARGET), true), TARGET, connect.ownership.as_ref()).unwrap_err(),
        "tailscale_funnel_conflict"
    );
    for unsafe_target in [
        "https://127.0.0.1:43177",
        "http://127.0.0.2:43177",
        "http://0.0.0.0:43177",
        "http://127.0.0.1:43177/private",
        "http://127.0.0.1:43177/api/aiden/v1/private",
        "http://user:secret@127.0.0.1:43177",
        "http://aiden.example.test:43177",
    ] {
        assert_eq!(
            plan_aiden_tailscale_connect(&status(None, false), unsafe_target, None, false).unwrap_err(),
            "tailscale_target_invalid",
            "{unsafe_target}"
        );
        assert_eq!(
            plan_aiden_tailscale_disconnect(&status(None, false), unsafe_target, None).unwrap_err(),
            "tailscale_target_invalid",
            "{unsafe_target}"
        );
    }
    assert!(plan_aiden_tailscale_connect(&status(None, false), "http://[::1]:43177/api/aiden/v1", None, false).is_ok());
    assert!(
        plan_aiden_tailscale_connect(&status(None, false), "http://localhost:43177/api/aiden/v1", None, false).is_ok()
    );
}

/// ts: Tailscale route classification is exact, ownership-aware, and Funnel-safe
#[test]
fn tailscale_route_classification_is_exact_ownership_aware_and_funnel_safe() {
    let ownership = ownership(TARGET);
    assert_eq!(
        classify_aiden_tailscale_route(&status(None, false), TARGET, None).unwrap(),
        RouteClassification::Available
    );
    assert_eq!(
        classify_aiden_tailscale_route(&status(Some(TARGET), false), TARGET, Some(&ownership)).unwrap(),
        RouteClassification::Owned { target: TARGET.to_owned() }
    );
    let mut missing_https_listener = status(Some(TARGET), false);
    missing_https_listener.tcp.clear();
    assert_eq!(
        classify_aiden_tailscale_route(&missing_https_listener, TARGET, Some(&ownership)).unwrap(),
        RouteClassification::UnrelatedConflict
    );
    assert_eq!(
        plan_aiden_tailscale_connect(&missing_https_listener, TARGET, Some(&ownership), true).unwrap_err(),
        "tailscale_route_conflict"
    );
    assert_eq!(
        classify_aiden_tailscale_route(&status(Some(TARGET), false), TARGET, None).unwrap(),
        RouteClassification::OtherAiden { target: TARGET.to_owned() }
    );
    assert_eq!(
        classify_aiden_tailscale_route(&status(Some("http://127.0.0.1:43179/api/aiden/v1"), false), TARGET, None)
            .unwrap(),
        RouteClassification::OtherAiden { target: "http://127.0.0.1:43179/api/aiden/v1".to_owned() }
    );
    assert_eq!(
        classify_aiden_tailscale_route(&status(Some("http://127.0.0.1:43179/private"), false), TARGET, None).unwrap(),
        RouteClassification::UnrelatedConflict
    );
    assert_eq!(
        classify_aiden_tailscale_route(&status(None, true), TARGET, None).unwrap(),
        RouteClassification::FunnelConflict
    );
    assert_eq!(
        classify_aiden_tailscale_route(&status(Some(TARGET), true), TARGET, Some(&ownership)).unwrap(),
        RouteClassification::FunnelConflict
    );
}

/// ts: Tailscale health endpoints accept only exact canonical or legacy loopback targets
#[test]
fn tailscale_health_endpoints_accept_only_exact_canonical_or_legacy_loopback_targets() {
    assert_eq!(aiden_tailscale_health_endpoint(TARGET).unwrap(), format!("{TARGET}/health"));
    assert_eq!(
        aiden_tailscale_health_endpoint("http://localhost:43177").unwrap(),
        "http://localhost:43177/api/aiden/v1/health"
    );
    assert_eq!(
        aiden_tailscale_health_endpoint("http://127.0.0.1:43177/private").unwrap_err(),
        "tailscale_target_invalid"
    );
}

/// ts: canonical route inspection returns only an exact loopback Aiden target port
#[test]
fn canonical_route_inspection_returns_only_an_exact_loopback_aiden_target_port() {
    assert_eq!(aiden_tailscale_canonical_loopback_port(&status(Some(TARGET), false)), Some(43_177));
    assert_eq!(aiden_tailscale_canonical_loopback_port(&status(Some("http://127.0.0.1:43177"), false)), Some(43_177));
    assert_eq!(aiden_tailscale_canonical_loopback_port(&status(None, false)), None);
    assert_eq!(aiden_tailscale_canonical_loopback_port(&status(Some("http://127.0.0.1:43177/private"), false)), None);
    let mut web = BTreeMap::new();
    let mut malformed = BTreeMap::new();
    malformed.insert("/api/aiden/v1".to_owned(), handler(TARGET));
    web.insert("malformed authority".to_owned(), TailscaleWebListener { handlers: malformed, funnel: None });
    let mut second = BTreeMap::new();
    second.insert("/api/aiden/v1".to_owned(), handler("http://localhost:43179"));
    web.insert("second.example.ts.net:443".to_owned(), TailscaleWebListener { handlers: second, funnel: None });
    assert_eq!(
        aiden_tailscale_canonical_loopback_targets(&TailscaleStatus {
            tcp: BTreeMap::new(),
            web,
            allow_funnel: BTreeMap::new()
        }),
        vec![(TARGET.to_owned(), 43_177), ("http://localhost:43179".to_owned(), 43_179)]
    );
}

/// ts: Tailscale permits origin-only legacy targets for exact owned cleanup but never for connect
#[test]
fn tailscale_permits_origin_only_legacy_targets_for_exact_owned_cleanup_but_never_for_connect() {
    let legacy_target = "http://127.0.0.1:43177";
    let ownership = ownership(legacy_target);
    assert_eq!(
        plan_aiden_tailscale_connect(&status(None, false), legacy_target, None, false).unwrap_err(),
        "tailscale_target_invalid"
    );
    let disconnect =
        plan_aiden_tailscale_disconnect(&status(Some(legacy_target), false), legacy_target, Some(&ownership)).unwrap();
    assert_eq!(disconnect.action, RoutePlanAction::Clear);
    assert_eq!(
        disconnect.args.as_deref(),
        Some(["serve", "--https=443", "--set-path=/api/aiden/v1", "off"].map(str::to_owned).as_slice())
    );
}

/// ts: Tailscale rejects raw and encoded path/query/fragment aliases before URL normalization
#[test]
fn tailscale_rejects_raw_and_encoded_path_query_fragment_aliases_before_url_normalization() {
    for unsafe_target in [
        format!("{TARGET}/./"),
        format!("{TARGET}/../"),
        format!("{TARGET}/a/../"),
        format!("{TARGET}/%2e/"),
        format!("{TARGET}/%2e%2e/"),
        format!("{TARGET}/%2E%2E/"),
        format!("{TARGET}//"),
        format!("{TARGET}?"),
        format!("{TARGET}#"),
        format!("{TARGET}/?"),
        format!("{TARGET}/#"),
        format!("{TARGET}?probe=1"),
        format!("{TARGET}#probe"),
        "http://127.0.0.1:0/api/aiden/v1".to_owned(),
        "http://127.0.0.1:00001/api/aiden/v1".to_owned(),
        "http://127.0.0.1:65536/api/aiden/v1".to_owned(),
    ] {
        assert_eq!(
            plan_aiden_tailscale_connect(&status(None, false), &unsafe_target, None, false).unwrap_err(),
            "tailscale_target_invalid",
            "{unsafe_target}"
        );
        assert_eq!(
            plan_aiden_tailscale_disconnect(&status(None, false), &unsafe_target, None).unwrap_err(),
            "tailscale_target_invalid",
            "{unsafe_target}"
        );
    }
}

/// ts: Tailscale connect requires explicit TCP HTTPS capability while owned disconnect remains safe
#[test]
fn tailscale_connect_requires_explicit_tcp_https_capability_while_owned_disconnect_remains_safe() {
    let mut without_capability = TailscaleStatus { tcp: BTreeMap::new(), ..status(Some(TARGET), false) };
    without_capability.tcp.clear();
    let mut disabled_capability = status(Some(TARGET), false);
    disabled_capability.tcp.insert("443".to_owned(), TailscaleTcpListener { https: Some(false) });
    for unavailable in [&without_capability, &disabled_capability] {
        assert_eq!(
            plan_aiden_tailscale_connect(unavailable, TARGET, None, false).unwrap_err(),
            "tailscale_https_unavailable"
        );
        assert_eq!(
            plan_aiden_tailscale_connect(unavailable, TARGET, Some(&ownership(TARGET)), false).unwrap_err(),
            "tailscale_https_unavailable"
        );
        let disconnect = plan_aiden_tailscale_disconnect(unavailable, TARGET, Some(&ownership(TARGET))).unwrap();
        assert_eq!(disconnect.action, RoutePlanAction::Clear);
        assert_eq!(
            disconnect.args.as_deref(),
            Some(["serve", "--https=443", "--set-path=/api/aiden/v1", "off"].map(str::to_owned).as_slice())
        );
    }
    let connect = plan_aiden_tailscale_connect(&TailscaleStatus::default(), TARGET, None, true).unwrap();
    assert_eq!(connect.action, RoutePlanAction::Set);
    assert_eq!(
        connect.args.as_deref(),
        Some(["serve", "--https=443", "--set-path=/api/aiden/v1", TARGET].map(str::to_owned).as_slice())
    );
    assert_eq!(connect.ownership, Some(ownership(TARGET)));
    assert_eq!(
        plan_aiden_tailscale_connect(&disabled_capability, TARGET, None, true).unwrap_err(),
        "tailscale_https_unavailable"
    );
}

/// ts: Tailscale rejects malformed and noncanonical Web listener authorities
#[test]
fn tailscale_rejects_malformed_and_noncanonical_web_listener_authorities() {
    for authority in [
        "aiden-device.example.ts.net:0443",
        "aiden-device.example.ts.net:+443",
        "aiden-device.example.ts.net:443 ",
        "aiden-device.example.ts.net",
        "aiden-device.example.ts.net:not-a-port",
        "aiden-device.example.ts.net:0",
        "[aiden-device.example.ts.net]:443",
    ] {
        let mut web = BTreeMap::new();
        web.insert(authority.to_owned(), TailscaleWebListener { handlers: BTreeMap::new(), funnel: None });
        let mut tcp = BTreeMap::new();
        tcp.insert("443".to_owned(), TailscaleTcpListener { https: Some(true) });
        let malformed_status = TailscaleStatus { tcp, web, allow_funnel: BTreeMap::new() };
        assert_eq!(
            plan_aiden_tailscale_connect(&malformed_status, TARGET, None, false).unwrap_err(),
            "tailscale_route_conflict",
            "{authority}"
        );
        assert_eq!(
            plan_aiden_tailscale_disconnect(&malformed_status, TARGET, Some(&ownership(TARGET))).unwrap_err(),
            "tailscale_route_conflict",
            "{authority}"
        );
    }
}

/// ts: Tailscale rejects multiple canonical HTTPS listeners instead of selecting one
#[test]
fn tailscale_rejects_multiple_canonical_https_listeners_instead_of_selecting_one() {
    let mut web = BTreeMap::new();
    web.insert(
        "aiden-device.example.ts.net:443".to_owned(),
        TailscaleWebListener { handlers: BTreeMap::new(), funnel: None },
    );
    web.insert(
        "other-device.example.ts.net:443".to_owned(),
        TailscaleWebListener { handlers: BTreeMap::new(), funnel: None },
    );
    let mut tcp = BTreeMap::new();
    tcp.insert("443".to_owned(), TailscaleTcpListener { https: Some(true) });
    let multiple_listeners = TailscaleStatus { tcp, web, allow_funnel: BTreeMap::new() };
    assert_eq!(
        plan_aiden_tailscale_connect(&multiple_listeners, TARGET, None, false).unwrap_err(),
        "tailscale_route_conflict"
    );
    assert_eq!(
        plan_aiden_tailscale_disconnect(&multiple_listeners, TARGET, Some(&ownership(TARGET))).unwrap_err(),
        "tailscale_route_conflict"
    );
}

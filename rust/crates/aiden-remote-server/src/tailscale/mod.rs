//! The Tailscale controller for Remote Access (`aiden-remote-tailscale.ts`) and its pure Serve
//! route model (`aiden-remote-tailscale-route.ts`). The route model never resets unrelated
//! handlers and never enables or changes Funnel.

pub mod controller;
pub mod route;

pub use controller::{
    ConnectionStatus, ControllerOptions, ControllerRouteInspection, NodeStatus, PendingRouteOutcome,
    SystemTailscaleRunner, TailscaleCommandExecutor, TailscaleCommandRunner, TailscaleController,
    TailscaleOutcomeStore, TakeoverReview, normalize_dns_name, probe_loopback_health, resolve_tailscale_binary,
    serve_fingerprint, tailscale_binary_candidates, tailscale_command_error_code, with_route_lock,
};
pub use route::{
    AIDEN_REMOTE_BASE_PATH, CanonicalRouteSnapshot, RouteClassification, RoutePlan, RoutePlanAction, TailscaleHandler,
    TailscaleOwnership, TailscaleStatus, TailscaleTcpListener, TailscaleWebListener, aiden_ownership,
    aiden_tailscale_canonical_loopback_port, aiden_tailscale_canonical_loopback_targets,
    aiden_tailscale_canonical_route_snapshot, aiden_tailscale_funnel_on_443, aiden_tailscale_health_endpoint,
    classify_aiden_tailscale_route, plan_aiden_tailscale_connect, plan_aiden_tailscale_disconnect,
};

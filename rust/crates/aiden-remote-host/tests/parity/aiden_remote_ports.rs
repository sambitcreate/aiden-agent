//! port-of: main/services/aiden-remote-ports.test.ts

use aiden_profile::RuntimeProfileId::{Development, Production};
use aiden_remote_host::lan_ports::{
    DEVELOPMENT_LAN_PORT, PRODUCTION_LAN_PORT, default_lan_port, port_candidates_for_profile,
};

/// ts: production and development reserve disjoint Aiden Remote port ranges
#[test]
fn production_and_development_reserve_disjoint_aiden_remote_port_ranges() {
    let production = port_candidates_for_profile(Production, None);
    let development = port_candidates_for_profile(Development, None);
    assert_eq!(default_lan_port(Production), 49_220);
    assert_eq!(default_lan_port(Development), 50_220);
    assert_eq!(production[0], PRODUCTION_LAN_PORT);
    assert_eq!(development[0], DEVELOPMENT_LAN_PORT);
    assert_eq!(production.len(), 64);
    assert_eq!(development.len(), 64);
    assert!(!production.iter().any(|port| development.contains(port)));
    assert!(production[production.len() - 1] + 1 < development[0]);
}

/// ts: profile fallback candidates never enter the other profile's reserved range
#[test]
fn profile_fallback_candidates_never_enter_the_other_profile_s_reserved_range() {
    let custom = 51_000;
    let production = port_candidates_for_profile(Production, Some(custom));
    let development = port_candidates_for_profile(Development, Some(custom));
    assert_eq!(i64::from(production[0]), custom);
    assert_eq!(i64::from(development[0]), custom);
    assert_eq!(production[1], PRODUCTION_LAN_PORT);
    assert_eq!(development[1], DEVELOPMENT_LAN_PORT);
    assert!(!production.contains(&DEVELOPMENT_LAN_PORT));
    assert!(!development.contains(&PRODUCTION_LAN_PORT));
    assert_eq!(
        port_candidates_for_profile(Development, Some(i64::from(PRODUCTION_LAN_PORT) + 2))[0],
        DEVELOPMENT_LAN_PORT
    );
    assert_eq!(
        port_candidates_for_profile(Production, Some(i64::from(DEVELOPMENT_LAN_PORT) + 2))[0],
        PRODUCTION_LAN_PORT
    );
}

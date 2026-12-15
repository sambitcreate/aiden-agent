//! port-of: renderer/lib/device-grant.test.ts

use aiden_devices::client::DeviceGrantCache;
use aiden_devices::shared::DeviceStreamGrant;

/// ts: a grant is reused until it nears expiry, minted once for concurrent callers, and dropped when refused
#[test]
fn grant_reused_until_expiry_and_dropped_when_refused() {
    let mut cache = DeviceGrantCache::new(10_000);
    let mut mints = 0usize;
    let g1 = cache
        .get_or_mint(1_000, || {
            mints += 1;
            Ok(DeviceStreamGrant {
                origin: "http://127.0.0.1:52011".to_string(),
                token: format!("{}{}", "A".repeat(42), mints),
                expires_at: 61_000,
            })
        })
        .unwrap();
    let g2 = cache
        .get_or_mint(20_000, || {
            mints += 1;
            unreachable!()
        })
        .unwrap();
    assert_eq!(g1, g2);
    assert_eq!(mints, 1);

    // Near expiry -> re-mints
    let g3 = cache
        .get_or_mint(55_000, || {
            mints += 1;
            Ok(DeviceStreamGrant {
                origin: "http://127.0.0.1:52011".to_string(),
                token: format!("{}{}", "A".repeat(42), mints),
                expires_at: 115_000,
            })
        })
        .unwrap();
    assert_ne!(g1.token, g3.token);
    assert_eq!(mints, 2);

    // Dropped when refused
    cache.invalidate();
    let _g4 = cache
        .get_or_mint(56_000, || {
            mints += 1;
            Ok(DeviceStreamGrant {
                origin: "http://127.0.0.1:52011".to_string(),
                token: format!("{}{}", "A".repeat(42), mints),
                expires_at: 116_000,
            })
        })
        .unwrap();
    assert_eq!(mints, 3);
}

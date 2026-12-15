//! port-of: renderer/lib/device-grant.test.ts
//!
//! Port of `renderer/lib/device-grant.test.ts`.

use std::sync::Mutex;

use aiden_devices::client::DeviceGrantCache;
use aiden_devices::shared::DeviceStreamGrant;

/// ts: a grant is reused until it nears expiry, minted once for concurrent callers, and dropped when refused
#[test]
fn a_grant_is_reused_until_it_nears_expiry_minted_once_and_dropped_when_refused() {
    let minted = Mutex::new(0);
    let source = DeviceGrantCache::default();
    let get = |now: i64| {
        let grant = source.get_or_mint(now, || {
            let mut count = minted.lock().unwrap();
            *count += 1;
            Ok(DeviceStreamGrant {
                origin: "http://127.0.0.1:1".into(),
                token: format!("t{count}"),
                expires_at: now + 60_000,
            })
        });
        grant.unwrap().token
    };
    let (first, second) = std::thread::scope(|scope| {
        let other = scope.spawn(|| get(0));
        (get(0), other.join().unwrap())
    });
    assert_eq!((first.as_str(), second.as_str()), ("t1", "t1"));
    assert_eq!(*minted.lock().unwrap(), 1);

    assert_eq!(get(50_000), "t1", "ten seconds left is enough");
    assert_eq!(get(56_000), "t2", "renewed shortly before expiry");
    source.invalidate();
    assert_eq!(get(56_000), "t3");
}

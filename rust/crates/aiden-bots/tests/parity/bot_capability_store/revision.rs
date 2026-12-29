//! The revision of the catalog a Bot is created or saved with.

use super::*;

/// rust-only: a catalog that keeps what a Bot already holds has the revision of a plain one while nothing
/// changed, whatever ids a profile's key gives the Files choices. Main sorts them in two ways
/// (bot-capability-catalog-core.ts:610, bot-capability-bindings.ts:1576), so its two views differ for
/// about half of all profiles.
#[test]
fn keeping_a_bots_own_choices_does_not_change_the_catalogs_revision() {
    for key in 0..16u8 {
        let mint = create_bot_capability_opaque_id_mint(&[key; 32]).unwrap();
        let plain =
            build_bot_capability_catalog_snapshot_from_value(&inventory(), BotNoticeStatus::Pending, &mint).unwrap();
        let held = bind(&plain, &selection(&plain));
        let keeping = with_bot_capability_tombstones(&plain, &[held]).unwrap();
        assert_eq!(keeping.catalog.revision, plain.catalog.revision, "key {key}");
    }
}

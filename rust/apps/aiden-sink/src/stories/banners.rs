//! The composer's banner stack (`composer-banner-stack.tsx`): an attached pair and a detached one.

use aiden_icons::lucide;
use aiden_ui::components::banner_stack::{
    BannerGroup, BannerNoticeDetailsUi, BannerSlot, BannerStack, BannerSurface, BannerTone, ComposerBanner,
    banner_notice_text,
};
use aiden_ui::components::button::{Size, Variant as ButtonVariant};
use aiden_ui::{Pal, Type};
use rune::{El, row};

use super::{SinkState, btn, stack};
use crate::page::WORST;

impl SinkState {
    fn banner_details(&mut self) -> &mut BannerNoticeDetailsUi {
        &mut self.banner_details
    }
}

pub(super) fn composer_banners(s: &SinkState, p: &Pal, t: &Type) -> El {
    let small = |key: &str, label: &str, variant| btn(key, label).size(Size::Small).variant(variant).build(p, t);
    let notice = |key: &str, summary: &str, details: Option<&str>| {
        let ui = &s.banner_details;
        banner_notice_text(
            key,
            summary,
            details.map(str::to_owned),
            "View full notice details",
            ui,
            SinkState::banner_details,
            p,
            t,
        )
    };
    let missing = ComposerBanner::new("banner-folder")
        .tone(BannerTone::Warning)
        .icon(&lucide::TRIANGLE_ALERT)
        .title("Workspace folder missing")
        .body(notice(
            "banner-folder-notice",
            s.page.pick("The original workspace directory could not be found.", WORST.long_path),
            Some(s.page.pick("Select a replacement folder or restore the worktree to continue.", WORST.long_path)),
        ))
        .actions(
            row().items_center().gap(6.0).children([
                small("banner-choose", "Choose folder", ButtonVariant::Filled),
                btn("banner-dismiss", "Dismiss")
                    .size(Size::Small)
                    .variant(ButtonVariant::Transparent)
                    .icon(&lucide::X)
                    .icon_only()
                    .build(p, t),
            ]),
        );
    let queued = ComposerBanner::new("banner-queued").tone(BannerTone::Info).icon(&lucide::INFO).body(notice(
        "banner-queued-notice",
        s.page.pick("1 follow-up queued while this run finishes.", WORST.multilingual),
        None,
    ));
    let detached = ComposerBanner::new("banner-detached")
        .body(notice(
            "banner-detached-notice",
            s.page.pick("Detached banner for floating windows.", WORST.long_name),
            None,
        ))
        .actions(small("banner-clear", "Clear", ButtonVariant::Transparent));
    let reduced = s.reduced_motion();
    let attached = BannerStack::new("banners-attached")
        .reduced_motion(reduced)
        .slot(BannerSlot::banner(BannerGroup::Environment, missing))
        .slot(BannerSlot::banner(BannerGroup::Status, queued));
    let floating = BannerStack::new("banners-detached")
        .layout(BannerSurface::Detached)
        .reduced_motion(reduced)
        .slot(BannerSlot::banner(BannerGroup::Status, detached));
    stack(12.0, [attached, floating].into_iter().filter_map(|banners| banners.build(p, t)).collect())
}

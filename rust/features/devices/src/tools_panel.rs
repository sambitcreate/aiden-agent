//! Device tools drawer (`renderer/components/device-tools-panel.tsx`).

use aiden_devices::client::{DeviceControlsState, FoldPosture, FoldState};
use aiden_devices::shared::devices::DevicePlatform;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, Type};
use rune::{El, col, row, text};

/// Duo posture/stand UI state.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DuoUiState {
    pub sideways: bool,
    pub stand_pending: bool,
    pub stand: Option<String>,
    pub error: Option<String>,
}

/// Validates latitude (-90..=90) and longitude (-180..=180), both finite.
pub fn validate_location_coordinates(lat_str: &str, lon_str: &str) -> Result<(f64, f64), String> {
    let lat: f64 = lat_str.trim().parse().map_err(|_| "Latitude must be a number between -90 and 90.".to_owned())?;
    let lon: f64 = lon_str.trim().parse().map_err(|_| "Longitude must be a number between -180 and 180.".to_owned())?;
    if !lat.is_finite() || !(-90.0..=90.0).contains(&lat) {
        return Err("Latitude must be a finite number between -90 and 90.".to_owned());
    }
    if !lon.is_finite() || !(-180.0..=180.0).contains(&lon) {
        return Err("Longitude must be a finite number between -180 and 180.".to_owned());
    }
    Ok((lat, lon))
}

/// Label for Duo half-fold depending on upright ("Book") vs sideways ("Laptop").
pub fn half_fold_label(sideways: bool) -> &'static str {
    if sideways { "Laptop" } else { "Book" }
}

/// Renders the Device tools drawer for iOS Simulator or Android Emulator.
#[allow(clippy::too_many_arguments)]
pub fn device_tools_drawer(
    p: &Pal,
    t: &Type,
    platform: DevicePlatform,
    controls: &DeviceControlsState,
    duo: Option<&DuoUiState>,
    android_fold: Option<&FoldState>,
    android_fold_error: Option<&str>,
    lat: &str,
    lon: &str,
    push_bundle_id: &str,
) -> El {
    let mut root = col().key("device-tools-drawer").px(12.0).py(12.0).gap(10.0);

    if let Some(err) = &controls.last_error {
        root = root.child(text(err.clone()).font(t.small).color(p.text));
    }

    root = root.child(
        col().gap(4.0).child(text("Appearance").font(t.strong).color(p.text)).child(
            row()
                .gap(6.0)
                .child(Button::<()>::new("tools-light", "Light").variant(Variant::Muted).size(Size::Small).build(p, t))
                .child(Button::<()>::new("tools-dark", "Dark").variant(Variant::Muted).size(Size::Small).build(p, t)),
        ),
    );

    let loc_status = match validate_location_coordinates(lat, lon) {
        Ok((la, lo)) => format!("{la:.4}, {lo:.4}"),
        Err(e) => e,
    };
    root = root.child(
        col()
            .gap(4.0)
            .child(text("Location").font(t.strong).color(p.text))
            .child(text(loc_status).font(t.small).color(p.text2))
            .child(
                Button::<()>::new("tools-set-loc", "Set location")
                    .variant(Variant::Filled)
                    .size(Size::Small)
                    .build(p, t),
            ),
    );

    if platform == DevicePlatform::Ios {
        let mut push_box = col().gap(4.0).child(text("Push notification").font(t.strong).color(p.text));
        if push_bundle_id.trim().is_empty() {
            push_box =
                push_box.child(text("Enter an app bundle ID before sending a push.").font(t.small).color(p.text2));
        }
        push_box = push_box.child(
            Button::<()>::new("tools-send-push", "Send push")
                .variant(Variant::Filled)
                .size(Size::Small)
                .disabled(push_bundle_id.trim().is_empty())
                .build(p, t),
        );
        root = root.child(push_box);

        root = root.child(
            col().gap(4.0).child(text("Privacy").font(t.strong).color(p.text)).child(
                Button::<()>::new("tools-grant-perm", "Grant permission")
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .build(p, t),
            ),
        );

        root = root.child(
            col().gap(4.0).child(text("Biometrics").font(t.strong).color(p.text)).child(
                row()
                    .gap(6.0)
                    .child(
                        Button::<()>::new("tools-bio-match", "Match")
                            .variant(Variant::Muted)
                            .size(Size::Small)
                            .build(p, t),
                    )
                    .child(
                        Button::<()>::new("tools-bio-nomatch", "Non-match")
                            .variant(Variant::Muted)
                            .size(Size::Small)
                            .build(p, t),
                    ),
            ),
        );
    }

    if let Some(d) = duo {
        let mut duo_box = col()
            .gap(4.0)
            .child(text("Duo Posture").font(t.strong).color(p.text))
            .child(
                row()
                    .gap(6.0)
                    .child(
                        Button::<()>::new("duo-flat", "Flat")
                            .variant(Variant::Muted)
                            .size(Size::Small)
                            .disabled(d.stand_pending)
                            .build(p, t),
                    )
                    .child(
                        Button::<()>::new("duo-half", half_fold_label(d.sideways))
                            .variant(Variant::Muted)
                            .size(Size::Small)
                            .disabled(d.stand_pending)
                            .build(p, t),
                    )
                    .child(
                        Button::<()>::new("duo-folded", "Folded")
                            .variant(Variant::Muted)
                            .size(Size::Small)
                            .disabled(d.stand_pending)
                            .build(p, t),
                    ),
            )
            .child(text("Stand").font(t.strong).color(p.text))
            .child(
                row()
                    .gap(6.0)
                    .child(Button::<()>::new("duo-tent", "Tent").variant(Variant::Muted).size(Size::Small).build(p, t))
                    .child(Button::<()>::new("duo-peek", "Peek").variant(Variant::Muted).size(Size::Small).build(p, t)),
            );
        if let Some(err) = &d.error {
            duo_box = duo_box.child(text(err.clone()).font(t.small).color(p.text));
        }
        root = root.child(duo_box);
    }

    if let Some(af) = android_fold {
        let posture_label = match af.posture {
            FoldPosture::Closed => "closed",
            FoldPosture::HalfOpened => "half-opened",
            FoldPosture::Flat => "flat",
        };
        let mut fold_box = col()
            .gap(4.0)
            .child(text("Android Fold").font(t.strong).color(p.text))
            .child(text(format!("Fold posture: {posture_label}")).font(t.small).color(p.text2));
        if let Some(err) = android_fold_error {
            fold_box = fold_box.child(text(err.to_owned()).font(t.small).color(p.text));
        }
        root = root.child(fold_box);
    }

    root
}

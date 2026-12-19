//! port-of: main/services/studio-assets/image-validation-core.test.ts

use aiden_studio::{
    StudioAssetErrorCode, StudioAssetHolder, StudioAssetHolderKind, StudioAssetMediaType, StudioImageDimensionLimits,
    ValidatedStudioImage, holder_key, holder_key_parts, parse_holder_key, sniff_studio_image_type,
    validate_studio_image,
};

use crate::fixture::{jpeg_bytes, png_bytes, webp_bytes, webp_container_bytes};

/// ts: magic bytes decide the type; a mismatched declaration is rejected
#[test]
fn magic_bytes_decide_the_type_a_mismatched_declaration_is_rejected() {
    let png = png_bytes(640, 480, 0);
    assert_eq!(sniff_studio_image_type(&png), Some(StudioAssetMediaType::Png));
    assert_eq!(
        validate_studio_image(&png, Some("image/png"), StudioImageDimensionLimits::default()).unwrap(),
        ValidatedStudioImage { media_type: StudioAssetMediaType::Png, width: 640, height: 480 }
    );
    assert_eq!(
        validate_studio_image(&png, None, StudioImageDimensionLimits::default()).unwrap(),
        ValidatedStudioImage { media_type: StudioAssetMediaType::Png, width: 640, height: 480 }
    );
    let mismatch = validate_studio_image(&png, Some("image/jpeg"), StudioImageDimensionLimits::default()).unwrap_err();
    assert_eq!(mismatch.code, StudioAssetErrorCode::InvalidImage);
    assert_eq!(sniff_studio_image_type(b"<svg xmlns='http://www.w3.org/2000/svg'/>"), None);
    let gif_err =
        validate_studio_image(b"GIF89a", Some("image/gif"), StudioImageDimensionLimits::default()).unwrap_err();
    assert_eq!(gif_err.code, StudioAssetErrorCode::InvalidImage);
}

/// ts: valid JPEG and WebP images report their media type and dimensions
#[test]
fn valid_jpeg_and_webp_images_report_their_media_type_and_dimensions() {
    assert_eq!(
        validate_studio_image(&jpeg_bytes(320, 200), Some("image/jpeg"), StudioImageDimensionLimits::default(),)
            .unwrap(),
        ValidatedStudioImage { media_type: StudioAssetMediaType::Jpeg, width: 320, height: 200 }
    );
    assert_eq!(
        validate_studio_image(&webp_bytes(640, 360, false), Some("image/webp"), StudioImageDimensionLimits::default(),)
            .unwrap(),
        ValidatedStudioImage { media_type: StudioAssetMediaType::Webp, width: 640, height: 360 }
    );
    assert_eq!(
        validate_studio_image(&webp_bytes(480, 270, true), None, StudioImageDimensionLimits::default(),).unwrap(),
        ValidatedStudioImage { media_type: StudioAssetMediaType::Webp, width: 480, height: 270 }
    );
}

/// ts: a WebP container with no image chunk is rejected
#[test]
fn a_webp_container_with_no_image_chunk_is_rejected() {
    let no_image = webp_container_bytes(&[(b"EXIF", &[0u8; 8])]);
    assert_eq!(sniff_studio_image_type(&no_image), Some(StudioAssetMediaType::Webp));
    let err = validate_studio_image(&no_image, Some("image/webp"), StudioImageDimensionLimits::default()).unwrap_err();
    assert_eq!(err.code, StudioAssetErrorCode::InvalidImage);
}

/// ts: a recognized signature with broken structure is rejected
#[test]
fn a_recognized_signature_with_broken_structure_is_rejected() {
    let truncated = &png_bytes(10, 10, 0)[..40];
    let err = validate_studio_image(truncated, Some("image/png"), StudioImageDimensionLimits::default()).unwrap_err();
    assert_eq!(err.code, StudioAssetErrorCode::InvalidImage);

    let mut fake_webp = Vec::new();
    fake_webp.extend_from_slice(b"RIFF");
    fake_webp.extend_from_slice(&[4, 0, 0, 0]);
    fake_webp.extend_from_slice(b"WEBPVP8 ");
    assert_eq!(sniff_studio_image_type(&fake_webp), Some(StudioAssetMediaType::Webp));
    let err = validate_studio_image(&fake_webp, Some("image/webp"), StudioImageDimensionLimits::default()).unwrap_err();
    assert_eq!(err.code, StudioAssetErrorCode::InvalidImage);
}

/// ts: oversize dimensions are rejected before any decode
#[test]
fn oversize_dimensions_are_rejected_before_any_decode() {
    let err1 =
        validate_studio_image(&png_bytes(20_000, 2, 0), Some("image/png"), StudioImageDimensionLimits::default())
            .unwrap_err();
    assert_eq!(err1.code, StudioAssetErrorCode::TooLarge);

    let err2 =
        validate_studio_image(&png_bytes(5_000, 5_000, 0), Some("image/png"), StudioImageDimensionLimits::default())
            .unwrap_err();
    assert_eq!(err2.code, StudioAssetErrorCode::TooLarge);

    let err3 = validate_studio_image(
        &png_bytes(300, 300, 0),
        Some("image/png"),
        StudioImageDimensionLimits { max_edge: 256, max_pixels: 1_000_000 },
    )
    .unwrap_err();
    assert_eq!(err3.code, StudioAssetErrorCode::TooLarge);
}

/// ts: holder keys round-trip the ADR strings and reject unsafe holders
#[test]
fn holder_keys_round_trip_the_adr_strings_and_reject_unsafe_holders() {
    assert_eq!(
        holder_key(&StudioAssetHolder::new(StudioAssetHolderKind::Design, "project-1")).unwrap(),
        "design:project-1"
    );
    assert_eq!(
        holder_key(&StudioAssetHolder::new(StudioAssetHolderKind::ImagesRun, "run_42")).unwrap(),
        "images-run:run_42"
    );
    assert_eq!(
        parse_holder_key("images-workflow:wf.1").unwrap(),
        StudioAssetHolder::new(StudioAssetHolderKind::ImagesWorkflow, "wf.1")
    );
    for (kind, id) in [("bot", "b"), ("design", "../escape"), ("design", ""), ("design", "a:b")] {
        let err = holder_key_parts(kind, id).unwrap_err();
        assert_eq!(err.code, StudioAssetErrorCode::InvalidHolder, "{kind}:{id}");
    }
}

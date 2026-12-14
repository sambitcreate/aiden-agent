//! port-of: main/services/browser/credential-mask.test.ts

use aiden_browser::policies::{
    CREDENTIAL_MASK_GRAY, CREDENTIAL_MASK_PADDING, CssRect, PixelRect, css_rects_to_image_rects, paint_rects,
};

fn patterned(width: u32, height: u32) -> Vec<u8> {
    let mut data = vec![0u8; (width as usize) * (height as usize) * 4];
    for y in 0..height {
        for x in 0..width {
            let at = ((y * width + x) * 4) as usize;
            data[at] = (x % 251) as u8;
            data[at + 1] = (y % 251) as u8;
            data[at + 2] = 7;
            data[at + 3] = 200;
        }
    }
    data
}

fn pixel(width: u32, data: &[u8], x: u32, y: u32) -> [u8; 4] {
    let at = ((y * width + x) * 4) as usize;
    [data[at], data[at + 1], data[at + 2], data[at + 3]]
}

const GRAY: [u8; 4] = [CREDENTIAL_MASK_GRAY, CREDENTIAL_MASK_GRAY, CREDENTIAL_MASK_GRAY, 255];

/// ts: a field box on a 2x capture covers the field and its padding, and nothing else
#[test]
fn a_field_box_on_a_2x_capture_covers_the_field_and_its_padding_and_nothing_else() {
    let rects = css_rects_to_image_rects(
        &[CssRect { x: 50.0, y: 40.0, width: 100.0, height: 20.0 }],
        400.0,
        300.0,
        800,
        600,
        CREDENTIAL_MASK_PADDING,
    )
    .unwrap();
    let pad = (CREDENTIAL_MASK_PADDING as u32) * 2;
    assert_eq!(rects, vec![PixelRect { x: 100 - pad, y: 80 - pad, width: 200 + 2 * pad, height: 40 + 2 * pad }]);
    let mut bitmap = patterned(800, 600);
    paint_rects(800, 600, &mut bitmap, &rects, CREDENTIAL_MASK_GRAY).unwrap();
    for y in 80..120 {
        for x in 100..300 {
            assert_eq!(pixel(800, &bitmap, x, y), GRAY, "{x},{y}");
        }
    }
    assert_eq!(pixel(800, &bitmap, 100 - pad, 80 - pad), GRAY);
    assert_eq!(pixel(800, &bitmap, 100 - pad - 1, 100), [(100 - pad - 1) as u8, 100, 7, 200]);
    assert_eq!(pixel(800, &bitmap, 200, 120 + pad), [200, (120 + pad) as u8, 7, 200]);
}

/// ts: fractional boxes grow outward to whole pixels, so no edge column of the field survives
#[test]
fn fractional_boxes_grow_outward_to_whole_pixels_so_no_edge_column_of_the_field_survives() {
    let rects =
        css_rects_to_image_rects(&[CssRect { x: 10.4, y: 5.6, width: 20.3, height: 9.9 }], 100.0, 100.0, 150, 150, 0.0)
            .unwrap();
    let rect = rects[0];
    assert!(f64::from(rect.x) <= 10.4 * 1.5 && f64::from(rect.y) <= 5.6 * 1.5);
    assert!(f64::from(rect.x + rect.width) >= (10.4 + 20.3) * 1.5);
    assert!(f64::from(rect.y + rect.height) >= (5.6 + 9.9) * 1.5);
}

/// ts: boxes are clipped to the image and boxes outside it are dropped
#[test]
fn boxes_are_clipped_to_the_image_and_boxes_outside_it_are_dropped() {
    let rects = css_rects_to_image_rects(
        &[
            CssRect { x: -30.0, y: -30.0, width: 50.0, height: 50.0 },
            CssRect { x: 390.0, y: 290.0, width: 50.0, height: 50.0 },
            CssRect { x: 900.0, y: 10.0, width: 20.0, height: 20.0 },
            CssRect { x: 10.0, y: -200.0, width: 20.0, height: 20.0 },
        ],
        400.0,
        300.0,
        400,
        300,
        CREDENTIAL_MASK_PADDING,
    )
    .unwrap();
    let p = CREDENTIAL_MASK_PADDING as u32;
    assert_eq!(
        rects,
        vec![
            PixelRect { x: 0, y: 0, width: 20 + p, height: 20 + p },
            PixelRect { x: 390 - p, y: 290 - p, width: 10 + p, height: 10 + p },
        ]
    );
    let mut bitmap = patterned(400, 300);
    paint_rects(400, 300, &mut bitmap, &rects, CREDENTIAL_MASK_GRAY).unwrap();
    assert_eq!(pixel(400, &bitmap, 0, 0), GRAY);
    assert_eq!(pixel(400, &bitmap, 399, 299), GRAY);
}

/// ts: a downscaled capture maps boxes by the image's own size
#[test]
fn a_downscaled_capture_maps_boxes_by_the_images_own_size() {
    let rects = css_rects_to_image_rects(
        &[CssRect { x: 800.0, y: 100.0, width: 200.0, height: 40.0 }],
        1600.0,
        1000.0,
        1280,
        800,
        0.0,
    )
    .unwrap();
    assert_eq!(rects, vec![PixelRect { x: 640, y: 80, width: 160, height: 32 }]);
}

/// ts: an unreadable layout or position refuses instead of guessing
#[test]
fn an_unreadable_layout_or_position_refuses_instead_of_guessing() {
    assert!(css_rects_to_image_rects(&[], 0.0, 300.0, 10, 10, CREDENTIAL_MASK_PADDING).is_err());
    assert!(
        css_rects_to_image_rects(
            &[CssRect { x: f64::NAN, y: 0.0, width: 1.0, height: 1.0 }],
            10.0,
            10.0,
            10,
            10,
            CREDENTIAL_MASK_PADDING,
        )
        .is_err()
    );
    let mut short = vec![0u8; 15];
    assert!(paint_rects(2, 2, &mut short, &[], CREDENTIAL_MASK_GRAY).is_err());
}

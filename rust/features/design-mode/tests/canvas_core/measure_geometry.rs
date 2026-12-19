//! port-of: renderer/design/measure-geometry.test.ts

use aiden_design_core::inspect_values::DesignGaps;
use aiden_feature_design_mode::canvas_core::measure_geometry::{
    MeasureBox, MeasureSegment, clip_segment, measure_segments,
};
use pretty_assertions::assert_eq;

fn mbox(left: f64, top: f64, right: f64, bottom: f64) -> MeasureBox {
    MeasureBox { left, top, right, bottom }
}

/// ts: inside gives four segments from the element to the container's edges
#[test]
fn inside_gives_four_segments_from_the_element_to_the_containers_edges() {
    let segments = measure_segments(
        mbox(20.0, 10.0, 120.0, 60.0),
        mbox(0.0, 0.0, 200.0, 100.0),
        &DesignGaps::Inside { top: 10, right: 80, bottom: 40, left: 20 },
    );
    assert_eq!(
        segments,
        vec![
            MeasureSegment { x: 70.0, y: 0.0, length: 10.0, vertical: true, value: 10 },
            MeasureSegment { x: 70.0, y: 60.0, length: 40.0, vertical: true, value: 40 },
            MeasureSegment { x: 0.0, y: 35.0, length: 20.0, vertical: false, value: 20 },
            MeasureSegment { x: 120.0, y: 35.0, length: 80.0, vertical: false, value: 80 },
        ]
    );
}

/// ts: apart on both axes gives two segments through the shared band
#[test]
fn apart_on_both_axes_gives_two_segments_through_the_shared_band() {
    let both = measure_segments(
        mbox(0.0, 0.0, 100.0, 100.0),
        mbox(150.0, 130.0, 250.0, 200.0),
        &DesignGaps::Apart { horizontal: Some(50), vertical: Some(30) },
    );
    assert_eq!(
        both,
        vec![
            MeasureSegment { x: 100.0, y: 50.0, length: 50.0, vertical: false, value: 50 },
            MeasureSegment { x: 50.0, y: 100.0, length: 30.0, vertical: true, value: 30 },
        ]
    );

    let banded = measure_segments(
        mbox(0.0, 0.0, 100.0, 100.0),
        mbox(150.0, 50.0, 250.0, 200.0),
        &DesignGaps::Apart { horizontal: Some(50), vertical: None },
    );
    assert_eq!(banded, vec![MeasureSegment { x: 100.0, y: 75.0, length: 50.0, vertical: false, value: 50 }]);
}

/// ts: an overlapping axis gives no segment
#[test]
fn an_overlapping_axis_gives_no_segment() {
    assert_eq!(
        measure_segments(
            mbox(0.0, 0.0, 100.0, 100.0),
            mbox(50.0, 50.0, 150.0, 150.0),
            &DesignGaps::Apart { horizontal: None, vertical: None },
        ),
        vec![]
    );
}

/// ts: a segment outside the region clips to null, and one across its edge is cut
#[test]
fn a_segment_outside_the_region_clips_to_null_and_one_across_its_edge_is_cut() {
    let region = mbox(0.0, 0.0, 100.0, 100.0);
    assert_eq!(clip_segment(MeasureSegment { x: 150.0, y: 0.0, length: 50.0, vertical: true, value: 1 }, region), None);
    assert_eq!(
        clip_segment(MeasureSegment { x: 0.0, y: 120.0, length: 50.0, vertical: false, value: 1 }, region),
        None
    );
    assert_eq!(
        clip_segment(MeasureSegment { x: 50.0, y: 80.0, length: 50.0, vertical: true, value: 9 }, region),
        Some(MeasureSegment { x: 50.0, y: 80.0, length: 20.0, vertical: true, value: 9 })
    );
}

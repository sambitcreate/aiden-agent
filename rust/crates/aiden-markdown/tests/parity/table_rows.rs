//! rust-only: a table's rows are as high as main's (`renderer/components/markdown.tsx:72`).

use crate::support::{Doc, mount};

#[test]
fn a_table_row_is_as_high_as_its_line_its_padding_and_its_rule() {
    let h = mount(Doc { source: "| a | b |\n| - | - |\n| 1 | 2 |\n| 3 | 4 |\n| 5 | 6 |".into(), ..Doc::default() });
    let tops: Vec<f32> = h.all_by_role("row").iter().map(|row| row.info.rect[1]).collect();
    assert_eq!(tops.len(), 4);
    for rows in tops.windows(2) {
        // 15 px at 1.56, `py-1` twice, `border-b`; half a device pixel for rounding.
        assert!((rows[1] - rows[0] - (15.0 * 1.56 + 8.0 + 1.0)).abs() <= 0.25, "{tops:?}");
    }
}

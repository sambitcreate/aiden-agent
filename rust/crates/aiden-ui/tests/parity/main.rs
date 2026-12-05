//! Ported TS tests: one module per TS file (`mod <ts_stem_snake>;`), each starting with
//! `//! port-of: <ts path>` and `/// ts: <exact title>` above each test.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests fail loudly on missing elements")]

mod aiden_activity_mark;
mod appearance;
mod button_appearance_contract;
mod dialog_motion_contract;
mod focus_return;
mod input_modality;
mod layer_stack;
mod reduced_motion;
mod scrollbar_gutter_contract;
mod text_entry_focus_contract;
mod ui_info_hint;
mod ui_primitives;
mod use_presence;

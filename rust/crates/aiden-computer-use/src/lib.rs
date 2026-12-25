//! Headless Computer Use and Form Fill runtime (`main/services/computer-use/`,
//! `main/services/form-fill/`, `renderer/lib/accessibility-*`).

#![forbid(unsafe_code)]

pub mod access_gate;
pub mod accessibility;
pub mod binary;
pub mod contract;
pub mod controller;
pub mod driver;
pub mod fake_driver;
pub mod form_fill;
pub mod generation_gate;
pub mod host;
pub mod platform;
pub mod process_launcher;
pub mod safety;
pub mod session;
pub mod settings;
pub mod state_machine;
pub mod status;
pub mod tool;

//! `loopback-ports.ts`: the registry lives in [`aiden_core::loopback_ports`]; every Aiden service
//! shares that one.

pub use aiden_core::loopback_ports::{LoopbackPorts, PortRegistration, aiden_loopback_ports, register_listening_port};

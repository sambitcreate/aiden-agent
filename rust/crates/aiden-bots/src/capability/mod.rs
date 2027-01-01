//! Bot capability domain: `main/services/bot-capability-*.ts`.

pub mod abort;
pub mod authority;
pub mod authority_item;
mod binding_drift;
pub mod bindings;
pub mod catalog_core;
pub mod catalog_main;
pub mod connection_identity;
pub mod contracts;
pub mod credential_signatures_core;
pub mod errors;
pub mod incarnation_store;
pub mod inventory_ports;
pub mod inventory_support;
pub mod keychain_anchor;
pub mod linux_desktop_bus_environment;
mod model_identity;
pub mod secret_service_anchor;
pub mod shared;
pub mod state_checkpoint;
pub mod store;
pub mod store_core;

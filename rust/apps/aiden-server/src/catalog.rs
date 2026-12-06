//! `GET /models` and `GET /workspaces` for `aiden serve`: the shared projections live in
//! `aiden_remote_server::catalog` (the desktop Remote host serves the same ones); this module
//! binds [`RemoteModels`] to the server's [`ProviderBook`].

use std::sync::Arc;

pub use aiden_remote_server::catalog::Workspaces;
pub use aiden_remote_server::catalog::{RemoteModels as Models, project_workspace, workspace_revision};

use crate::runtime::ProviderBook;

/// [`Models`] over the server's provider book and `settings.json`.
pub fn models(providers: &ProviderBook) -> Models {
    let book = providers.clone();
    let settings = providers.clone();
    Models::new(Arc::new(move || book.all()), Arc::new(move || settings.settings()))
}

//! A workspace's files and Git (`/workspaces/{id}/files*`, `/workspaces/{id}/git/*`), and the
//! changes to the workspace itself. These read disks, start Git and wait for whatever runs in the
//! workspace to stop, so they run off the server's async threads: a slow push holds up one phone.

use std::sync::Arc;

use aiden_json::Value;
use aiden_remote_host::HostResult;
use aiden_remote_host::ports::GitPort;
use aiden_remote_proto::routes::{RouteLabel, RouteMatch};
use aiden_remote_proto::{Capability, ErrorCode};

use super::{Ctx, Request, Router, file_path_query, files_tree_query, management_key, read_json_body, required_header};
use crate::http::{self, Reply, endpoint_unavailable, require_no_query};

/// Runs `work` off the server's async threads. It goes on if the phone hangs up.
async fn off_thread<T: Send + 'static>(work: impl FnOnce() -> HostResult<T> + Send + 'static) -> HostResult<T> {
    tokio::task::spawn_blocking(work).await.unwrap_or_else(|_| {
        Err(aiden_remote_host::HostError::service(
            ErrorCode::InternalError,
            "Aiden could not complete this remote request.",
            500,
        ))
    })
}

/// One Git request, past its checks.
struct GitRequest {
    port: Arc<dyn GitPort>,
    device: String,
    workspace: String,
    body: Value,
}

impl GitRequest {
    fn read(&self, action: &str) -> HostResult<Value> {
        let Self { port, device, workspace, body } = self;
        match action {
            "review" => port.review(device, workspace),
            "diff" => port.diff(device, workspace, body),
            "branches" => port.branches(device, workspace),
            "push-capability" => port.push_capability(device, workspace),
            "compare" => port.compare(device, workspace, body),
            "comparison-diff" => port.comparison_diff(device, workspace, body),
            "worktrees" => port.worktrees(device, workspace),
            _ => Err(endpoint_unavailable()),
        }
    }

    async fn change(&self, action: &str, key: &str, revision: &str) -> HostResult<Value> {
        let Self { port, device, workspace, body } = self;
        match action {
            "branches" => port.create_branch(device, workspace, key, body).await,
            "checkout" => port.checkout(device, workspace, key, body).await,
            "commit" => port.commit(device, workspace, key, body).await,
            "push" => port.push(device, workspace, key, body).await,
            "worktrees" => port.create_worktree(device, workspace, key, body).await,
            "managed-worktree" => port.delete_managed_worktree(device, workspace, revision, key, body).await,
            _ => Err(endpoint_unavailable()),
        }
    }
}

impl Router {
    /// `PATCH` and `DELETE /workspaces/{id}`.
    pub(super) async fn change_workspace(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        query: &str,
        path: &str,
        workspace_id: String,
    ) -> HostResult<Reply> {
        require_no_query(query)?;
        ctx.route = RouteLabel::Workspace;
        let patch = match request.method.as_str() {
            "PATCH" => Some(read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?),
            _ => None,
        };
        self.authenticate(request, ctx, &[Capability::WorkspaceManage], path).await?;
        let port = self.extensions.workspaces.clone().ok_or_else(endpoint_unavailable)?;
        let revision = required_header(request, "if-match")?;
        match patch {
            Some(patch) => {
                let updated = off_thread(move || port.update(&workspace_id, &revision, &patch)).await?;
                self.json(request, 200, &updated)
            }
            None => {
                off_thread(move || port.remove(&workspace_id, &revision)).await?;
                Ok(http::empty_reply(204))
            }
        }
    }

    /// `GET /workspaces/{id}/files` and `.../files/by-path`, `GET` and `PUT /workspaces/{id}/files/{fileId}`.
    pub(super) async fn workspace_files(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        query: &str,
        path: &str,
        workspace_id: String,
        found: &RouteMatch,
    ) -> HostResult<Reply> {
        if found.spec.label == RouteLabel::WorkspaceFiles {
            ctx.route = RouteLabel::WorkspaceFiles;
            let tree = files_tree_query(query)?;
            let device = self.authenticate(request, ctx, &[Capability::FilesRead], path).await?;
            let port = self.extensions.files.clone().ok_or_else(endpoint_unavailable)?;
            let page = off_thread(move || match tree {
                None => port.list(&device.id, &workspace_id),
                Some((directory, cursor)) => {
                    port.children(&device.id, &workspace_id, directory.as_deref(), cursor.as_deref())
                }
            });
            return self.json(request, 200, &page.await?);
        }
        if found.spec.label == RouteLabel::WorkspaceFileByPath {
            ctx.route = RouteLabel::WorkspaceFileByPath;
            let file = file_path_query(query)?;
            let device = self.authenticate(request, ctx, &[Capability::FilesRead], path).await?;
            let port = self.extensions.files.clone().ok_or_else(endpoint_unavailable)?;
            let document = off_thread(move || port.read_by_path(&device.id, &workspace_id, &file)).await?;
            return self.json(request, 200, &document);
        }
        require_no_query(query)?;
        ctx.route = RouteLabel::WorkspaceFile;
        let file_id = found.param("fileId").unwrap_or_default().to_owned();
        let answer = if request.method == "PUT" {
            let body = self.read_file_upload(request, Capability::FilesWrite, &[]).await?;
            let device = self.authenticate(request, ctx, &[Capability::FilesWrite], path).await?;
            let port = self.extensions.files.clone().ok_or_else(endpoint_unavailable)?;
            off_thread(move || port.write(&device.id, &workspace_id, &file_id, &body)).await?
        } else {
            let device = self.authenticate(request, ctx, &[Capability::FilesRead], path).await?;
            let port = self.extensions.files.clone().ok_or_else(endpoint_unavailable)?;
            off_thread(move || port.read(&device.id, &workspace_id, &file_id)).await?
        };
        self.json(request, 200, &answer)
    }

    /// `/workspaces/{id}/git/{action}`.
    pub(super) async fn workspace_git(
        &self,
        request: &mut Request,
        ctx: &mut Ctx,
        query: &str,
        path: &str,
        workspace_id: String,
        found: &RouteMatch,
    ) -> HostResult<Reply> {
        ctx.route = RouteLabel::WorkspaceGit;
        let action = found.spec.template.rsplit('/').next().unwrap_or_default();
        // The OpenAPI grants: diff/compare/comparison-diff are `git:read` POSTs.
        let write = matches!(
            (action, request.method.as_str()),
            ("branches" | "checkout" | "commit" | "push" | "worktrees", "POST") | ("managed-worktree", "DELETE")
        );
        let read = matches!(
            (action, request.method.as_str()),
            ("review" | "branches" | "push-capability" | "worktrees", "GET")
                | ("diff" | "compare" | "comparison-diff", "POST")
        );
        if !(read || write) {
            self.authenticate(request, ctx, &[], path).await?;
            return Err(endpoint_unavailable());
        }
        require_no_query(query)?;
        let body = if request.method == "GET" {
            Value::Null
        } else {
            read_json_body(request, http::MAX_REQUEST_BODY_BYTES).await?
        };
        let required = if write { Capability::GitWrite } else { Capability::GitRead };
        let device = self.authenticate(request, ctx, &[required], path).await?;
        let port = self.extensions.git.clone().ok_or_else(endpoint_unavailable)?;
        let git = GitRequest { port, device: device.id, workspace: workspace_id, body };
        if read {
            let answer = off_thread(move || git.read(action)).await?;
            return self.json(request, 200, &answer);
        }
        let revision = if action == "managed-worktree" { required_header(request, "if-match")? } else { String::new() };
        let key = management_key(request)?;
        let runtime = tokio::runtime::Handle::current();
        let answer = off_thread(move || runtime.block_on(git.change(action, &key, &revision))).await?;
        self.json(request, 202, &answer)
    }
}

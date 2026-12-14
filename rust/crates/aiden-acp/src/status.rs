//! Project installer state onto the renderer-safe status shape (`main/services/acp/status.ts`).

use crate::installer::AcpRuntimeState;
use crate::shared::{AcpHarnessRuntimeStatus, AcpHarnessRuntimeView};

/// `projectRuntime`.
pub fn project_runtime(state: &AcpRuntimeState, download_host: Option<&str>) -> AcpHarnessRuntimeView {
    let host = download_host.filter(|h| !h.is_empty()).map(str::to_owned);
    match state {
        AcpRuntimeState::Unsupported { reason } => AcpHarnessRuntimeView {
            status: AcpHarnessRuntimeStatus::Unsupported,
            message: Some(reason.clone()),
            ..AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Unsupported)
        },
        AcpRuntimeState::NotInstalled { version, download_bytes, required_bytes } => AcpHarnessRuntimeView {
            status: AcpHarnessRuntimeStatus::NotInstalled,
            version: Some(version.clone()),
            download_bytes: Some(*download_bytes),
            required_bytes: Some(*required_bytes),
            download_host: host,
            ..AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::NotInstalled)
        },
        AcpRuntimeState::Installing { version, progress } => AcpHarnessRuntimeView {
            status: AcpHarnessRuntimeStatus::Installing,
            version: Some(version.clone()),
            phase: Some(progress.phase),
            received_bytes: progress.received_bytes,
            total_bytes: progress.total_bytes,
            ..AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installing)
        },
        AcpRuntimeState::Installed { version, .. } => AcpHarnessRuntimeView {
            status: AcpHarnessRuntimeStatus::Installed,
            version: Some(version.clone()),
            ..AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Installed)
        },
        AcpRuntimeState::UpdateAvailable { installed_version, version, download_bytes, required_bytes } => {
            AcpHarnessRuntimeView {
                status: AcpHarnessRuntimeStatus::UpdateAvailable,
                version: Some(version.clone()),
                installed_version: Some(installed_version.clone()),
                download_bytes: Some(*download_bytes),
                required_bytes: Some(*required_bytes),
                download_host: host,
                ..AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::UpdateAvailable)
            }
        }
        AcpRuntimeState::Failed { version, message, download_bytes, required_bytes } => AcpHarnessRuntimeView {
            status: AcpHarnessRuntimeStatus::Failed,
            version: Some(version.clone()),
            message: Some(message.clone()),
            download_bytes: Some(*download_bytes),
            required_bytes: Some(*required_bytes),
            download_host: host,
            ..AcpHarnessRuntimeView::with_status(AcpHarnessRuntimeStatus::Failed)
        },
    }
}

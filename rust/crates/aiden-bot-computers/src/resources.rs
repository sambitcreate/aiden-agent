//! Disk and memory resource checks (`main/services/bot-computers/resources.ts`).

use async_trait::async_trait;
use std::path::Path;

use crate::shared::format_harness_bytes;
use crate::types::{BotComputerError, BotComputerErrorCode};

pub use aiden_core::host_memory::{VmStatPages, available_memory_bytes, parse_vm_stat};

/// Bytes a directory tree occupies on disk (allocated blocks, never following symlinks) (`allocatedBytes`).
pub fn allocated_bytes(root: &Path, limit_entries: usize) -> u64 {
    let mut total = 0u64;
    let mut seen = 0usize;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            seen += 1;
            if seen > limit_entries {
                return total;
            }
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if meta.file_type().is_symlink() {
                continue;
            }
            #[cfg(unix)]
            let used = {
                use std::os::unix::fs::MetadataExt as _;
                let blocks = meta.blocks();
                if blocks > 0 { blocks.saturating_mul(512) } else { meta.len() }
            };
            #[cfg(not(unix))]
            let used = meta.len();
            total = total.saturating_add(used);
            if meta.is_dir() {
                stack.push(path);
            }
        }
    }
    total
}

/// Resource probe abstraction (`BotComputerResourceProbe`).
#[async_trait]
pub trait BotComputerResourceProbe: Send + Sync {
    async fn free_disk_bytes(&self, dir: &Path) -> Result<u64, String>;
    async fn available_memory_bytes(&self) -> Result<u64, String>;
}

/// Needs checked by [`require_resources`].
#[derive(Debug, Clone)]
pub struct ResourceNeeds<'a> {
    pub dir: &'a Path,
    pub disk_bytes: Option<u64>,
    pub memory_bytes: Option<u64>,
}

/// Check free disk and memory before Set up or VM start (`requireResources`).
pub async fn require_resources(
    probe: &dyn BotComputerResourceProbe,
    needs: ResourceNeeds<'_>,
) -> Result<(), BotComputerError> {
    if let Some(disk_bytes) = needs.disk_bytes
        && disk_bytes > 0
    {
        let free = probe.free_disk_bytes(needs.dir).await.map_err(|_| {
            BotComputerError::new(BotComputerErrorCode::LowDisk, "Aiden couldn't check this Mac's free disk space.")
        })?;
        if free < disk_bytes {
            return Err(BotComputerError::new(
                BotComputerErrorCode::LowDisk,
                format!(
                    "Bot computers need about {} of free disk space; this Mac has {}. Free up space and try again.",
                    format_harness_bytes(disk_bytes),
                    format_harness_bytes(free)
                ),
            ));
        }
    }
    if let Some(memory_bytes) = needs.memory_bytes
        && memory_bytes > 0
    {
        let available = probe.available_memory_bytes().await.map_err(|_| {
            BotComputerError::new(
                BotComputerErrorCode::LowMemory,
                "Aiden couldn't check this Mac's free memory, so it didn't start the computer.",
            )
        })?;
        if available < memory_bytes {
            return Err(BotComputerError::new(
                BotComputerErrorCode::LowMemory,
                format!(
                    "A Bot computer needs about {} of free memory; this Mac has {} free. Quit some apps or stop another Bot's computer.",
                    format_harness_bytes(memory_bytes),
                    format_harness_bytes(available)
                ),
            ));
        }
    }
    Ok(())
}

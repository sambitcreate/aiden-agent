//! Privacy-safe, export-only memory breakdown for local diagnostics and `manual` perf runs
//! (`W4-3`, extended with Rune's GPU residency ledger in `W5B-4`).
//!
//! Design invariants:
//! - **Export-only / zero steady-state cost:** nothing here runs in `poll()` or `view()`. Callers
//!   invoke [`collect_memory_breakdown`] or [`export_memory_breakdown_json`] explicitly on demand.
//! - **Closed `&'static str` keys only:** zero file paths, chat IDs, workspace names, prompts,
//!   URLs, or user-identifying strings can ever enter [`MemoryBreakdown`].
//! - **Domain separation (`MemoryDomain::GpuLogical`):** logical GPU texture/buffer residency from
//!   `rune::render::residency::residency_ledger_snapshot()` is reported in its own [`GpuResidencyLedger`]
//!   section and is NEVER summed into `total_accounted_bytes` (CPU/app/SQLite).
//! - **`procwatch` note:** `procwatch` is an internal Rune crate not re-exported by `rune` and not
//!   a direct dependency in `rust/apps/aiden-desktop/Cargo.toml` (manifest edits excluded in
//!   `W5B-4`); OS `phys_footprint`/`procwatch::Snapshot` remains a documented optional follow-up.

use std::path::Path;

use aiden_memory::MEMORY_DATABASE_FILENAME;
use aiden_protocol::{Attachment, ChatMessage};
use rune::render::residency::{LedgerSummary, OwnerResidency, ResourceOwner};

use crate::app::App;

/// Schema version for exported [`MemoryBreakdown`] payloads (`2` adds `gpu_residency`).
pub const MEMORY_BREAKDOWN_SCHEMA_VERSION: u32 = 2;

/// Closed `&'static str` row keys emitted by [`collect_memory_breakdown`].
pub const KEY_APP_TRANSCRIPTS: &str = "app.transcripts";
pub const KEY_APP_CHATS: &str = "app.chats";
pub const KEY_APP_IMAGES: &str = "app.images";
pub const KEY_APP_TERMINALS: &str = "app.terminals";
pub const KEY_NATIVE_STORAGE_SQLITE: &str = "native.storage.sqlite";

/// All closed CPU/storage row keys in canonical order.
pub const ALLOWED_KEYS: [&str; 5] =
    [KEY_APP_TRANSCRIPTS, KEY_APP_CHATS, KEY_APP_IMAGES, KEY_APP_TERMINALS, KEY_NATIVE_STORAGE_SQLITE];

/// Closed `&'static str` owner keys emitted inside [`GpuResidencyLedger::owners`], matching
/// `rune::render::residency::ResourceOwner::ALL` verbatim (zero paths/IDs/prompts).
pub const ALLOWED_GPU_RESIDENCY_KEYS: [&str; ResourceOwner::COUNT] = [
    "gpu_glyph_atlas",
    "cpu_glyph_atlas",
    "image_atlas",
    "layer_surfaces",
    "blur_surfaces",
    "native_surface_imports",
    "staging_rings",
    "instance_buffers",
];

/// Conservative per-cell estimate for terminal grid/scrollback rows when computing on-demand totals.
const BYTES_PER_TERMINAL_CELL: u64 = 16;

/// One privacy-safe memory accounting row (`&'static str` key + numeric totals only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct MemoryBreakdownRow {
    pub key: &'static str,
    pub bytes: u64,
    pub items: u64,
}

/// Numeric byte counters mirrored from Rune's `OwnerResidency`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct ResidencyCounters {
    pub allocated_bytes: u64,
    pub used_bytes: u64,
    pub pinned_bytes: u64,
    pub evictable_bytes: u64,
    pub in_flight_bytes: u64,
    pub allocations: u32,
}

impl From<OwnerResidency> for ResidencyCounters {
    fn from(o: OwnerResidency) -> Self {
        Self {
            allocated_bytes: o.allocated_bytes,
            used_bytes: o.used_bytes,
            pinned_bytes: o.pinned_bytes,
            evictable_bytes: o.evictable_bytes,
            in_flight_bytes: o.in_flight_bytes,
            allocations: o.allocations,
        }
    }
}

/// One closed-key owner row inside [`GpuResidencyLedger`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct GpuResidencyOwnerRow {
    pub key: &'static str,
    pub domain: &'static str,
    pub counters: ResidencyCounters,
}

/// On-demand snapshot of Rune's process-wide GPU/CPU resource residency ledger (`W5B-4`).
///
/// Always kept separate from [`MemoryBreakdown::total_accounted_bytes`] so logical GPU texture
/// sizes are never mixed with CPU heap or OS private RSS.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct GpuResidencyLedger {
    pub tracking_enabled: bool,
    pub window_count: usize,
    pub shared_handle_count: usize,
    pub device_epoch: Option<u64>,
    pub gpu_logical: ResidencyCounters,
    pub cpu_heap: ResidencyCounters,
    pub owners: Vec<GpuResidencyOwnerRow>,
}

impl GpuResidencyLedger {
    /// Converts a Rune [`LedgerSummary`] into a closed-key, privacy-safe export struct.
    #[must_use]
    pub fn from_ledger_summary(summary: &LedgerSummary, tracking_enabled: bool) -> Self {
        let owners = ResourceOwner::ALL
            .into_iter()
            .map(|owner| GpuResidencyOwnerRow {
                key: owner.as_str(),
                domain: owner.domain().as_str(),
                counters: ResidencyCounters::from(summary.owner(owner)),
            })
            .collect();
        Self {
            tracking_enabled,
            window_count: summary.window_count,
            shared_handle_count: summary.shared_handle_count,
            device_epoch: summary.device_epoch,
            gpu_logical: ResidencyCounters::from(summary.gpu_logical),
            cpu_heap: ResidencyCounters::from(summary.cpu_heap),
            owners,
        }
    }

    /// Reads Rune's current process-wide residency ledger on demand (zero background threads or
    /// per-frame overhead when tracking is disabled).
    #[must_use]
    pub fn capture() -> Self {
        let tracking_enabled = rune::render::residency::residency_tracking_enabled();
        let summary = rune::render::residency::residency_ledger_snapshot();
        Self::from_ledger_summary(&summary, tracking_enabled)
    }
}

/// On-demand reconciled memory breakdown across Aiden's major desktop subsystems plus Rune's
/// GPU/CPU residency ledger.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct MemoryBreakdown {
    pub schema_version: u32,
    pub total_accounted_bytes: u64,
    pub rows: Vec<MemoryBreakdownRow>,
    pub gpu_residency: GpuResidencyLedger,
}

impl MemoryBreakdown {
    /// Constructs a reconciled breakdown whose `total_accounted_bytes` equals the sum of its CPU
    /// / storage `rows` (never including `gpu_residency.gpu_logical`).
    #[must_use]
    pub fn from_rows(rows: Vec<MemoryBreakdownRow>) -> Self {
        Self::from_rows_with_gpu_residency(rows, GpuResidencyLedger::capture())
    }

    /// Constructs a reconciled breakdown with an explicit [`GpuResidencyLedger`] snapshot.
    #[must_use]
    pub fn from_rows_with_gpu_residency(rows: Vec<MemoryBreakdownRow>, gpu_residency: GpuResidencyLedger) -> Self {
        let total_accounted_bytes = rows.iter().fold(0u64, |acc, row| acc.saturating_add(row.bytes));
        Self { schema_version: MEMORY_BREAKDOWN_SCHEMA_VERSION, total_accounted_bytes, rows, gpu_residency }
    }

    /// Looks up a row by its exact closed static key.
    #[must_use]
    pub fn row(&self, key: &str) -> Option<MemoryBreakdownRow> {
        self.rows.iter().copied().find(|row| row.key == key)
    }

    /// Serializes the breakdown as pretty JSON containing only static keys and numeric counts.
    #[must_use]
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_owned())
    }
}

/// Collects an on-demand, privacy-safe memory breakdown from `app`.
///
/// Never called during frames or idle polls. Returns strictly closed `&'static str` keys and
/// numeric byte/item counts.
#[must_use]
pub fn collect_memory_breakdown(app: &App) -> MemoryBreakdown {
    let transcripts = measure_transcripts(app);
    let chats = measure_chats(app);
    let images = measure_images(app);
    let terminals = measure_terminals(app);
    let sqlite = measure_sqlite(&app.paths.user_data, &app.paths.config_dir);
    MemoryBreakdown::from_rows(vec![transcripts, chats, images, terminals, sqlite])
}

/// Exports [`collect_memory_breakdown`] as JSON on demand (zero paths, IDs, or prompts).
#[must_use]
pub fn export_memory_breakdown_json(app: &App) -> String {
    collect_memory_breakdown(app).to_json()
}

fn attachment_bytes(att: &Attachment) -> u64 {
    let text_bytes = att.text.as_deref().map_or(0, str::len);
    let data_bytes = att.data.as_deref().map_or(0, str::len);
    let url_bytes = att.url.as_deref().map_or(0, str::len);
    let meta = att.id.len() + att.name.len() + att.mime_type.len() + std::mem::size_of::<Attachment>();
    (text_bytes + data_bytes + url_bytes + meta) as u64
}

fn message_bytes(msg: &ChatMessage) -> u64 {
    let mut total = std::mem::size_of::<ChatMessage>() as u64;
    total = total.saturating_add(msg.id.len() as u64);
    total = total.saturating_add(msg.content.len() as u64);
    if let Some(reasoning) = &msg.reasoning {
        total = total.saturating_add(reasoning.len() as u64);
    }
    if let Some(model) = &msg.model {
        total = total.saturating_add(model.len() as u64);
    }
    if let Some(attachments) = &msg.attachments {
        for att in attachments {
            total = total.saturating_add(attachment_bytes(att));
        }
    }
    total
}

fn measure_transcripts(app: &App) -> MemoryBreakdownRow {
    let mut bytes = 0u64;
    for msg in &app.transcript.messages {
        bytes = bytes.saturating_add(message_bytes(msg));
    }
    if let Some(text) = &app.transcript.streaming_text {
        bytes = bytes.saturating_add(text.len() as u64);
    }
    if let Some(reasoning) = &app.transcript.streaming_reasoning {
        bytes = bytes.saturating_add(reasoning.len() as u64);
    }
    for att in &app.transcript.streaming_artifacts {
        bytes = bytes.saturating_add(attachment_bytes(att));
    }
    bytes = bytes.saturating_add((app.transcript_ui.visual_states.len() * 128) as u64);
    MemoryBreakdownRow { key: KEY_APP_TRANSCRIPTS, bytes, items: app.transcript.messages.len() as u64 }
}

fn measure_chats(app: &App) -> MemoryBreakdownRow {
    let mut bytes = 0u64;
    for chat in &app.sidebar.chats {
        bytes = bytes.saturating_add(
            (std::mem::size_of_val(chat) + chat.id.len() + chat.title.len() + chat.workspace_id.len()) as u64,
        );
    }
    for ws in &app.sidebar.workspaces {
        bytes = bytes.saturating_add((std::mem::size_of_val(ws) + ws.id.len() + ws.name.len()) as u64);
    }
    for (k, v) in &app.known_titles {
        bytes = bytes.saturating_add((k.len() + v.len()) as u64);
    }
    bytes = bytes.saturating_add(app.composer.edit.text.len() as u64);
    for att in &app.composer.attachments {
        bytes = bytes.saturating_add(attachment_bytes(att));
    }
    MemoryBreakdownRow { key: KEY_APP_CHATS, bytes, items: app.sidebar.chats.len() as u64 }
}

fn measure_images(app: &App) -> MemoryBreakdownRow {
    let stats = app.shell_cores.image_budget.stats();
    let svg_count = app.shell_cores.svg_previews.borrow().len();
    let bytes = (stats.total_bytes as u64).saturating_add((svg_count * 4096) as u64);
    MemoryBreakdownRow { key: KEY_APP_IMAGES, bytes, items: (stats.entry_count + svg_count) as u64 }
}

fn measure_terminals(app: &App) -> MemoryBreakdownRow {
    let mut bytes = 0u64;
    for pane in app.terminal.all_panes() {
        let (cols, lines) = pane.with_screen(|vt| (u64::from(vt.cols()), vt.all_lines_count() as u64));
        bytes = bytes.saturating_add(cols.saturating_mul(lines).saturating_mul(BYTES_PER_TERMINAL_CELL));
    }
    MemoryBreakdownRow { key: KEY_APP_TERMINALS, bytes, items: app.terminal.all_panes().count() as u64 }
}

fn file_size_with_wal(db_path: &Path) -> (u64, u64) {
    let mut total = 0u64;
    let mut files = 0u64;
    let main_os = db_path.as_os_str();
    let mut wal = main_os.to_os_string();
    wal.push("-wal");
    let mut shm = main_os.to_os_string();
    shm.push("-shm");
    for candidate in [db_path, Path::new(&wal), Path::new(&shm)] {
        if let Ok(meta) = std::fs::metadata(candidate)
            && meta.is_file()
        {
            total = total.saturating_add(meta.len());
            files = files.saturating_add(1);
        }
    }
    (total, files)
}

fn measure_sqlite(user_data: &Path, config_dir: &Path) -> MemoryBreakdownRow {
    let candidates = [
        config_dir.join("memory").join(MEMORY_DATABASE_FILENAME),
        user_data.join("memory").join(MEMORY_DATABASE_FILENAME),
        user_data.join("storage.sqlite"),
    ];
    let mut bytes = 0u64;
    let mut items = 0u64;
    for (idx, path) in candidates.iter().enumerate() {
        if idx == 1 && candidates[0] == candidates[1] {
            continue;
        }
        let (b, f) = file_size_with_wal(path);
        bytes = bytes.saturating_add(b);
        items = items.saturating_add(f);
    }
    MemoryBreakdownRow { key: KEY_NATIVE_STORAGE_SQLITE, bytes, items }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_protocol::ChatRole;

    #[test]
    fn memory_breakdown_exports_only_closed_static_keys_with_zero_paths_ids_or_prompts() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let user_data = tmp.path().join("Users-secret-alice-profile");
        let config_dir = tmp.path().join("secret-config-dir");
        let mem_dir = config_dir.join("memory");
        std::fs::create_dir_all(&mem_dir).expect("create memory dir");
        std::fs::write(mem_dir.join(MEMORY_DATABASE_FILENAME), vec![0u8; 4096]).expect("write sqlite");
        std::fs::write(mem_dir.join(format!("{MEMORY_DATABASE_FILENAME}-wal")), vec![0u8; 1024]).expect("write wal");

        let sqlite_row = measure_sqlite(&user_data, &config_dir);
        assert_eq!(sqlite_row.key, KEY_NATIVE_STORAGE_SQLITE);
        assert_eq!(sqlite_row.bytes, 5120);
        assert_eq!(sqlite_row.items, 2);

        let secret_msg = ChatMessage {
            id: "chat-secret-id-999".to_owned(),
            role: ChatRole::User,
            content: "TOP_SECRET_PROMPT_TEXT /Users/alice/private-repo".into(),
            created_at: 1_000.0,
            model: None,
            reasoning: Some("PRIVATE_REASONING_TRACE".into()),
            provider_failure: None,
            attachments: None,
            skill: None,
            hook_blocked: None,
            timeline: None,
            turn_stats: None,
            extra: Default::default(),
        };
        let transcript_row =
            MemoryBreakdownRow { key: KEY_APP_TRANSCRIPTS, bytes: message_bytes(&secret_msg), items: 1 };
        let breakdown = MemoryBreakdown::from_rows(vec![
            transcript_row,
            MemoryBreakdownRow { key: KEY_APP_CHATS, bytes: 256, items: 2 },
            MemoryBreakdownRow { key: KEY_APP_IMAGES, bytes: 1_048_576, items: 1 },
            MemoryBreakdownRow { key: KEY_APP_TERMINALS, bytes: 65_536, items: 1 },
            sqlite_row,
        ]);

        // Reconciled total equals exact sum of row bytes.
        let sum: u64 = breakdown.rows.iter().map(|r| r.bytes).sum();
        assert_eq!(breakdown.total_accounted_bytes, sum);

        // Keys match exact closed &'static str allowlist (CPU/storage + GPU residency ledger).
        let keys: Vec<&str> = breakdown.rows.iter().map(|r| r.key).collect();
        assert_eq!(keys, ALLOWED_KEYS);
        let gpu_keys: Vec<&str> = breakdown.gpu_residency.owners.iter().map(|r| r.key).collect();
        assert_eq!(gpu_keys, ALLOWED_GPU_RESIDENCY_KEYS);

        // Serialized JSON leaks zero paths, chat IDs, workspace names, or prompt strings.
        let json = breakdown.to_json();
        for forbidden in [
            "Users-secret-alice-profile",
            "secret-config-dir",
            "chat-secret-id-999",
            "TOP_SECRET_PROMPT_TEXT",
            "PRIVATE_REASONING_TRACE",
            "/Users/",
            "memory-v1.sqlite",
            "private-repo",
        ] {
            assert!(!json.contains(forbidden), "exported memory breakdown leaked `{forbidden}`:\n{json}");
        }
    }

    #[test]
    fn gpu_residency_ledger_maps_closed_owners_without_mixing_gpu_logical_into_cpu_total() {
        let mut ledger = rune::render::residency::ResidencyLedger::new();
        let mut win = rune::render::residency::WindowResidency::new(3, 7);
        win.owners[ResourceOwner::GpuGlyphAtlas.index()].add_pinned(2 * 1024 * 1024, 1024 * 1024, 2);
        win.owners[ResourceOwner::ImageAtlas.index()].add_evictable(4 * 1024 * 1024, 3 * 1024 * 1024, 1);
        win.owners[ResourceOwner::CpuGlyphAtlas.index()].add_pinned(512 * 1024, 256 * 1024, 1);
        ledger.record_window(win);

        let summary = ledger.aggregate();
        assert!(summary.check_invariants());
        let gpu_ledger = GpuResidencyLedger::from_ledger_summary(&summary, true);
        assert!(gpu_ledger.tracking_enabled);
        assert_eq!(gpu_ledger.window_count, 1);
        assert_eq!(gpu_ledger.device_epoch, Some(3));
        assert_eq!(gpu_ledger.gpu_logical.allocated_bytes, 6 * 1024 * 1024);
        assert_eq!(gpu_ledger.gpu_logical.evictable_bytes, 4 * 1024 * 1024);
        assert_eq!(gpu_ledger.cpu_heap.allocated_bytes, 512 * 1024);

        let gpu_keys: Vec<&str> = gpu_ledger.owners.iter().map(|o| o.key).collect();
        assert_eq!(gpu_keys, ALLOWED_GPU_RESIDENCY_KEYS);

        // Domain separation: `total_accounted_bytes` MUST equal only CPU/app/SQLite rows, never GPU logical bytes.
        let breakdown = MemoryBreakdown::from_rows_with_gpu_residency(
            vec![MemoryBreakdownRow { key: KEY_APP_IMAGES, bytes: 1024, items: 1 }],
            gpu_ledger,
        );
        assert_eq!(breakdown.schema_version, MEMORY_BREAKDOWN_SCHEMA_VERSION);
        assert_eq!(breakdown.total_accounted_bytes, 1024);
        assert_eq!(breakdown.gpu_residency.gpu_logical.allocated_bytes, 6 * 1024 * 1024);
    }
}

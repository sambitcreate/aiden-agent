//! port-of: main/services/bot-computers/resources.test.ts

use std::path::Path;

use aiden_bot_computers::resources::{
    BotComputerResourceProbe, ResourceNeeds, VmStatPages, allocated_bytes, available_memory_bytes, parse_vm_stat,
    require_resources,
};
use aiden_bot_computers::types::BotComputerErrorCode;
use async_trait::async_trait;

const VM_STAT: &str = r#"Mach Virtual Memory Statistics: (page size of 16384 bytes)
Pages free:                               80000.
Pages active:                            612345.
Pages inactive:                          400000.
Pages speculative:                        12000.
Pages throttled:                              0.
Pages wired down:                        210000.
Pages purgeable:                          44288.
"Translation faults":                1234567890.
Pages copy-on-write:                   12345678.
Pages zero filled:                    987654321.
Pages reactivated:                      1234567.
Pages purged:                            123456.
File-backed pages:                       300000.
Anonymous pages:                         700000.
Pages stored in compressor:              150000.
Pages occupied by compressor:             50000.
Decompressions:                          100000.
Compressions:                            200000.
Pageins:                                3000000.
Pageouts:                                  1000.
Swapins:                                      0.
Swapouts:                                     0.
"#;

/// ts: available memory is free plus inactive plus purgeable pages
#[test]
fn available_memory_is_free_plus_inactive_plus_purgeable_pages() {
    let pages = parse_vm_stat(VM_STAT).expect("parse vm_stat");
    assert_eq!(pages, VmStatPages { page_size: 16_384, free: 80_000, inactive: 400_000, purgeable: 44_288 });
    assert_eq!(available_memory_bytes(pages), (80_000 + 400_000 + 44_288) * 16_384);
    let err = parse_vm_stat("Mach Virtual Memory Statistics:\nPages free: 1.\n").unwrap_err();
    assert!(err.contains("page size"), "{err}");
}

struct FakeProbe {
    free_disk: u64,
    memory: Result<u64, String>,
}

#[async_trait]
impl BotComputerResourceProbe for FakeProbe {
    async fn free_disk_bytes(&self, _dir: &Path) -> Result<u64, String> {
        Ok(self.free_disk)
    }

    async fn available_memory_bytes(&self) -> Result<u64, String> {
        self.memory.clone()
    }
}

/// ts: too little disk or memory is refused with a message the person can act on
#[tokio::test]
async fn too_little_disk_or_memory_is_refused_with_a_message_the_person_can_act_on() {
    let low_disk = FakeProbe { free_disk: 10_000_000_000, memory: Ok(64_000_000_000) };
    let err = require_resources(
        &low_disk,
        ResourceNeeds { dir: Path::new("/"), disk_bytes: Some(80_000_000_000), memory_bytes: None },
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, BotComputerErrorCode::LowDisk);
    assert!(err.message.contains("80.0 GB"), "{}", err.message);

    let low_mem = FakeProbe { free_disk: 500_000_000_000, memory: Ok(4_000_000_000) };
    let err = require_resources(
        &low_mem,
        ResourceNeeds { dir: Path::new("/"), disk_bytes: None, memory_bytes: Some(8 * 1024 * 1024 * 1024) },
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, BotComputerErrorCode::LowMemory);
    assert!(err.message.contains("stop another Bot's computer"), "{}", err.message);

    let missing_vm_stat = FakeProbe { free_disk: 500_000_000_000, memory: Err("vm_stat missing".to_owned()) };
    let err = require_resources(
        &missing_vm_stat,
        ResourceNeeds { dir: Path::new("/"), disk_bytes: None, memory_bytes: Some(1) },
    )
    .await
    .unwrap_err();
    assert_eq!(err.code, BotComputerErrorCode::LowMemory);

    let ok_probe = FakeProbe { free_disk: 500_000_000_000, memory: Ok(64_000_000_000) };
    require_resources(
        &ok_probe,
        ResourceNeeds {
            dir: Path::new("/"),
            disk_bytes: Some(80_000_000_000),
            memory_bytes: Some(8 * 1024 * 1024 * 1024),
        },
    )
    .await
    .expect("sufficient resources");
}

/// ts: disk use counts allocated blocks and never follows symlinks out of the tree
#[test]
fn disk_use_counts_allocated_blocks_and_never_follows_symlinks_out_of_the_tree() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("big"), vec![1u8; 2 * 1024 * 1024]).unwrap();
    let base_dir = root.path().join("vms").join("aiden-base");
    std::fs::create_dir_all(&base_dir).unwrap();
    std::fs::write(base_dir.join("disk.img"), vec![1u8; 256 * 1024]).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.path(), root.path().join("link")).unwrap();
    let used = allocated_bytes(root.path(), 20_000);
    assert!(used >= 256 * 1024, "the written file counts: {used}");
    assert!(used < 2 * 1024 * 1024, "the symlinked directory does not: {used}");
}

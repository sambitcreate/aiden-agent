//! Deleting a Bot on `aiden serve` takes everything it had with it (`deleteEffects` in
//! `packages/cli/src/bot-durable.ts:693-717`), also what an earlier version of this server kept.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::time::Duration;

use serde_json::json;

use crate::serve_parity::bot::routine_turns::Host;
use crate::serve_parity::bot::setup::managed_home;
use crate::serve_parity::bot::shared_store::old_exchange;
use crate::serve_parity::support::temp_dir;

async fn delete(host: &Host, bot_id: &str) -> Result<serde_json::Value, String> {
    host.bots.command(&["delete".into(), bot_id.to_owned()]).await
}

fn write(file: &Path, text: &str) {
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

/// rust-only: only what this server made in `bots/<id>` goes. What a link there points to, another Bot's
/// folder and a file it never made stay
#[tokio::test(flavor = "multi_thread")]
async fn a_deleted_bots_old_files_go_with_it() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let bots = host.dir.join("bots");
    let (other, noted) = (host.add_bot("Eve").await, host.add_bot("Bo").await);
    let mine = host.dir.join("mine");
    write(&mine.join("photo.txt"), "Mine.");
    for id in [&host.bot_id, &other, &noted] {
        assert!(id.starts_with("bot:"), "{id}");
        write(&bots.join(id).join("workspace/garden/plan.txt"), "Paint the shed.");
        write(&bots.join(id).join("memory.md"), "Likes tea.\n");
        symlink(&mine, bots.join(id).join("workspace/mine")).unwrap();
    }
    write(&bots.join(&noted).join("letter.txt"), "Dear Bo");
    host.leave_old_session(old_exchange("before", "Hi", "Hello").to_vec(), json!({}));
    let home = managed_home(&host.dir, &host.bot_id);

    // An id no Bot has names no folder, also on a disk that does not tell the two apart.
    let _ = delete(&host, &host.bot_id.to_uppercase()).await.unwrap();
    assert!(bots.join(&host.bot_id).join("workspace/garden/plan.txt").exists());

    let _ = delete(&host, &host.bot_id).await.unwrap();
    assert!(!bots.join(&host.bot_id).exists() && !host.old_session_file().exists() && !home.exists());
    assert_eq!(fs::read_to_string(mine.join("photo.txt")).unwrap(), "Mine.");
    assert!(bots.join(&other).join("memory.md").exists());

    let _ = delete(&host, &noted).await.unwrap();
    let left: Vec<_> = fs::read_dir(bots.join(&noted)).unwrap().map(|entry| entry.unwrap().file_name()).collect();
    assert_eq!(left, ["letter.txt"]);

    // The folder itself is a link: it is somebody else's.
    fs::rename(bots.join(&other), host.dir.join("elsewhere")).unwrap();
    symlink(host.dir.join("elsewhere"), bots.join(&other)).unwrap();
    let _ = delete(&host, &other).await.unwrap();
    assert!(host.dir.join("elsewhere/workspace/garden/plan.txt").exists());
    host.close().await;
}

/// rust-only: when one of these files can't be removed the person is told, and the next start goes on
#[tokio::test(flavor = "multi_thread")]
async fn a_deletion_waits_for_old_files_that_cannot_be_removed() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let folder = host.dir.join("bots").join(&host.bot_id);
    write(&folder.join("workspace/plan.txt"), "Paint the shed.");
    host.leave_old_session(Vec::new(), json!({}));
    let sessions = host.old_session_file().parent().unwrap().to_owned();
    let may_change = |dir: &Path, may: bool| {
        fs::set_permissions(dir, fs::Permissions::from_mode(if may { 0o700 } else { 0o500 })).unwrap();
    };
    for locked in [&sessions, &folder.join("workspace")] {
        may_change(locked, false);
        let refused = delete(&host, &host.bot_id).await.unwrap_err();
        assert!(refused.contains("could not be removed"), "{refused}");
        may_change(locked, true);
    }
    assert!(host.bots.get_bot(&host.bot_id).unwrap().is_none(), "the Bot itself is gone at once");
    assert!(folder.join("workspace/plan.txt").exists());

    host.bots.stop().await;
    let serve = host.serve().await;
    let gone = async {
        while folder.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), gone).await.expect("the restarted server finishes it");
    assert!(!host.old_session_file().exists());
    serve.stop().await;
    host.close().await;
}

/// main reads no such file when it deletes a Bot (bot-durable.ts:693-717). Until then a Bot whose limits
/// can't be read does nothing (`limits.rs`).
#[tokio::test(flavor = "multi_thread")]
async fn a_damaged_file_of_old_limits_does_not_keep_a_bot() {
    let tmp = temp_dir();
    let host = Host::open(tmp.path()).await;
    let grants = host.dir.join("authority").join("bot-grants.json");
    let meta = host.dir.join("bot-service").join("bot-meta.json");
    for (damaged, other) in [(&grants, &meta), (&meta, &grants)] {
        let bot_id = host.add_bot("Eve").await;
        let folder = host.dir.join("bots").join(&bot_id);
        write(&folder.join("memory.md"), "Likes tea.\n");
        fs::write(damaged, "{").unwrap();
        fs::write(other, json!({ (bot_id.clone()): { "readOnly": true }, "bot:other": {} }).to_string()).unwrap();
        let deleted = delete(&host, &bot_id).await.unwrap();
        assert_eq!(deleted["deleted"], json!(true));
        assert!(host.bots.get_bot(&bot_id).unwrap().is_none() && !folder.exists());
        assert_eq!(fs::read_to_string(damaged).unwrap(), "{");
        let left: serde_json::Value = serde_json::from_slice(&fs::read(other).unwrap()).unwrap();
        assert_eq!(left, json!({ "bot:other": {} }));
        let pending = aiden_bot_runtime::bot_session_service::bot_session_deletion_pending(&host.dir, &bot_id);
        assert_eq!(pending, Ok(false));
    }
    host.close().await;
}

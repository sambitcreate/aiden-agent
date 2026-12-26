use std::sync::mpsc::channel;

use aiden_bot_runtime::harness_host::bot_directory_name;
use aiden_bots::delivery::{BotDeliveryAppendInput, BotDeliveryRow, FnPublication};

use super::*;

const BOT: &str = "bot:ada";

/// rust-only: a message to the person that is being saved while its Bot is deleted is waited for before
/// the Bot's folder goes. Main's CLI forgets the deliveries only after that (bot-durable.ts:705-712), and
/// the late write then failed the deletion or left a folder behind
#[tokio::test(flavor = "multi_thread")]
async fn a_message_saved_during_the_deletion_leaves_nothing_behind() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().canonicalize().unwrap();
    let env = EnvSnapshot::from_pairs(Vec::<(String, String)>::new());
    let bots = Arc::new(CliBots::create(&dir, DaemonChats::new(&dir), &env).unwrap());
    bots.host.bind(&bots);
    let folder = dir.join("bots").join(bot_directory_name(BOT).unwrap());
    fs::create_dir_all(&folder).unwrap();

    let (saving, held) = channel();
    let (release, released) = channel::<()>();
    let released = Mutex::new(released);
    let log = bots.deliveries.log();
    let write = std::thread::spawn(move || {
        let publication = FnPublication::new(None, move || {
            let _ = saving.send(());
            // Ends once the other side is dropped.
            let _ = released.lock().unwrap().recv_timeout(Duration::from_secs(20));
            Ok(())
        });
        let row = BotDeliveryRow { bot_id: BOT.to_owned(), dedupe_key: "digest".to_owned(), ..Default::default() };
        log.append(BotDeliveryAppendInput { row, stamp_now: true }, Some(&publication)).map(drop)
    });
    held.recv_timeout(Duration::from_secs(20)).unwrap();

    let service = bots.bot_service.clone();
    let deleting = tokio::spawn(async move { service.delete_bot(BOT).await });
    // Time enough to remove the folder, if the deletion did not wait.
    for _ in 0..60 {
        if !folder.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    drop(release);
    deleting.await.unwrap().unwrap();
    write.join().unwrap().unwrap();
    assert!(!folder.exists());
    bots.stop().await;
}

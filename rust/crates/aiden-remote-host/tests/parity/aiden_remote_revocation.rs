//! port-of: main/services/aiden-remote-revocation.test.ts

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_remote_host::HostError;
use aiden_remote_host::revocation::{DeviceResource, RevocationResources, revoke_runtime_device};
use aiden_remote_host::state::DeviceType;
use aiden_remote_host::streams::journal::{empty_snapshot, merge_journal};
use aiden_remote_host::streams::{StreamOptions, StreamService, StreamState};

use crate::support::{Fixture, MemStorage, TestDeps, default_doc};

#[derive(Default)]
struct Recorder(Mutex<Vec<String>>);

impl DeviceResource for Recorder {
    fn revoke_device(&self, device_id: &str) {
        self.0.lock().unwrap().push(device_id.to_owned());
    }
}

/// ts: runtime revocation is durable, cleans device resources, retries persistence, and preserves device B
#[tokio::test]
async fn runtime_revocation_is_durable_cleans_device_resources_retries_persistence_and_preserves_device_b() {
    let storage = Arc::new(MemStorage::default());
    *storage.stored.lock().unwrap() = default_doc(4, None);
    let state = Fixture::from_parts(storage, Arc::new(TestDeps::new(1_000, None)), true);
    state.registry.initialize().await.unwrap();
    let device_a = state.issue("Personal iPhone", DeviceType::Iphone, "1").await;
    let device_b = state.issue("Travel iPhone", DeviceType::Iphone, "1").await;

    let stream_snapshot = Arc::new(Mutex::new(empty_snapshot()));
    let archive = Arc::new(Mutex::new(empty_snapshot()));
    let fail_stream_save = Arc::new(AtomicBool::new(false));
    let denied = Arc::new(Mutex::new(Vec::<String>::new()));
    let deps = state.deps.clone();
    let now = Arc::new(move || deps.now.load(Ordering::SeqCst));
    let mut options = StreamOptions::new(
        now.clone(),
        Arc::new(|_, _| true),
        Arc::new({
            let denied = denied.clone();
            move |id, decision, _, _| {
                denied.lock().unwrap().push(format!(
                    "{id}:{}",
                    if decision == aiden_remote_proto::dto::ApprovalDecision::Deny { "deny" } else { "allow" }
                ));
                true
            }
        }),
    );
    options.persist = Some(Arc::new({
        let (fail, archive, snapshot) = (fail_stream_save.clone(), archive.clone(), stream_snapshot.clone());
        move |write| {
            let (fail, archive, snapshot) = (fail.clone(), archive.clone(), snapshot.clone());
            Box::pin(async move {
                if fail.load(Ordering::SeqCst) {
                    return Err(HostError::msg("stream disk unavailable"));
                }
                if let Some(next) = write.archive {
                    *archive.lock().unwrap() = next;
                }
                let merged = merge_journal(&archive.lock().unwrap(), &write.live)?;
                *snapshot.lock().unwrap() = merged;
                Ok(())
            })
        }
    }));
    let streams = StreamService::new(options).unwrap();
    let owner_a = streams.create(&device_a.device.id, "stream-a", "chat-a", "turn-a").unwrap();
    owner_a
        .send("chat:approval", &aiden_json::json!({ "approvalId": "approval-a", "summary": "Write a file" }))
        .unwrap();
    streams.create(&device_b.device.id, "stream-b", "chat-b", "turn-b").unwrap();
    streams.settle_persistence().await.unwrap();

    let chats = Recorder::default();
    let owners = Recorder::default();
    let resources = RevocationResources {
        state: &state.registry,
        streams: Some(&streams),
        chats: Some(&chats),
        workspace_owners: &owners,
    };

    fail_stream_save.store(true, Ordering::SeqCst);
    // An open reader knows it at once, also while its client reads too slowly to be asked for more.
    let read = |device: &str, stream: &str| streams.open_events(device, stream, 0, false).unwrap();
    let readers = [read(&device_a.device.id, "stream-a"), read(&device_b.device.id, "stream-b")];
    assert!(readers.iter().all(|reader| !reader.is_closed()));
    let error = revoke_runtime_device(&resources, &device_a.device.id).await.unwrap_err();
    assert_eq!(readers.map(|reader| reader.is_closed()), [true, false]);
    assert!(error.to_string().contains("stream disk unavailable"));
    assert!(state.registry.authenticate(&device_a.credential).await.unwrap().unwrap().revoked);
    assert!(!state.registry.authenticate(&device_b.credential).await.unwrap().unwrap().revoked);
    assert!(streams.status(&device_a.device.id, "stream-a").is_err());
    assert_eq!(streams.status(&device_b.device.id, "stream-b").unwrap().state, StreamState::Queued);
    assert_eq!(*chats.0.lock().unwrap(), vec![device_a.device.id.clone()]);
    assert_eq!(*owners.0.lock().unwrap(), vec![device_a.device.id.clone()]);
    assert_eq!(*denied.lock().unwrap(), vec!["approval-a:deny".to_owned()]);

    fail_stream_save.store(false, Ordering::SeqCst);
    state.set_now(1_001);
    assert!(!revoke_runtime_device(&resources, &device_a.device.id).await.unwrap());
    let saved = stream_snapshot.lock().unwrap().clone();
    let device_ids: Vec<&str> = saved
        .get("streams")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|s| s.get("deviceId").and_then(Value::as_str).unwrap())
        .collect();
    assert!(!device_ids.contains(&device_a.device.id.as_str()));
    assert!(device_ids.contains(&device_b.device.id.as_str()));

    let mut restarted_options = StreamOptions::new(now, Arc::new(|_, _| false), Arc::new(|_, _, _, _| false));
    restarted_options.snapshot = Some(saved);
    let restarted = StreamService::new(restarted_options).unwrap();
    assert!(restarted.status(&device_a.device.id, "stream-a").is_err());
    assert_eq!(restarted.status(&device_b.device.id, "stream-b").unwrap().state, StreamState::Interrupted);
}

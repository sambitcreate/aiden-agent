use super::*;
use crate::engine::DEFAULT_COMPACTION_SETTINGS;
use aiden_agent_testkit::{FauxModel, memory_session, model_with_window, reply, text_reply};

#[test]
fn vcc_engine_clamps_default_budgets_even_when_llm_defaults_fit() {
    let llm =
        feasible_settings_for_engine(DEFAULT_COMPACTION_SETTINGS, 40_960.0, CompactionEngine::Llm).expect("llm fits");
    assert_eq!(llm.reserve_tokens, 16_384.0);
    assert_eq!(llm.keep_recent_tokens, 20_000.0);

    let vcc =
        feasible_settings_for_engine(DEFAULT_COMPACTION_SETTINGS, 40_960.0, CompactionEngine::Vcc).expect("vcc clamps");
    assert_eq!(vcc.reserve_tokens, 10_240.0);
    assert_eq!(vcc.keep_recent_tokens, 15_360.0);

    // On a 6-token window, explicit reserve=2/keep=2 fits on LLM, but VCC clamps reserve to
    // floor(6 / 4) = 1 < 2 and fails with INSUFFICIENT_RESERVE.
    let tiny = CompactionSettings { enabled: true, reserve_tokens: 2.0, keep_recent_tokens: 2.0 };
    assert!(feasible_settings_for_engine(tiny, 6.0, CompactionEngine::Llm).is_ok());
    assert_eq!(feasible_settings_for_engine(tiny, 6.0, CompactionEngine::Vcc).unwrap_err(), INSUFFICIENT_RESERVE);
}

#[tokio::test]
async fn vcc_coordinator_clamps_effective_threshold_on_40960_window() {
    // On a 40 960-token window with default settings:
    // - LLM keeps reserve=16 384 / keepRecent=20 000 -> threshold = 24 576 (25 000 triggers).
    // - VCC clamps to reserve=10 240 / keepRecent=15 360 -> threshold = 30 720 (25 000 does
    //   NOT trigger; 31 000 DOES trigger locally and writes a "vcc" checkpoint).
    let build = |engine: CompactionEngine| async move {
        let model = FauxModel::with_model(model_with_window(40_960.0), Vec::new());
        model.set_summaries(vec![reply("## Goal\nllm-summary\n\n## Next Steps\n1. Continue.", StopReason::Stop)]);
        let session = memory_session("chat-vcc-clamp");
        // Seed >25 000 tokens of distinct history so both LLM (keep 20 000) and VCC (keep 15 360)
        // have compressible turns before the kept tail.
        for turn in 0..30 {
            let at = 1_000.0 + f64::from(turn) * 10.0;
            let ask = format!(
                "Task {turn}: inspect module_{turn}.rs and verify invariant_{turn}. {}",
                format!("Section {turn} records unique row_{turn}_a and checksum_{turn}. ").repeat(40)
            );
            session.append_message(&AgentMessage::user_text(ask, at)).await.unwrap();
            let mut ans = text_reply(&format!(
                "Completed module_{turn}.rs check {turn}. {}",
                format!("Confirmed invariant_{turn} with value_{turn}. ").repeat(40)
            ));
            ans.timestamp = at + 1.0;
            session.append_message(&AgentMessage::Assistant(ans)).await.unwrap();
        }
        let coordinator = Coordinator::new(CoordinatorOptions {
            session: session.clone(),
            runtime: Arc::new(model.clone()),
            model: model.model(),
            thinking_level: Some("off".to_owned()),
            settings: DEFAULT_COMPACTION_SETTINGS,
            provider_retry: ProviderRetry::default(),
            clock: aiden_agent_testkit::clock(),
            ids: aiden_agent_testkit::ids(),
            on_event: None,
        })
        .expect("coordinator")
        .with_engine_checked(engine)
        .expect("engine checked")
        .with_local_compiler(crate::vcc::local_compiler(|text| text.to_owned()));
        (coordinator, session, model)
    };

    let mut at_25k = text_reply("Under VCC threshold, over LLM threshold.");
    at_25k.usage.input = 25_000.0;
    at_25k.usage.total_tokens = 25_000.0;
    at_25k.timestamp = 5_000.0;

    let (llm, _llm_session, llm_model) = build(CompactionEngine::Llm).await;
    assert_eq!(llm.effective_settings().reserve_tokens, 16_384.0);
    assert_eq!(llm.effective_settings().keep_recent_tokens, 20_000.0);
    let llm_check = llm.trigger_automatic(&at_25k, &[]).await.expect("llm check");
    assert!(llm_check.compacted, "25 000 > 24 576 triggers LLM compaction");
    assert!(!llm_model.completions().is_empty(), "LLM asked the model for a summary");

    let (vcc, vcc_session, vcc_model) = build(CompactionEngine::Vcc).await;
    assert_eq!(vcc.effective_settings().reserve_tokens, 10_240.0);
    assert_eq!(vcc.effective_settings().keep_recent_tokens, 15_360.0);
    let vcc_under = vcc.trigger_automatic(&at_25k, &[]).await.expect("vcc under check");
    assert!(!vcc_under.compacted, "25 000 <= 30 720 stays under clamped VCC threshold");
    assert!(vcc_model.completions().is_empty());

    let mut at_31k = text_reply("Over VCC threshold.");
    at_31k.usage.input = 31_000.0;
    at_31k.usage.total_tokens = 31_000.0;
    at_31k.timestamp = 6_000.0;
    let vcc_over = vcc.trigger_automatic(&at_31k, &[]).await.expect("vcc over check");
    assert!(vcc_over.compacted, "31 000 > 30 720 triggers VCC compaction: {:?}", vcc_over.error_message);
    assert!(vcc_model.completions().is_empty(), "VCC never asks the model for a summary");
    let branch = vcc_session.branch().await.expect("branch");
    let engines: Vec<&str> = branch
        .iter()
        .filter_map(|entry| match &entry.kind {
            EntryKind::Compaction { details, .. } => details.as_ref()?.get("engine")?.as_str(),
            _ => None,
        })
        .collect();
    assert_eq!(engines, vec!["vcc"]);
}

//! Rust-only checks for the Agent Slider's step shortcuts (master plan 8.1(1)): `agentSlider.next`
//! and `agentSlider.previous` move the open chat to the neighbouring stop that can run, skipping
//! stops without a model, and a busy chat does not step. `renderer/lib/agent-slider-view.test.ts`
//! owns the step-target semantics (ported in `aiden-provider-prefs`); this checks that the models
//! feature's command handlers reach them and that the commands are on the v0.1 surface.

use aiden_feature_models::fake::{FakeModelsHost, provider, stop};
use aiden_feature_models::feature::ModelsFeature;
use aiden_feature_models::host::ModelSelection;
use aiden_feature_models::popover::step_agent_slider;
use aiden_kernel::Kernel;
use aiden_keymap::{CommandId, CommandSurface};
use aiden_provider_prefs::agent_slider_view::AgentSliderSettings;

const CONFIGURED: [&str; 4] = ["fast-model", "mid-model", "smart-model", "other-model"];

fn slider_host(provider_id: &str, model: &str) -> FakeModelsHost {
    let mut host = FakeModelsHost::with_providers(vec![
        provider("acme", "Acme Cloud", "https://acme.invalid/v1", &CONFIGURED, false, true),
        provider("local", "LM Studio", "http://127.0.0.1:1234/v1", &["local-model"], false, false),
    ]);
    host.slider = Some(AgentSliderSettings {
        stops: vec![
            stop("fast", "Fast", Some(("acme", "fast-model")), None),
            // Offline: its model is not in the provider's inventory, so a step passes it.
            stop("offline", "Offline", Some(("acme", "retired-model")), None),
            stop("balanced", "Balanced", Some(("acme", "mid-model")), None),
            stop("smart", "Smart", Some(("acme", "smart-model")), Some("high")),
        ],
        home_stop_id: "balanced".into(),
    });
    host.selection = ModelSelection { provider_id: provider_id.into(), model: model.into(), thinking_level: None };
    host
}

fn picks(host: &FakeModelsHost) -> Vec<(String, String, Option<String>)> {
    host.stops.clone()
}

fn kernel() -> Kernel<FakeModelsHost> {
    let mut builder = Kernel::builder(CommandSurface::v0_1());
    builder.with_feature(&ModelsFeature).unwrap();
    builder.build().unwrap()
}

#[test]
fn a_step_moves_to_the_neighbouring_stop_that_can_run() {
    let mut host = slider_host("acme", "mid-model");
    step_agent_slider(&mut host, 1);
    assert_eq!(picks(&host), vec![("acme".into(), "smart-model".into(), Some("high".into()))]);
    step_agent_slider(&mut host, -1);
    // Back past the unavailable stop to Balanced.
    assert_eq!(
        picks(&host),
        vec![("acme".into(), "smart-model".into(), Some("high".into())), ("acme".into(), "mid-model".into(), None)]
    );

    let mut host = slider_host("acme", "fast-model");
    step_agent_slider(&mut host, -1);
    assert!(picks(&host).is_empty(), "nothing before the first stop");
    step_agent_slider(&mut host, 1);
    assert_eq!(picks(&host), vec![("acme".into(), "mid-model".into(), None)], "the offline stop is skipped");
}

#[test]
fn a_busy_chat_does_not_step() {
    let mut host = slider_host("acme", "mid-model");
    host.busy = true;
    step_agent_slider(&mut host, 1);
    assert!(picks(&host).is_empty());

    let mut host = slider_host("acme", "mid-model");
    host.busy = true;
    let kernel = kernel();
    let mut tx = rune::Tx::default();
    assert!(!kernel.commands.dispatch(CommandId::AgentSliderNext, &mut host, &mut tx));
    assert!(picks(&host).is_empty());
}

#[test]
fn a_chat_in_custom_steps_to_its_home_stop() {
    let mut host = slider_host("acme", "other-model");
    step_agent_slider(&mut host, 1);
    assert_eq!(picks(&host), vec![("acme".into(), "smart-model".into(), Some("high".into()))]);
    step_agent_slider(&mut host, -1);
    assert_eq!(
        picks(&host),
        vec![("acme".into(), "smart-model".into(), Some("high".into())), ("acme".into(), "mid-model".into(), None)]
    );
}

#[test]
fn the_models_feature_dispatches_both_step_shortcuts_to_the_slider() {
    let kernel = kernel();
    assert!(kernel.commands.is_available(CommandId::AgentSliderNext));
    assert!(kernel.commands.is_available(CommandId::AgentSliderPrevious));

    let mut host = slider_host("acme", "fast-model");
    let mut tx = rune::Tx::default();
    assert!(kernel.commands.dispatch(CommandId::AgentSliderNext, &mut host, &mut tx));
    assert_eq!(picks(&host), vec![("acme".into(), "mid-model".into(), None)]);
    assert!(kernel.commands.dispatch(CommandId::AgentSliderPrevious, &mut host, &mut tx));
    assert_eq!(
        picks(&host),
        vec![("acme".into(), "mid-model".into(), None), ("acme".into(), "fast-model".into(), None)]
    );
}

#[test]
fn with_no_slider_the_step_shortcuts_are_not_available() {
    let mut host = FakeModelsHost::with_providers(vec![provider(
        "acme",
        "Acme Cloud",
        "https://acme.invalid/v1",
        &CONFIGURED,
        false,
        true,
    )]);
    host.selection = ModelSelection { provider_id: "acme".into(), model: "mid-model".into(), thinking_level: None };
    let kernel = kernel();
    let mut tx = rune::Tx::default();
    assert!(!kernel.commands.can_run(CommandId::AgentSliderNext, &host), "there is no slider to step");
    assert!(!kernel.commands.dispatch(CommandId::AgentSliderNext, &mut host, &mut tx));
    assert!(picks(&host).is_empty());
}

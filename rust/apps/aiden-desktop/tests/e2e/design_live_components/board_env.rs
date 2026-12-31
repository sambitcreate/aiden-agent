//! The board runs the person's own code (their Vite config and components), so it gets no key of
//! their model providers (`launchEnv` in `design-canvas/main.ts`).

use aiden_e2e::AppHarness;

use super::{allow_board, on_big_stack, one_board_at_a_time, open_components_chat, options, pick_component};

#[test]
fn the_board_runs_without_the_model_providers_keys() {
    let _turn = one_board_at_a_time();
    on_big_stack(|| {
        let mut app = AppHarness::launch(
            options()
                .with_env("OPENROUTER_API_KEY", "or-e2e")
                .with_env("AWS_BEARER_TOKEN_BEDROCK", "bedrock-e2e")
                .with_env("GH_TOKEN", "gh-e2e"),
        );
        super::seed_components(app.workspace_dir());
        let seen = app.workspace_dir().join("board-env.json");
        let config = app.workspace_dir().join("vite.config.ts");
        let text = std::fs::read_to_string(&config).expect("the fixture's config");
        let dump = format!(
            "import {{ writeFileSync }} from \"node:fs\";\n{text}\nwriteFileSync({:?}, JSON.stringify(process.env));\n",
            seen.display().to_string()
        );
        std::fs::write(&config, dump).expect("the config writes what it sees");
        open_components_chat(&mut app, "Board environment");
        pick_component(&mut app, "Primary");
        allow_board(&mut app);
        let seen = std::fs::read_to_string(&seen).expect("the board's environment");
        assert!(seen.contains("gh-e2e"), "a tool's own token stays");
        assert!(seen.contains(r#""TERM":"dumb""#), "nobody types to the board");
        for key in ["or-e2e", "bedrock-e2e"] {
            assert!(!seen.contains(key), "{key} reached the board");
        }
    });
}

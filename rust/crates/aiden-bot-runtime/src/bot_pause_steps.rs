//! Ordered post-pause cleanup steps (`main/services/bot-runtime/bot-pause-steps.ts`).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

/// One post-pause step (`BotPauseStep`).
#[derive(Clone)]
pub struct BotPauseStep {
    pub run: Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send>> + Send + Sync>,
    /// When `true`, started in order after prior steps finish, but not awaited by `pause`.
    pub background: bool,
}

/// Run `steps` in order; a failing step is reported via `on_error` and later steps still run.
pub async fn run_bot_pause_steps(
    bot_id: &str,
    steps: &[BotPauseStep],
    on_error: Arc<dyn Fn(&str, &str) + Send + Sync>,
) {
    for step in steps {
        let fut = (step.run)(bot_id.to_owned());
        let bot = bot_id.to_owned();
        let on_err = Arc::clone(&on_error);
        if step.background {
            tokio::spawn(async move {
                if let Err(err) = fut.await {
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_err(&bot, &err)));
                }
            });
        } else if let Err(err) = fut.await {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| on_err(&bot, &err)));
        }
    }
}

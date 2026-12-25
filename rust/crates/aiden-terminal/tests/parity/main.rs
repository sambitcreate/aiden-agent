mod ghostty_terminal_core;
mod ghostty_terminal_key_codes;
mod ghostty_terminal_surface;
mod hosted_terminals;
mod opencode_pty_daemon;
mod terminal;
mod terminal_features;
mod terminal_history;

/// Fails the test a helper runs for when there is nothing to go on with.
trait Must<T> {
    fn must(self) -> T;
}

impl<T> Must<T> for Option<T> {
    #[track_caller]
    fn must(self) -> T {
        let Some(value) = self else { panic!("nothing there") };
        value
    }
}

impl<T, E: std::fmt::Debug> Must<T> for Result<T, E> {
    #[track_caller]
    fn must(self) -> T {
        self.unwrap_or_else(|error| panic!("{error:?}"))
    }
}

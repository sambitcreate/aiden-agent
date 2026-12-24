//! The errors a script has before it runs that its syntax alone doesn't show (a name declared
//! twice, a `break` outside a loop, an unknown label). Acorn, which main scans checks with
//! (scheduled-codemode.ts:331-337), reports them; the Rust parser leaves them to a later pass.

use rquickjs::context::EvalOptions;
use rquickjs::{CatchResultExt, CaughtError, Context, Function, Runtime};

use super::AstLocation;

const MEMORY_LIMIT_BYTES: usize = 64 * 1024 * 1024;
/// Under the scanning thread's own stack.
const STACK_BYTES: usize = 64 * 1024 * 1024;

/// Compiles `code` as the body the sandbox gives it, with the engine the sandbox uses, and never
/// calls it. `code` must already have parsed as a whole script, so it can't close that body.
pub(super) fn first_early_error(code: &str) -> Option<(String, Option<AstLocation>)> {
    let engine = Runtime::new().and_then(|runtime| {
        runtime.set_memory_limit(MEMORY_LIMIT_BYTES);
        runtime.set_max_stack_size(STACK_BYTES);
        Context::full(&runtime)
    });
    let context = match engine {
        Ok(context) => context,
        Err(error) => return Some((error.to_string(), None)),
    };
    context.with(|ctx| {
        let mut options = EvalOptions::default();
        options.strict = false;
        options.filename = Some("check".to_owned());
        let compiled = ctx.eval_with_options::<Function<'_>, _>(format!("(async function () {{\n{code}\n}})"), options);
        let problem = match compiled.catch(&ctx) {
            Ok(_) => return None,
            Err(CaughtError::Exception(exception)) => exception,
            Err(error) => return Some((error.to_string(), None)),
        };
        let location = problem.stack().as_deref().and_then(location_in);
        Some((problem.message().unwrap_or_else(|| "Invalid script.".to_owned()), location))
    })
}

/// The place in the check that a `check:<line>:<column>` frame names (the wrapper adds one line).
fn location_in(stack: &str) -> Option<AstLocation> {
    let (_, place) = stack.split_once("check:")?;
    let mut numbers = place.split(|ch: char| !ch.is_ascii_digit()).map(str::parse::<usize>);
    let (line, column) = (numbers.next()?.ok()?, numbers.next()?.ok()?);
    Some(AstLocation { line: line.checked_sub(1).filter(|line| *line > 0)?, column: column.saturating_sub(1) })
}

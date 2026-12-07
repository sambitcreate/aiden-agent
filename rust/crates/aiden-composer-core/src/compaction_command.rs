//! Manual compaction admission (`renderer/lib/compaction-command-admission.ts`).
//!
//! The composer's Compaction command reserves its one manual compaction synchronously, before a
//! React render can observe the state change, so a second activation in the same tick cannot slip
//! through. A restored hold (the renderer document was restored while compaction was active) is
//! refused and leaves the reservation alone.

/// `claimCompactionCommand`: reserve the manual compaction, or report why not.
///
/// `busy_ref` is the component's busy ref (`busyRef.current`); it is claimed when the command is
/// admitted. `session_command_busy` is another session command in flight and `compaction_active`
/// is an automatic compaction already running. Either state refuses the claim without touching
/// the ref.
pub fn claim_compaction_command(busy_ref: &mut bool, session_command_busy: bool, compaction_active: bool) -> bool {
    if *busy_ref || session_command_busy || compaction_active {
        return false;
    }
    *busy_ref = true;
    true
}

//! OSC 133 shell integration prompt marks (A = prompt start, B = command start,
//! C = output start, D = command end with optional exit code).

/// The kind of OSC 133 semantic prompt mark.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PromptMarkKind {
    /// `OSC 133 ; A` — start of shell prompt.
    PromptStart,
    /// `OSC 133 ; B` — end of prompt / start of user command input.
    CommandStart,
    /// `OSC 133 ; C` — start of command output.
    OutputStart,
    /// `OSC 133 ; D [; exit_code]` — command finished.
    CommandEnd { exit_code: Option<i32> },
}

/// One recorded semantic prompt mark on a terminal screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PromptMark {
    /// Absolute row index (`0` = oldest scrollback line).
    pub abs_row: usize,
    /// Zero-based column where the mark was emitted.
    pub col: u16,
    pub kind: PromptMarkKind,
}

/// Parses the payload after `133;` from an OSC 133 sequence.
pub fn parse_osc_133(payload: &str) -> Option<PromptMarkKind> {
    let mut parts = payload.split(';');
    let code = parts.next()?;
    match code {
        "A" => Some(PromptMarkKind::PromptStart),
        "B" => Some(PromptMarkKind::CommandStart),
        "C" => Some(PromptMarkKind::OutputStart),
        "D" => {
            let exit_code = parts.next().and_then(|s| s.parse::<i32>().ok());
            Some(PromptMarkKind::CommandEnd { exit_code })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_osc_133_markers() {
        assert_eq!(parse_osc_133("A"), Some(PromptMarkKind::PromptStart));
        assert_eq!(parse_osc_133("B"), Some(PromptMarkKind::CommandStart));
        assert_eq!(parse_osc_133("C"), Some(PromptMarkKind::OutputStart));
        assert_eq!(parse_osc_133("D"), Some(PromptMarkKind::CommandEnd { exit_code: None }));
        assert_eq!(parse_osc_133("D;0"), Some(PromptMarkKind::CommandEnd { exit_code: Some(0) }));
        assert_eq!(parse_osc_133("D;127"), Some(PromptMarkKind::CommandEnd { exit_code: Some(127) }));
        assert_eq!(parse_osc_133("D;0;aid=1"), Some(PromptMarkKind::CommandEnd { exit_code: Some(0) }));
        assert_eq!(parse_osc_133("X"), None);
    }
}

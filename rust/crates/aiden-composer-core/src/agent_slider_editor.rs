//! `renderer/lib/agent-slider-editor.ts`: the Agent Slider editor's edits (Settings → Agent
//! Slider), kept pure so each one is a whole new slider that the settings patch parser accepts:
//! add, remove, move, rename, reassign, effort, home, and the two templates. Nothing here ranks
//! models by scores or price. An edit that changes nothing returns the slider as it was.

use crate::agent_slider::{
    AGENT_SLIDER_LABEL_MAX, AGENT_SLIDER_MAX_STOPS, AGENT_SLIDER_MIN_STOPS, AgentSliderError, AgentSliderLabelProblem,
    AgentSliderSeedSelection, AgentSliderSettings, AgentSliderStop, agent_slider_label_problem, seed_agent_slider,
};

/// `agentSliderLabelError`: a stop label as typed, in words when it can't be saved.
pub fn agent_slider_label_error(value: &str) -> Option<String> {
    Some(match agent_slider_label_problem(value)? {
        AgentSliderLabelProblem::Empty => "Give this stop a name.".to_owned(),
        AgentSliderLabelProblem::TooLong => format!("Use {AGENT_SLIDER_LABEL_MAX} characters or fewer."),
        AgentSliderLabelProblem::ControlCharacters => "Remove the control characters from this name.".to_owned(),
    })
}

/// `ADD_STOP_LIMIT_REASON`.
pub fn add_stop_limit_reason() -> String {
    format!("The slider holds up to {AGENT_SLIDER_MAX_STOPS} stops.")
}

/// `REMOVE_STOP_LIMIT_REASON`.
pub fn remove_stop_limit_reason() -> String {
    format!("The slider needs at least {AGENT_SLIDER_MIN_STOPS} stops. Add one first.")
}

fn unique_id(taken: &mut Vec<String>, make_id: &mut impl FnMut() -> String) -> Result<String, AgentSliderError> {
    for _ in 0..16 {
        let id = make_id();
        if !taken.contains(&id) {
            taken.push(id.clone());
            return Ok(id);
        }
    }
    Err(AgentSliderError("Could not create a unique slider stop id.".to_owned()))
}

/// `nextStopLabel`: "Stop 4" for a fourth stop, or the next number no stop is called yet.
pub fn next_stop_label(slider: &AgentSliderSettings) -> String {
    let taken: Vec<String> = slider.stops.iter().map(|stop| stop.label.to_lowercase()).collect();
    (slider.stops.len() + 1..)
        .map(|number| format!("Stop {number}"))
        .find(|label| !taken.contains(&label.to_lowercase()))
        .unwrap_or_default()
}

/// `addAgentSliderStop`: a "Choose a model" stop at the right end; unchanged at 7 stops.
pub fn add_agent_slider_stop(
    slider: &AgentSliderSettings,
    mut make_id: impl FnMut() -> String,
) -> Result<AgentSliderSettings, AgentSliderError> {
    if slider.stops.len() >= AGENT_SLIDER_MAX_STOPS {
        return Ok(slider.clone());
    }
    let mut taken: Vec<String> = slider.stops.iter().map(|stop| stop.id.clone()).collect();
    let stop = AgentSliderStop {
        id: unique_id(&mut taken, &mut make_id)?,
        label: next_stop_label(slider),
        provider_id: None,
        model: None,
        thinking_level: None,
    };
    let mut next = slider.clone();
    next.stops.push(stop);
    Ok(next)
}

/// `removeAgentSliderStop`: without the stop; unchanged at 3 stops. A removed home moves to the
/// middle stop.
pub fn remove_agent_slider_stop(slider: &AgentSliderSettings, stop_id: &str) -> AgentSliderSettings {
    if slider.stops.len() <= AGENT_SLIDER_MIN_STOPS {
        return slider.clone();
    }
    let stops: Vec<AgentSliderStop> = slider.stops.iter().filter(|stop| stop.id != stop_id).cloned().collect();
    if stops.len() == slider.stops.len() {
        return slider.clone();
    }
    let home_stop_id = if stops.iter().any(|stop| stop.id == slider.home_stop_id) {
        slider.home_stop_id.clone()
    } else {
        stops[(stops.len() - 1) / 2].id.clone()
    };
    AgentSliderSettings { stops, home_stop_id }
}

/// `moveAgentSliderStop`: the stop one place left (-1) or right (1); unchanged at either end.
pub fn move_agent_slider_stop(slider: &AgentSliderSettings, stop_id: &str, direction: i8) -> AgentSliderSettings {
    let mut next = slider.clone();
    let Some(from) = slider.stops.iter().position(|stop| stop.id == stop_id) else { return next };
    let Some(to) = from.checked_add_signed(isize::from(direction)).filter(|to| *to < slider.stops.len()) else {
        return next;
    };
    next.stops.swap(from, to);
    next
}

fn update_stop(
    slider: &AgentSliderSettings,
    stop_id: &str,
    update: impl Fn(&AgentSliderStop) -> AgentSliderStop,
) -> AgentSliderSettings {
    let mut next = slider.clone();
    for stop in next.stops.iter_mut().filter(|stop| stop.id == stop_id) {
        *stop = update(stop);
    }
    next
}

/// `renameAgentSliderStop`: a valid label, trimmed; an invalid one leaves the slider as it was.
pub fn rename_agent_slider_stop(slider: &AgentSliderSettings, stop_id: &str, label: &str) -> AgentSliderSettings {
    if agent_slider_label_problem(label).is_some() {
        return slider.clone();
    }
    let trimmed = label.trim();
    update_stop(slider, stop_id, |stop| AgentSliderStop { label: trimmed.to_owned(), ..stop.clone() })
}

/// The model `assignAgentSliderStop` puts on a stop.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSliderChoice<'a> {
    pub provider_id: &'a str,
    pub model: &'a str,
    pub levels: &'a [&'a str],
    pub default_level: Option<&'a str>,
}

/// `assignAgentSliderStop`: put a model on a stop. The stop keeps its effort when the new model
/// offers it, and otherwise takes the model's default; a model without levels has none.
pub fn assign_agent_slider_stop(
    slider: &AgentSliderSettings,
    stop_id: &str,
    choice: &AgentSliderChoice<'_>,
) -> AgentSliderSettings {
    update_stop(slider, stop_id, |stop| {
        let thinking_level = match stop.thinking_level.as_deref() {
            Some(previous) if choice.levels.contains(&previous) => Some(previous.to_owned()),
            _ => choice
                .default_level
                .or_else(|| choice.levels.first().copied())
                .filter(|_| !choice.levels.is_empty())
                .map(str::to_owned),
        };
        AgentSliderStop {
            id: stop.id.clone(),
            label: stop.label.clone(),
            provider_id: Some(choice.provider_id.to_owned()),
            model: Some(choice.model.to_owned()),
            thinking_level,
        }
    })
}

/// `setAgentSliderStopEffort`.
pub fn set_agent_slider_stop_effort(
    slider: &AgentSliderSettings,
    stop_id: &str,
    thinking_level: &str,
) -> AgentSliderSettings {
    update_stop(slider, stop_id, |stop| AgentSliderStop {
        thinking_level: Some(thinking_level.to_owned()),
        ..stop.clone()
    })
}

/// `setAgentSliderHome`: unchanged for an unknown stop.
pub fn set_agent_slider_home(slider: &AgentSliderSettings, stop_id: &str) -> AgentSliderSettings {
    let mut next = slider.clone();
    if slider.stops.iter().any(|stop| stop.id == stop_id) {
        stop_id.clone_into(&mut next.home_stop_id);
    }
    next
}

/// `sameAgentSlider`: same stops in the same order with the same home.
pub fn same_agent_slider(left: Option<&AgentSliderSettings>, right: Option<&AgentSliderSettings>) -> bool {
    left == right
}

/// `AgentSliderLadderModel`: a model the effort ladder can be built on (3 or more levels).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSliderLadderModel<'a> {
    pub provider_id: &'a str,
    pub model: &'a str,
    pub levels: &'a [&'a str],
}

/// `effortLadderTemplate`: one stop per level of one model, lowest to highest (at most 7), each
/// named for its level, with home in the middle. `None` for a model with fewer than 3 levels.
pub fn effort_ladder_template(
    ladder: &AgentSliderLadderModel<'_>,
    make_id: impl FnMut() -> String,
) -> Option<Result<AgentSliderSettings, AgentSliderError>> {
    if ladder.levels.len() < AGENT_SLIDER_MIN_STOPS {
        return None;
    }
    let selection = AgentSliderSeedSelection {
        provider_id: ladder.provider_id.to_owned(),
        model: ladder.model.to_owned(),
        thinking_level: None,
    };
    Some(seed_agent_slider(&selection, ladder.levels, make_id))
}

/// `AgentSliderTemplateModel`: a model a template may put on a stop, with the effort it starts at.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSliderTemplateModel {
    pub provider_id: String,
    pub model: String,
    pub thinking_level: Option<String>,
}

/// `localToCloudTemplate`: Local, Balanced and Cloud. Local takes the first local model offered,
/// Cloud the new-chat model when it is a cloud one; Balanced is left for the person to choose.
/// Home is the middle stop.
pub fn local_to_cloud_template(
    local: Option<&AgentSliderTemplateModel>,
    cloud: Option<&AgentSliderTemplateModel>,
    mut make_id: impl FnMut() -> String,
) -> Result<AgentSliderSettings, AgentSliderError> {
    let mut used = Vec::new();
    let mut stop =
        |label: &str, model: Option<&AgentSliderTemplateModel>| -> Result<AgentSliderStop, AgentSliderError> {
            Ok(AgentSliderStop {
                id: unique_id(&mut used, &mut make_id)?,
                label: label.to_owned(),
                provider_id: model.map(|m| m.provider_id.clone()),
                model: model.map(|m| m.model.clone()),
                thinking_level: model.and_then(|m| m.thinking_level.clone()),
            })
        };
    let stops = vec![stop("Local", local)?, stop("Balanced", None)?, stop("Cloud", cloud)?];
    let home_stop_id = stops[1].id.clone();
    Ok(AgentSliderSettings { stops, home_stop_id })
}

//! `AppearancePreviewState` and `createAppearanceChangePublisher`
//! (`main/services/appearance-preview-core.ts`).

use aiden_theme::AppearanceConfig;

/// Owns the newest safe appearance preview until that exact value is persisted, so an older
/// save completing after a newer preview never rolls readers back to the older palette.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppearancePreviewState {
    pending: Option<AppearanceConfig>,
}

/// `AppearancePreviewSnapshot`.
#[derive(Clone, Debug, PartialEq)]
pub struct AppearancePreviewSnapshot {
    pub appearance: AppearanceConfig,
    pub pending: bool,
}

fn fingerprint(config: &AppearanceConfig) -> String {
    aiden_json::to_string(&config.to_value())
}

impl AppearancePreviewState {
    /// A new preview becomes authoritative.
    pub fn preview(&mut self, config: AppearanceConfig) -> AppearanceConfig {
        self.pending = Some(config.clone());
        config
    }

    /// The preview while one is pending, else `persisted`.
    #[must_use]
    pub fn effective(&self, persisted: &AppearanceConfig) -> AppearanceConfig {
        self.pending.clone().unwrap_or_else(|| persisted.clone())
    }

    /// The effective appearance and whether it is still a preview.
    #[must_use]
    pub fn snapshot(&self, persisted: &AppearanceConfig) -> AppearancePreviewSnapshot {
        AppearancePreviewSnapshot { appearance: self.effective(persisted), pending: self.pending.is_some() }
    }

    /// A save finished: the preview clears only when it is exactly `config`.
    pub fn persisted(&mut self, config: AppearanceConfig) -> AppearanceConfig {
        if self.pending.as_ref().is_some_and(|pending| fingerprint(pending) == fingerprint(&config)) {
            self.pending = None;
        }
        self.pending.clone().unwrap_or(config)
    }

    /// Whether a preview is pending.
    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.pending.is_some()
    }
}

type Listener = Box<dyn Fn(&AppearanceConfig) + Send + Sync>;

/// Broadcasts previewed and persisted appearance updates to views and to listeners (window
/// chrome sync, the controls broadcast).
pub struct AppearanceChangePublisher {
    state: AppearancePreviewState,
    broadcast: Listener,
    listeners: Vec<(u64, Listener)>,
    next_id: u64,
}

impl std::fmt::Debug for AppearanceChangePublisher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppearanceChangePublisher")
            .field("state", &self.state)
            .field("listeners", &self.listeners.len())
            .finish()
    }
}

impl AppearanceChangePublisher {
    /// `createAppearanceChangePublisher(previewState, broadcastAppearance)`.
    pub fn new(state: AppearancePreviewState, broadcast: impl Fn(&AppearanceConfig) + Send + Sync + 'static) -> Self {
        Self { state, broadcast: Box::new(broadcast), listeners: Vec::new(), next_id: 0 }
    }

    /// Adds a listener; the returned id unsubscribes it.
    pub fn on_change(&mut self, listener: impl Fn(&AppearanceConfig) + Send + Sync + 'static) -> u64 {
        self.next_id += 1;
        self.listeners.push((self.next_id, Box::new(listener)));
        self.next_id
    }

    /// Removes listener `id`.
    pub fn unsubscribe(&mut self, id: u64) {
        self.listeners.retain(|(i, _)| *i != id);
    }

    fn emit(&self, appearance: AppearanceConfig) -> AppearanceConfig {
        (self.broadcast)(&appearance);
        for (_, listener) in &self.listeners {
            listener(&appearance);
        }
        appearance
    }

    /// A preview.
    pub fn preview(&mut self, config: AppearanceConfig) -> AppearanceConfig {
        let effective = self.state.preview(config);
        self.emit(effective)
    }

    /// A persisted value.
    pub fn persisted(&mut self, config: AppearanceConfig) -> AppearanceConfig {
        let effective = self.state.persisted(config);
        self.emit(effective)
    }

    /// The preview state.
    #[must_use]
    pub fn state(&self) -> &AppearancePreviewState {
        &self.state
    }
}

/// Applies an `appearance.*` app control mutation onto `settings["appearance"]`, preserving any
/// unknown stored fields (such as Electron v0.73+ `chatViewStyle`).
pub(crate) fn apply_appearance_control(
    settings: &mut aiden_json::Object,
    control: &str,
    value: &aiden_json::Value,
) -> Result<(), String> {
    let mut next = match settings.get("appearance") {
        None => aiden_theme::normalize(&aiden_json::Value::Null).to_value(),
        Some(raw) => aiden_theme::parse_strict(raw).map(|c| c.to_value()).map_err(|e| e.to_string())?,
    };
    if control == "appearance.theme" {
        let preset = value
            .as_str()
            .and_then(aiden_theme::PresetId::parse)
            .ok_or_else(|| "Unsupported color theme.".to_owned())?;
        if let Some(root) = next.as_object_mut() {
            root.insert("light", aiden_theme::preset_variant(preset, aiden_theme::Scheme::Light).to_value());
            root.insert("dark", aiden_theme::preset_variant(preset, aiden_theme::Scheme::Dark).to_value());
        }
    } else if let Some(path) = control.strip_prefix("appearance.")
        && let Some(root) = next.as_object_mut()
    {
        // The control carries numbers as text; the file keeps numbers.
        let value = match crate::app_controls::control_kind(control) {
            Some(crate::app_controls::ControlKind::Number(..)) => value
                .as_str()
                .and_then(|text| text.parse::<f64>().ok())
                .map(aiden_json::Value::from)
                .ok_or_else(|| "Unsupported numeric value.".to_owned())?,
            _ => value.clone(),
        };
        match path.split_once('.') {
            None => {
                root.insert(path, value);
            }
            Some((scheme, field)) => {
                let variant = root
                    .get_mut(scheme)
                    .and_then(aiden_json::Value::as_object_mut)
                    .ok_or_else(|| "Unsupported preference value.".to_owned())?;
                if matches!(field, "accent" | "background" | "foreground") {
                    variant.insert("preset", "custom".into());
                }
                variant.insert(field, value);
            }
        }
    }
    let parsed = aiden_theme::parse_strict(&next).map_err(|e| e.to_string())?;
    let merged = aiden_theme::preserve_unknown_appearance_fields(settings.get("appearance"), parsed.to_value());
    settings.insert("appearance", merged);
    Ok(())
}

/// Whether the look in `settings` can take this `appearance.*` change: the theme refuses, among others,
/// a color that nobody could read on its background.
///
/// # Errors
/// Why it cannot.
pub fn check_appearance_control(
    settings: &aiden_json::Object,
    control: &str,
    value: &aiden_json::Value,
) -> Result<(), String> {
    apply_appearance_control(&mut settings.clone(), control, value)
}

#[cfg(test)]
mod tests {
    use aiden_json::{Object, json};
    use aiden_theme::AppearanceConfig;

    use super::apply_appearance_control;

    #[test]
    fn appearance_control_preserves_unknown_fields_and_variant_keys() {
        let mut initial = AppearanceConfig::default().to_value();
        initial.as_object_mut().unwrap().insert("chatViewStyle", json!("cards"));
        initial.as_object_mut().unwrap().insert("futureAppearanceKey", json!("compact"));
        initial
            .as_object_mut()
            .unwrap()
            .get_mut("dark")
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("futureDark", json!(true));
        let mut settings = Object::new();
        settings.insert("appearance", initial);

        apply_appearance_control(&mut settings, "appearance.mode", &json!("dark")).unwrap();
        apply_appearance_control(&mut settings, "appearance.theme", &json!("moss")).unwrap();

        let saved = settings.get("appearance").unwrap();
        assert_eq!(saved.get("mode"), Some(&json!("dark")));
        assert_eq!(saved.get("chatViewStyle"), Some(&json!("cards")));
        assert_eq!(saved.get("futureAppearanceKey"), Some(&json!("compact")));
        assert_eq!(saved.get("dark").unwrap().get("preset"), Some(&json!("moss")));
        assert_eq!(saved.get("dark").unwrap().get("futureDark"), Some(&json!(true)));
    }
}

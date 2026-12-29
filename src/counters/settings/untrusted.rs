//! What a request may see that any website could have caused
//! (`server::routes::untrusted`).
//!
//! Overlays opened from a file or under a name vosu does not know cannot be told
//! from such a website. They get every value except those of `password`
//! settings, which read as `""`: what an overlay sees before the user enters
//! one. A value whose type nobody declared may be a password too, so it is left
//! out.

use super::*;

/// The settings files older versions, and vosu itself, keep in an overlay's
/// folder. They are not served to such a request.
pub(crate) const FILES: [&str; 4] = [
    "settings.schema.toml",
    "settings.json",
    "settings.toml",
    "settings.values.json",
];

enum Access {
    Open,
    /// A password: present, with this value.
    Blank(Value),
    /// Not declared: left out.
    Hidden,
}

struct Types<'a> {
    settings: &'a [CounterSetting],
    /// The plain values the schema was made from, if it was
    /// (`infer_schema_from_values_toml`): its `text` types are guesses.
    inferred_from: Option<toml::Value>,
}

impl Types<'_> {
    fn access(&self, id: &str) -> Access {
        let sanitized = sanitize_id(id);
        let named = |id: &str| self.settings.iter().any(|setting| setting.unique_id == id);
        let id = if named(id) { id } else { sanitized.as_str() };
        let mut access = Access::Hidden;
        for setting in self
            .settings
            .iter()
            .filter(|setting| setting.unique_id == id)
        {
            // One declaration as a password outweighs all others of this ID.
            if let Some(blank) = blank_password(setting) {
                return Access::Blank(blank);
            }
            if self.guessed(setting) {
                return Access::Hidden;
            }
            access = Access::Open;
        }
        access
    }

    fn guessed(&self, setting: &CounterSetting) -> bool {
        setting.kind == SettingType::Text
            && setting.title == setting.unique_id
            && setting.description.is_empty()
            && self
                .inferred_from
                .as_ref()
                .is_some_and(|values| values.get(&setting.unique_id).is_some())
    }

    fn redact(&self, values: CompactValues) -> CompactValues {
        values
            .into_iter()
            .filter_map(|(id, value)| match self.access(&id) {
                Access::Open => Some((id, value)),
                Access::Blank(blank) => Some((id, blank)),
                Access::Hidden => None,
            })
            .collect()
    }
}

/// Whether a setting's `options` declare a password field, however deep: a
/// command list can hold others, as a list or as an object.
pub(crate) fn declares_password(options: &Value) -> bool {
    match options {
        Value::Array(items) => items.iter().any(declares_password),
        Value::Object(fields) => {
            fields
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| kind.eq_ignore_ascii_case("password"))
                || fields.values().any(declares_password)
        }
        _ => false,
    }
}

/// The empty value of a password, or of a command list with password fields.
fn blank_password(setting: &CounterSetting) -> Option<Value> {
    if setting.kind == SettingType::Password {
        return Some(Value::from(""));
    }
    if !declares_password(setting.options.as_ref()?) {
        return None;
    }
    Some(if setting.kind == SettingType::Commands {
        Value::Array(Vec::new())
    } else {
        Value::from("")
    })
}

impl SettingsStore {
    /// [`Self::load`] for such a request.
    pub fn load_untrusted(
        &self,
        name: &str,
    ) -> Result<(Vec<CounterSetting>, CompactValues), SettingsError> {
        let (settings, values, inferred_from) = self.load_with_origin(name)?;
        let types = Types {
            settings: &settings,
            inferred_from,
        };
        let values = types.redact(values);
        let shown = settings
            .iter()
            .map(|setting| {
                let mut setting = setting.clone();
                match types.access(&setting.unique_id) {
                    Access::Open => {}
                    Access::Blank(blank) => setting.value = blank,
                    Access::Hidden => setting.value = Value::from(""),
                }
                setting
            })
            .collect();
        Ok((shown, values))
    }

    /// [`Self::counter_values`] for such a request.
    pub fn counter_values_untrusted(&self, name: &str) -> Result<CompactValues, SettingsError> {
        // The types come second: a setting that just became a password is one.
        let values = self.counter_values(name)?;
        let (settings, _, inferred_from) = self.load_with_origin(name)?;
        let types = Types {
            settings: &settings,
            inferred_from,
        };
        Ok(types.redact(values))
    }

    /// A change as another client sent it, for such a request: a list of
    /// `{uniqueID, value}` or a map of values. `None` for any other shape and
    /// for settings that cannot be read.
    pub fn update_untrusted(&self, name: &str, update: Value) -> Option<Value> {
        let (settings, _, inferred_from) = self.load_with_origin(name).ok()?;
        let types = Types {
            settings: &settings,
            inferred_from,
        };
        match update {
            Value::Object(values) => Some(Value::Object(types.redact(values))),
            Value::Array(changes) => Some(
                changes
                    .into_iter()
                    .filter_map(|change| {
                        // Only these two: anything else in it is undeclared.
                        let id = change.get("uniqueID")?.as_str()?;
                        let value = change.get("value")?;
                        let access = types.access(id);
                        let value = match &access {
                            Access::Open => value,
                            Access::Blank(blank) => blank,
                            Access::Hidden => return None,
                        };
                        Some(serde_json::json!({ "uniqueID": id, "value": value }))
                    })
                    .collect(),
            ),
            _ => None,
        }
    }

    fn load_with_origin(
        &self,
        name: &str,
    ) -> Result<(Vec<CounterSetting>, CompactValues, Option<toml::Value>), SettingsError> {
        let _guard = PROFILE_MUTATIONS
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let (settings, values) = self.load_locked(name)?;
        let native = self
            .require_counter_directory(split_counter(name).0)?
            .join("settings.toml");
        let inferred_from = if checked_exists(&native)? {
            Some(read_toml(&native)?).filter(|document| !is_schema_shaped(document))
        } else {
            None
        };
        Ok((settings, values, inferred_from))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn store(schema: &Value) -> (tempfile::TempDir, SettingsStore) {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("static/vault");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("settings.json"), schema.to_string()).unwrap();
        let store = SettingsStore::new(root.path().join("static"), root.path().join("settings"));
        (root, store)
    }

    fn save(store: &SettingsStore, values: &Value) {
        write_values_toml(&store.values_path("vault"), values.as_object().unwrap()).unwrap();
    }

    #[test]
    fn a_password_is_blank_however_it_is_declared_or_spelled() {
        let (_root, store) = store(&json!([
            {"uniqueID": "key", "type": "password", "value": "SECRET"},
            {"uniqueID": "twice", "type": "text", "value": "SECRET"},
            {"uniqueID": "twice", "type": "password", "value": ""},
            {"uniqueID": "commands", "type": "commands", "value": [{"name": "a", "token": "SECRET"}],
             "options": [{"name": "name", "type": "text"}, {"name": "token", "type": "password"}]},
            {"uniqueID": "plain", "type": "commands", "value": [{"name": "a"}],
             "options": [{"name": "name", "type": "text"}]},
            {"uniqueID": "size", "type": "number", "value": 3},
        ]));
        save(
            &store,
            &json!({"key": "SECRET", "k-e-y": "SECRET", "other": "SECRET"}),
        );

        let expected = json!({
            "key": "", "k-e-y": "", "twice": "", "commands": [], "plain": [{"name": "a"}], "size": 3,
        });
        assert_eq!(
            json!(store.counter_values_untrusted("vault").unwrap()),
            expected
        );
        let (settings, values) = store.load_untrusted("vault").unwrap();
        assert_eq!(json!(values), json!({"key": "", "k-e-y": ""}));
        assert!(!json!(settings).to_string().contains("SECRET"));
        assert_eq!(settings[5].value, json!(3));
        // Everybody else reads what is stored.
        assert_eq!(store.counter_values("vault").unwrap()["key"], "SECRET");
    }

    #[test]
    fn a_password_field_counts_at_any_depth_of_the_options() {
        let field = json!({"name": "token", "type": "Password"});
        let (_root, store) = store(&json!([
            {"uniqueID": "nested", "type": "commands", "value": [{"inner": [{"token": "SECRET"}]}],
             "options": [{"name": "inner", "type": "commands", "options": [field]}]},
            {"uniqueID": "object", "type": "commands", "value": [{"token": "SECRET"}],
             "options": {"token": field}},
            {"uniqueID": "text", "type": "text", "value": "SECRET", "options": {"fields": [field]}},
            {"uniqueID": "choice", "type": "options", "value": "password", "options": ["password", "type"]},
        ]));
        let read = json!(store.counter_values_untrusted("vault").unwrap());
        assert_eq!(
            read,
            json!({"nested": [], "object": [], "text": "", "choice": "password"})
        );
        let (settings, _) = store.load_untrusted("vault").unwrap();
        assert!(!json!(settings).to_string().contains("SECRET"));
    }

    #[test]
    fn an_update_keeps_only_declared_settings_and_known_shapes() {
        let (_root, store) = store(&json!([
            {"uniqueID": "key", "type": "password"},
            {"uniqueID": "color", "type": "text"},
        ]));
        let update = |value| store.update_untrusted("vault", value);
        assert_eq!(
            update(json!([
                {"uniqueID": "key", "value": "SECRET", "default": "SECRET"},
                {"uniqueID": "k-e-y", "value": "SECRET"},
                {"uniqueID": "color", "value": "red", "apiKey": "SECRET"},
                {"uniqueID": "color", "apiKey": "SECRET"},
                {"uniqueID": "unknown", "value": "SECRET"},
                {"value": "SECRET"},
                "SECRET",
            ])),
            Some(json!([
                {"uniqueID": "key", "value": ""},
                {"uniqueID": "k-e-y", "value": ""},
                {"uniqueID": "color", "value": "red"},
            ]))
        );
        assert_eq!(
            update(json!({"key": "SECRET", "color": "red", "unknown": "SECRET"})),
            Some(json!({"key": "", "color": "red"}))
        );
        assert_eq!(update(json!("SECRET")), None);
        assert_eq!(store.update_untrusted("missing", json!([])), None);
    }

    #[test]
    fn a_type_guessed_from_plain_values_opens_no_text_until_somebody_declares_it() {
        let root = tempfile::tempdir().unwrap();
        let folder = root.path().join("static/vault");
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("settings.toml"), "key = \"SECRET\"\nsize = 3\n").unwrap();
        let store = SettingsStore::new(root.path().join("static"), root.path().join("settings"));
        assert_eq!(
            json!(store.counter_values_untrusted("vault").unwrap()),
            json!({"size": 3})
        );
        let mut settings = store.load("vault").unwrap().0;
        for setting in &mut settings {
            setting.title = format!("The {}", setting.unique_id);
        }
        store.save_developer_settings("vault", settings).unwrap();
        assert_eq!(
            json!(store.counter_values_untrusted("vault").unwrap()),
            json!({"key": "SECRET", "size": 3})
        );
    }
}

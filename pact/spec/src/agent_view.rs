use crate::Manifest;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// An ordered selection of controls for the plugin's own editor to present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentView {
    pub title: String,
    pub controls: Vec<AgentControl>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AgentControl {
    pub param: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

impl AgentView {
    /// Validate both the agent command and selections restored from a song.
    pub fn parse(raw: &serde_json::Value, manifest: &Manifest) -> Result<Self, String> {
        let controls = raw
            .get("controls")
            .and_then(|v| v.as_array())
            .ok_or("Agent View requires a controls array")?;
        if !(1..=32).contains(&controls.len()) || controls.iter().any(|entry| !entry.is_object()) {
            return Err("Agent View requires 1 to 32 control objects".into());
        }
        let view = Self::deserialize(raw).map_err(|error| error.to_string())?;
        view.validate(manifest)?;
        Ok(view)
    }

    pub fn validate(&self, manifest: &Manifest) -> Result<(), String> {
        fn text(field: &str, value: &str) -> Result<(), String> {
            if value.trim().is_empty()
                || value.chars().count() > 120
                || value.chars().any(char::is_control)
            {
                return Err(format!(
                    "Agent View {field} requires 1 to 120 characters without control characters"
                ));
            }
            Ok(())
        }

        text("title", &self.title)?;
        if !(1..=32).contains(&self.controls.len()) {
            return Err("Agent View requires 1 to 32 controls".into());
        }
        let mut keys = BTreeSet::new();
        for control in &self.controls {
            let key = control.param.as_str();
            if manifest.param_by_key(key).is_none() {
                return Err(format!("unknown Agent View parameter {key:?}"));
            }
            if !keys.insert(key) {
                return Err(format!("duplicate Agent View parameter {key:?}"));
            }
            if let Some(label) = &control.label {
                text("label", label)?;
            }
            if let Some(group) = &control.group {
                text("group", group)?;
            }
        }
        Ok(())
    }
}

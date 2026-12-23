//! `~/.stabia/config.json`: the providers the user set up, in the shape Kodinn CLI uses.
//! API keys are written encrypted (see `stabia_core::secrets`).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use stabia_core::llm::catalog::{ProviderConfig, ProviderKind};
use stabia_core::secrets;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Provider {
    pub kind: ProviderKind,
    pub model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub base_url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    api_key: Option<String>,
    /// The thinking level asked for unless another is chosen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thinking: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Settings {
    /// Providers tried in order when the one in use fails (`/failover`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failover: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_provider: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_style: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_line: Option<String>,
    /// `false` to stay on the installed version.
    #[serde(rename = "autoUpdate", skip_serializing_if = "Option::is_none")]
    pub update: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Vim keys on the prompt line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vim: Option<bool>,
    /// Saved conversations older than this many days are deleted at start.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cleanup_period_days: Option<u32>,
    /// No hook runs, the user's included.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub disable_all_hooks: Option<bool>,
    /// The saved provider or preset that reviews actions in auto mode.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<String>,
    /// A second model consulted at chosen moments of a turn (`/advisor`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub advisor: Option<AdvisorSettings>,
    pub providers: BTreeMap<String, Provider>,
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct AdvisorSettings {
    /// The saved provider or preset that advises.
    pub provider: String,
    /// Another one for critical files.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security: Option<String>,
    pub before_plan: bool,
    pub before_done: bool,
    pub same_error: bool,
    pub critical: Vec<String>,
    pub most: u32,
    pub done_rounds: u32,
}

impl Default for AdvisorSettings {
    fn default() -> Self {
        Self {
            provider: String::new(),
            security: None,
            before_plan: false,
            before_done: true,
            same_error: true,
            critical: Vec::new(),
            most: 5,
            done_rounds: 2,
        }
    }
}

pub fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from(".")).join(".stabia")
}

impl Provider {
    pub fn new(kind: ProviderKind, model: String, base_url: String, key: Option<&str>) -> Result<Self, String> {
        let api_key = key.filter(|k| !k.is_empty()).map(secrets::seal).transpose()?;
        Ok(Self { kind, model, base_url, api_key, thinking: None })
    }

    pub fn has_key(&self) -> bool {
        self.api_key.is_some()
    }

    pub fn config(&self, name: &str) -> Result<ProviderConfig, String> {
        Ok(ProviderConfig {
            id: name.into(),
            name: name.into(),
            kind: self.kind,
            base_url: stabia_core::helpers::substitute(&self.base_url),
            model: stabia_core::helpers::substitute(&self.model),
            // `{env:NAME}` or `{file:PATH}` written by hand stands for the key; anything else is sealed.
            api_key: match self.api_key.as_deref() {
                Some(written) if written.starts_with("{env:") || written.starts_with("{file:") => {
                    Some(stabia_core::helpers::substitute(written))
                }
                sealed => sealed.map(secrets::open).transpose()?,
            },
            cache_control: self.kind == ProviderKind::Anthropic,
            ..Default::default()
        })
    }
}

impl Settings {
    pub fn auto_update(&self) -> bool {
        self.update != Some(false)
    }

    pub fn load(home: &Path) -> Result<Self, String> {
        let path = home.join("config.json");
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let mut settings: Self =
                    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
                // A key typed by hand in the file does not stay readable.
                let mut typed = false;
                for key in settings.providers.values_mut().filter_map(|p| p.api_key.as_mut()) {
                    if !secrets::is_sealed(key) {
                        *key = secrets::seal(key)?;
                        typed = true;
                    }
                }
                if typed {
                    settings.save(home)?;
                }
                Ok(settings)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("{}: {e}", path.display())),
        }
    }

    pub fn save(&self, home: &Path) -> Result<(), String> {
        let path = home.join("config.json");
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(home)?;
            let partial = path.with_extension("json.tmp");
            std::fs::write(&partial, text)?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(&partial, std::fs::Permissions::from_mode(0o600))?;
            }
            std::fs::rename(&partial, &path)
        };
        write().map_err(|e| format!("{}: {e}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_survive_the_file_and_are_not_readable_in_it() {
        let home = std::env::temp_dir().join(format!("stabia-settings-{}", std::process::id()));
        let mut settings = Settings::default();
        let provider = Provider::new(ProviderKind::OpenaiCompatible, "m".into(), "http://x".into(), Some("sk-very-secret"));
        settings.providers.insert("mine".into(), provider.unwrap());
        settings.save(&home).unwrap();
        let text = std::fs::read_to_string(home.join("config.json")).unwrap();
        assert!(!text.contains("sk-very-secret"), "{text}");
        let back = Settings::load(&home).unwrap();
        assert_eq!(back.providers["mine"].config("mine").unwrap().api_key.as_deref(), Some("sk-very-secret"));
        std::fs::remove_dir_all(home).unwrap();
    }
}

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;
use toml::Table;

#[derive(Serialize, Deserialize)]
pub struct EverlightConfig {
    pub security: Security,
    #[serde(flatten)]
    other: Table,
}

#[derive(Serialize, Deserialize)]
pub struct Security {
    #[serde(default)]
    pub third_party_modules: bool,
    #[serde(flatten)]
    other: Table,
}

impl EverlightConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        fs::write(path, toml::to_string(self)?)
            .with_context(|| format!("failed to write {}", path.display()))
    }
}

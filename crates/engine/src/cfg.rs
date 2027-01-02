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
    #[serde(default)]
    pub lua_scripting: bool,
    #[serde(flatten)]
    other: Table,
}

impl EverlightConfig {
    pub fn load(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path)
            .with_context(|| format!("failed to read {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("failed to parse {}", path.display()))
    }
}

pub fn asset_loader_sig(path: &Path) -> Result<String> {
    let text =
        fs::read_to_string(path).with_context(|| format!("failed to read {}", path.display()))?;
    let lines: Vec<String> = text
        .lines()
        .map(|line| match line.split_once('=') {
            Some((key, _)) if key.trim().eq_ignore_ascii_case("method") => {
                format!("{key}= assetloader")
            }
            _ => line.into(),
        })
        .collect();
    Ok(lines.join("\n"))
}

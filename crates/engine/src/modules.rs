use crate::{Engine, cfg::EverlightConfig};

use anyhow::{Context, Result};
use log::*;
use shared::config::{self, File, key};
use std::fs;
use std::path::{Path, PathBuf};

const CONFIG_FILE: &str = "Configuration/Everlight.cfg";

pub fn modules_dir(id: &str) -> PathBuf {
    File::game(id).path().with_file_name("modules")
}

pub(crate) fn deploy(engine: &dyn Engine, package: &Path) -> Result<()> {
    let id = engine.id();
    let allowed = config::setting::<bool>(id, key::THIRD_PARTY_MODULES).unwrap_or(false);

    let config_path = package.join(CONFIG_FILE);
    let mut everlight = EverlightConfig::load(&config_path)?;
    everlight.security.third_party_modules = allowed;
    everlight.save(&config_path)?;

    if !allowed {
        return Ok(());
    }

    let target = package.join("Modules");
    fs::create_dir_all(&target)?;
    let enabled: Vec<String> =
        config::get(&File::game(id), key::MODULES_ENABLED).unwrap_or_default();
    for file in enabled {
        let source = modules_dir(id).join(&file);
        if !source.exists() {
            warn!("Skipping missing module {}", source.display());
            continue;
        }
        fs::copy(&source, target.join(&file))
            .with_context(|| format!("failed to add the module {file}"))?;
        info!("Added the module {file} for {engine}");
    }
    Ok(())
}

use crate::Engine;

use anyhow::{Context, Result};
use log::*;
use shared::config::{self, File, key};
#[cfg(not(windows))]
use std::fs;
use std::path::{Path, PathBuf};

pub fn modules_dir(id: &str) -> PathBuf {
    File::game(id).path().with_file_name("modules")
}

pub(crate) fn deploy(engine: &dyn Engine, package: &Path) -> Result<()> {
    let id = engine.id();
    let target = package.join("Modules");
    #[cfg(windows)]
    crate::deployment::directory(id, &target)?;
    #[cfg(not(windows))]
    fs::create_dir_all(&target)?;
    let enabled: Vec<String> =
        config::get(&File::game(id), key::MODULES_ENABLED).unwrap_or_default();
    for file in enabled {
        let source = modules_dir(id).join(&file);
        if !source.exists() {
            warn!("Skipping missing module {}", source.display());
            continue;
        }
        #[cfg(windows)]
        let copied = crate::deployment::copy(id, &source, &target.join(&file));
        #[cfg(not(windows))]
        let copied = fs::copy(&source, target.join(&file));
        copied.with_context(|| format!("failed to add the module {file}"))?;
        info!("Added the module {file} for {engine}");
    }
    Ok(())
}

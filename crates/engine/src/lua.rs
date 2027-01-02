use crate::{Engine, deployment, mods::copy_dir};

use anyhow::{Context, Result};
use log::*;
use shared::config::{self, File, key};
use std::fs;
use std::path::{Path, PathBuf};

const API: &str = include_str!("../../shared/lua/Aurora.lua");

pub fn runtime_dir(id: &str) -> PathBuf {
    File::game(id).path().with_file_name("lua")
}

pub fn scripts_dir(id: &str) -> PathBuf {
    File::game(id).path().with_file_name("scripts")
}

pub fn standalone(script: &str) -> String {
    let api = API
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "local Aurora = (function() {api} end)(); {}",
        script.trim_start_matches('\u{feff}')
    )
}

pub(crate) fn enabled(engine: &dyn Engine) -> bool {
    let id = engine.id();
    let Some(lua) = engine.lua() else {
        return false;
    };
    if !config::setting::<bool>(id, key::LUA_SCRIPTING).unwrap_or(false) {
        return false;
    }

    let installed = runtime_dir(id).join(lua.marker()).exists();
    if !installed {
        warn!("Lua scripting is on for {engine}, but the runtime isn't installed");
    }
    installed
}

pub(crate) fn deploy(engine: &dyn Engine, package: &Path) -> Result<()> {
    let id = engine.id();
    let target = package.join("Lua");
    copy_dir(id, &runtime_dir(id), &target).context("failed to copy the Lua runtime")?;

    let mods = target.join("ue4ss/Mods");
    let enabled: Vec<String> = config::get(&File::game(id), key::LUA_ENABLED).unwrap_or_default();
    for name in enabled {
        deploy_script(id, &name, &mods.join(&name))
            .with_context(|| format!("failed to add the Lua script {name}"))?;
    }
    info!("Deployed Lua for {engine}");
    Ok(())
}

fn deploy_script(id: &str, name: &str, target: &Path) -> Result<()> {
    let root = scripts_dir(id);
    let source = root.join(format!("{name}.lua"));
    if !source.exists() {
        warn!("Skipping missing Lua script {}", source.display());
        return Ok(());
    }

    if target.exists() {
        warn!(
            "Skipping Lua script {name}, {} already exists",
            target.display()
        );
        return Ok(());
    }

    let script = String::from_utf8_lossy(&fs::read(&source)?).into_owned();
    for folder in ["Data", "Logs"] {
        fs::create_dir_all(root.join(folder).join(name))?;
    }
    let context = format!(
        "AURORA_CONTEXT = {{ root = {:?}, script = {name:?}, game = {id:?} }}",
        root.to_string_lossy()
    );
    let main = format!("{context}; {}", standalone(&script));
    deployment::directory(id, &target.join("Scripts"))?;
    deployment::write(id, &target.join("Scripts/main.lua"), main)?;
    deployment::write(id, &target.join("enabled.txt"), "")?;

    Ok(())
}

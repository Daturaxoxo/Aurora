use crate::{Engine, Injected, launcher::add_injected};

use anyhow::{Context, Result, bail};
use jwalk::WalkDir;
use log::*;
use shared::config::{self, File, key};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

const API: &str = include_str!("../../shared/lua/Aurora.lua");
const UE4SS_DIR: &str = "ue4ss";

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

pub(crate) fn deploy(engine: &dyn Engine, wrapper: &OsStr) -> Result<()> {
    let id = engine.id();
    let Some(lua) = engine.lua() else {
        return Ok(());
    };
    if !config::setting::<bool>(id, key::LUA_SCRIPTING).unwrap_or(false) {
        return Ok(());
    }

    let runtime = runtime_dir(id);
    if !runtime.join(lua.marker()).exists() {
        warn!("Lua scripting is on for {engine}, but the runtime isn't installed");
        return Ok(());
    }
    if runtime.join(wrapper).exists() {
        bail!(
            "Lua needs {}, pick another loader proxy",
            wrapper.to_string_lossy()
        );
    }

    let target = lua
        .deploy_dir()
        .with_context(|| format!("{engine} has no Lua directory"))?;
    // UE4SS is either in its own folder or, in older versions, right next to the game
    let existing = [target.join(UE4SS_DIR), target.clone()]
        .into_iter()
        .find(|dir| dir.join("UE4SS.dll").exists());
    let mods = match existing {
        Some(dir) => {
            info!("Using the UE4SS already installed in {}", dir.display());
            dir.join("Mods")
        }
        None => {
            deploy_runtime(id, &runtime, &target)?;
            target.join(UE4SS_DIR).join("Mods")
        }
    };

    let enabled: Vec<String> = config::get(&File::game(id), key::LUA_ENABLED).unwrap_or_default();
    for name in enabled {
        deploy_script(id, &name, &mods.join(&name))
            .with_context(|| format!("failed to add the Lua script {name}"))?;
    }
    info!("Deployed Lua for {engine}");
    Ok(())
}

fn deploy_runtime(id: &str, runtime: &Path, target: &Path) -> Result<()> {
    let mods = target.join(UE4SS_DIR).join("Mods");
    for entry in WalkDir::new(runtime).skip_hidden(false) {
        let from = entry?.path();
        let to = target.join(from.strip_prefix(runtime)?);
        if from.is_dir() {
            #[cfg(windows)]
            if from != runtime {
                crate::deployment::directory(id, &to)?;
            }
            #[cfg(not(windows))]
            fs::create_dir_all(&to)?;
            continue;
        }

        if !to.exists() {
            add_injected(id, Injected::File(to.clone()));
        } else if to.starts_with(&mods) {
            continue;
        }

        #[cfg(windows)]
        let copied = crate::deployment::copy(id, &from, &to);
        #[cfg(not(windows))]
        let copied = fs::copy(&from, &to);
        copied.with_context(|| format!("failed to copy {} to {}", from.display(), to.display()))?;
    }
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

    add_injected(id, Injected::Folder(target.to_path_buf()));

    let script = String::from_utf8_lossy(&fs::read(&source)?).into_owned();
    for folder in ["Data", "Logs"] {
        fs::create_dir_all(root.join(folder).join(name))?;
    }
    let context = format!(
        "AURORA_CONTEXT = {{ root = {:?}, script = {name:?}, game = {id:?} }}",
        root.to_string_lossy()
    );
    let main = format!("{context}; {}", standalone(&script));
    #[cfg(windows)]
    {
        crate::deployment::directory(id, &target.join("Scripts"))?;
        crate::deployment::write(id, &target.join("Scripts/main.lua"), main)?;
        crate::deployment::write(id, &target.join("enabled.txt"), "")?;
    }
    #[cfg(not(windows))]
    {
        fs::create_dir_all(target.join("Scripts"))?;
        fs::write(target.join("Scripts/main.lua"), main)?;
        fs::write(target.join("enabled.txt"), "")?;
    }

    Ok(())
}

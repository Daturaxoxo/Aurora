use crate::Engine;
use crate::cfg;

use anyhow::{Context, Result, anyhow};
use log::*;
use md5::{Digest, Md5};
use shared::config;
use shared::downloads;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

pub(crate) const INSTALL_FOLDER: &str = "Everlight";
const WRAPPERS_FOLDER: &str = "Wrappers";
const CONFIG_PATH: &str = "Configuration/Everlight.cfg";
const SIG_PATH: &str = "Configuration/Everlight.sig";
static PACKAGE_PREPARATION: Mutex<()> = Mutex::new(());

fn channel() -> &'static str {
    if env!("AURORA_NIGHTLY") == "true" {
        "nightly"
    } else {
        "stable"
    }
}

pub(crate) fn url(id: &str, file: &str) -> String {
    format!(
        "https://host.getaurora.moe/files/v3/games/{}/{id}/{file}",
        channel()
    )
}

fn game_dir(id: &str) -> PathBuf {
    config::root().join("games").join(id)
}

pub(crate) fn wrappers_dir(id: &str) -> PathBuf {
    game_dir(id).join("package").join(WRAPPERS_FOLDER)
}

pub fn md5(path: &Path) -> io::Result<String> {
    let mut hasher = Md5::new();
    io::copy(&mut fs::File::open(path)?, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

pub(crate) fn is_foreign_proxy(id: &str, file: &Path) -> io::Result<bool> {
    let Some(name) = file.file_name() else {
        return Ok(false);
    };
    let wrapper = wrappers_dir(id).join(name);
    if !file.exists() || !wrapper.exists() {
        return Ok(false);
    }

    let hash = md5(file)?;
    // older versions put the Lua loader next to the game as dwmapi.dll
    let lua = crate::lua::runtime_dir(id);
    for source in [wrapper, lua.join(name), lua.join("ScriptingAPI-x64-86.dll")] {
        if source.exists() && md5(&source)? == hash {
            return Ok(false);
        }
    }

    Ok(true)
}

pub fn check_update(engine: &dyn Engine) -> Result<bool> {
    let archive = game_dir(engine.id()).join("Package.zip");
    if !archive.exists() {
        return Ok(true);
    }
    if !downloads::online() {
        return Err(anyhow!("offline, can't check the package for {engine}"));
    }
    let remote = downloads::get_etag(&url(engine.id(), "Package.zip"))
        .with_context(|| format!("failed to get the package hash for {engine}"))?;
    let local = md5(&archive).with_context(|| format!("failed to hash {}", archive.display()))?;
    Ok(local != remote)
}

pub fn download(engine: &dyn Engine) -> Result<()> {
    prepare(engine, false)
}

pub(crate) fn validate_files(engine: &dyn Engine) -> Result<()> {
    prepare(engine, true)
}

fn prepare(engine: &dyn Engine, validate: bool) -> Result<()> {
    let _guard = PACKAGE_PREPARATION
        .lock()
        .map_err(|_| anyhow!("package preparation lock poisoned"))?;
    let archive = game_dir(engine.id()).join("Package.zip");
    let temp = game_dir(engine.id()).join("package_temp");
    let package = game_dir(engine.id()).join("package");

    let update = if validate {
        Ok(!archive.exists())
    } else {
        check_update(engine)
    };
    let outdated = match update {
        Ok(outdated) => outdated,
        Err(e) => {
            warn!("{e:#}, using the package we already have");
            false
        }
    };

    let mut fresh = false;
    if outdated {
        info!("Downloading the {} package for {engine}", channel());
        match downloads::fetch(&url(engine.id(), "Package.zip"), &archive, |_, _| {}) {
            Ok(()) => {
                info!("Downloaded the package for {engine}");
                fresh = true;
            }
            Err(e) => warn!("failed to download the package for {engine}: {e}"),
        }
    }

    if !validate && !fresh && package.exists() {
        return Ok(());
    }
    if !archive.exists() {
        return Err(anyhow!("no package available for {engine}"));
    }

    if temp.exists() {
        fs::remove_dir_all(&temp).with_context(|| format!("failed to clear {}", temp.display()))?;
    }
    if let Err(e) = downloads::extract(&archive, &temp) {
        let _ = fs::remove_dir_all(&temp);
        return Err(e).with_context(|| format!("failed to extract the package for {engine}"));
    }

    let source = single_folder(&temp)
        .with_context(|| format!("failed to read {}", temp.display()))?
        .unwrap_or_else(|| temp.clone());
    // this is not a hack this is a megahack this produces me physical pain but i cba
    // to change the package in CF and idk what @daturas originally named it so 
    // lalalalalalalala
    let misnamed = source.join("Configurations");
    let config = source.join("Configuration");
    if misnamed.exists() && !config.exists() {
        fs::rename(&misnamed, &config)
            .with_context(|| format!("failed to rename {}", misnamed.display()))?;
    }
    if validate {
        let checked = crate::cfg::EverlightConfig::load(&source.join(CONFIG_PATH))
            .and_then(|_| find_wrapper(engine, &source));
        if let Err(e) = checked {
            let _ = fs::remove_dir_all(&temp);
            return Err(e);
        }
    }

    if validate {
        restore_missing(&source, &package)
            .with_context(|| format!("failed to restore missing files in {}", package.display()))?;
    } else if package.exists() {
        mirror_dir(&source, &package)
            .with_context(|| format!("failed to update {}", package.display()))?;
        info!("Updated the stored package for {engine}");
    } else {
        fs::rename(&source, &package)
            .with_context(|| format!("failed to move the package to {}", package.display()))?;
        info!("Stored the new package for {engine}");
    }
    if temp.exists() {
        fs::remove_dir_all(&temp)
            .with_context(|| format!("failed to remove {}", temp.display()))?;
    }
    Ok(())
}

pub fn install(engine: &dyn Engine, modules_allowed: bool, lua: bool) -> Result<PathBuf> {
    let target = engine
        .package_install_dir()
        .with_context(|| format!("{engine} has no package directory"))?
        .join(INSTALL_FOLDER);
    let package = game_dir(engine.id()).join("package");
    let mut everlight = cfg::EverlightConfig::load(&package.join(CONFIG_PATH))?;
    everlight.security.third_party_modules = modules_allowed;
    everlight.security.lua_scripting = lua;
    let mut changed = vec![(CONFIG_PATH, toml::to_string(&everlight)?)];
    if crate::storage::asset_loader(engine.id()) {
        let sig = cfg::asset_loader_sig(&package.join(SIG_PATH))?;
        changed.push((SIG_PATH, sig));
    }
    #[cfg(windows)]
    {
        crate::launcher::add_injected(engine.id(), crate::Injected::Folder(target.clone()));
        crate::deployment::package(engine.id(), &package, &target, &changed)?;
    }
    #[cfg(not(windows))]
    {
        mirror_package(&package, &target)
            .with_context(|| format!("failed to copy the package to {}", target.display()))?;
        for (path, contents) in changed {
            let path = target.join(path);
            fs::write(&path, contents)
                .with_context(|| format!("failed to write {}", path.display()))?;
        }
    }
    info!("Installed the package for {engine} to {}", target.display());
    Ok(target)
}

pub(crate) fn single_folder(dir: &Path) -> io::Result<Option<PathBuf>> {
    let entries = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    match entries.as_slice() {
        [entry] if entry.file_type()?.is_dir() => Ok(Some(entry.path())),
        _ => Ok(None),
    }
}

#[cfg(not(windows))]
fn mirror_package(src: &Path, dst: &Path) -> io::Result<()> {
    prune_dir(src, dst)?;
    let wrappers = dst.join(WRAPPERS_FOLDER);
    if wrappers.exists() {
        fs::remove_dir_all(&wrappers)?;
    }
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        if entry.file_name().eq_ignore_ascii_case(WRAPPERS_FOLDER) {
            continue;
        }
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            sync_dir(&entry.path(), &to)?;
        } else {
            fs::copy(entry.path(), &to)?;
        }
    }
    Ok(())
}

fn sync_dir(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            sync_dir(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

fn restore_missing(src: &Path, dst: &Path) -> io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            restore_missing(&entry.path(), &target)?;
        } else if !target.try_exists()? {
            fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

fn mirror_dir(src: &Path, dst: &Path) -> io::Result<()> {
    prune_dir(src, dst)?;
    sync_dir(src, dst)
}

fn prune_dir(src: &Path, dst: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(dst) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let entry = entry?;
        let target = entry.path();
        let source = src.join(entry.file_name());
        let is_dir = entry.file_type()?.is_dir();
        match fs::metadata(&source) {
            Ok(meta) if meta.is_dir() == is_dir => {
                if is_dir {
                    prune_dir(&source, &target)?;
                }
            }
            Ok(_) => remove(&target, is_dir)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => remove(&target, is_dir)?,
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn remove(path: &Path, is_dir: bool) -> io::Result<()> {
    if is_dir {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    }
}

pub fn get_wrapper(engine: &dyn Engine) -> Result<PathBuf> {
    find_wrapper(engine, &game_dir(engine.id()).join("package"))
}

fn find_wrapper(engine: &dyn Engine, package: &Path) -> Result<PathBuf> {
    let (_, proxy) = engine.selected_loader();
    let proxy = format!("{proxy}.dll");
    let wrappers = package.join(WRAPPERS_FOLDER);

    let wrapper = fs::read_dir(&wrappers)
        .with_context(|| format!("failed to read {}", wrappers.display()))?
        .collect::<io::Result<Vec<_>>>()?
        .into_iter()
        .map(|entry| entry.path())
        .find(|path| {
            path.is_file()
                && path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().eq_ignore_ascii_case(&proxy))
        })
        .with_context(|| {
            format!(
                "loader proxy {proxy} does not exist in {}",
                wrappers.display()
            )
        })?;
    info!("Using the {proxy} loader proxy for {engine}");
    Ok(wrapper)
}

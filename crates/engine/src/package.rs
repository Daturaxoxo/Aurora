use crate::Engine;

use anyhow::{Context, Result, anyhow};
use log::*;
use shared::config::{self, key};
use shared::downloads;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub fn download(engine: &dyn Engine) -> Result<()> {
    let nightly = env!("AURORA_NIGHTLY") == "true";
    let channel = if nightly { "nightly" } else { "stable" };
    let url = format!(
        "https://host.getaurora.moe/files/v3/games/{channel}/{}/Package.zip",
        engine.id()
    );
    let bin_dir = engine.bin_dir();
    let archive = bin_dir.join("Package.zip");
    let temp = bin_dir.join("package_temp");
    let package = bin_dir.join("package");

    if temp.exists() {
        fs::remove_dir_all(&temp).with_context(|| format!("failed to clear {}", temp.display()))?;
    }

    let fetched = if downloads::online() {
        info!("Downloading the {channel} package for {engine}");
        downloads::fetch(&url, &archive, |_, _| {})
            .with_context(|| format!("failed to download the package for {engine}"))
            .and_then(|()| {
                downloads::extract(&archive, &temp)
                    .with_context(|| format!("failed to extract the package for {engine}"))
            })
    } else {
        Err(anyhow!("offline, not downloading the package for {engine}"))
    };
    let _ = fs::remove_file(&archive);

    if let Err(e) = fetched {
        let _ = fs::remove_dir_all(&temp);
        if package.exists() {
            warn!("{e:#}, using the package we already have");
            return Ok(());
        }
        return Err(e);
    }

    info!("Downloaded and extracted the package for {engine}");

    let nested = temp.join("Package");
    let source = if nested.is_dir() {
        nested
    } else {
        temp.clone()
    };

    if package.exists() {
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

pub fn install(engine: &dyn Engine) -> Result<()> {
    let target = engine
        .package_extract_dir()
        .with_context(|| format!("{engine} has no package directory"))?;
    let package = engine.bin_dir().join("package");
    sync_dir(&package, &target)
        .with_context(|| format!("failed to copy the package to {}", target.display()))?;
    info!("Installed the package for {engine} to {}", target.display());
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

pub fn customize(engine: &dyn Engine) -> Result<()> {
    let proxy = format!(
        "{}.dll",
        config::setting::<String>(engine.id(), key::LOADER_PROXY)
            .unwrap_or_else(|| "version".into())
    );
    let wrappers = engine
        .package_extract_dir()
        .with_context(|| format!("{engine} has no package directory"))?
        .join("Wrappers");

    let dlls: Vec<_> = fs::read_dir(&wrappers)
        .with_context(|| format!("failed to read {}", wrappers.display()))?
        .collect::<io::Result<Vec<_>>>()?
        .into_iter()
        .filter(|entry| {
            entry
                .path()
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
        })
        .collect();

    if !dlls.iter().any(|entry| {
        entry
            .file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case(&proxy)
    }) {
        return Err(anyhow!(
            "loader proxy {proxy} does not exist in {}",
            wrappers.display()
        ));
    }

    for entry in dlls {
        if !entry
            .file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case(&proxy)
        {
            fs::remove_file(entry.path())
                .with_context(|| format!("failed to remove {}", entry.path().display()))?;
        }
    }
    info!("Customized the package for {engine}, using the {proxy} loader proxy");
    Ok(())
}

pub fn get_wrapper(engine: &dyn Engine) -> Result<PathBuf> {
    let wrappers = engine
        .package_extract_dir()
        .with_context(|| format!("{engine} has no package directory"))?
        .join("Wrappers");

    let mut dlls: Vec<PathBuf> = fs::read_dir(&wrappers)
        .with_context(|| format!("failed to read {}", wrappers.display()))?
        .collect::<io::Result<Vec<_>>>()?
        .into_iter()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("dll"))
        })
        .collect();

    match dlls.len() {
        0 => Err(anyhow!("no wrapper found in {}", wrappers.display())),
        1 => Ok(dlls.remove(0)),
        count => Err(anyhow!(
            "expected one wrapper in {}, found {count}",
            wrappers.display()
        )),
    }
}

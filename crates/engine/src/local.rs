// this file is used for Linux, replicating the interface that deployment.rs has
// so we can just swap the 2 files depending on the platform

use anyhow::Result;
use std::fs;
use std::io;
use std::path::Path;

fn gone(result: io::Result<()>) -> Result<()> {
    match result {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

pub fn ready() -> Result<()> {
    Ok(())
}

pub fn write(_: &str, path: &Path, data: impl AsRef<[u8]>) -> Result<()> {
    gone(fs::remove_file(path))?;
    Ok(fs::write(path, data)?)
}

pub fn copy(_: &str, from: &Path, to: &Path) -> Result<()> {
    gone(fs::remove_file(to))?;
    fs::copy(from, to)?;
    Ok(())
}

pub fn directory(_: &str, path: &Path) -> Result<()> {
    Ok(fs::create_dir_all(path)?)
}

pub fn remove_file(_: &str, path: &Path) -> Result<()> {
    gone(fs::remove_file(path))
}

pub fn remove_folder(_: &str, path: &Path) -> Result<()> {
    gone(fs::remove_dir_all(path))
}

pub fn rename(_: &str, from: &Path, to: &Path) -> Result<()> {
    Ok(fs::rename(from, to)?)
}

pub fn link(_: &str, from: &Path, to: &Path) -> Result<()> {
    Ok(fs::hard_link(from, to)?)
}

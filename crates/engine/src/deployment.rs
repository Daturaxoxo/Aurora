use crate::Injected;
use anyhow::{Context, Result};
use ipc::{Action, Request};
use std::path::Path;

fn plan(id: &str, action: Action) -> Result<Request> {
    let engine = crate::get(id).context("Unknown game")?;
    let removed_from = match &action {
        Action::RemoveFile(path) | Action::RemoveFolder(path) => path
            .ancestors()
            .find(|dir| engine.verified_bin(dir).is_some())
            .map(Path::to_path_buf),
        _ => None,
    };
    let root = removed_from
        .or_else(|| engine.install_dir())
        .context("Missing game directory")?;

    Ok(Request {
        game: id.into(),
        root,
        action,
    })
}

pub fn ready() -> Result<()> {
    ipc::ready()
}

pub fn request(id: &str, action: Action, data: &[u8]) -> Result<()> {
    ipc::call(plan(id, action)?, data)
}

pub fn write(id: &str, path: &Path, data: impl AsRef<[u8]>) -> Result<()> {
    request(id, Action::Write(path.into()), data.as_ref())
}

pub fn copy(id: &str, from: &Path, to: &Path) -> Result<()> {
    let file = std::fs::File::open(from)?;
    let size = file.metadata()?.len();
    ipc::stream(plan(id, Action::Write(to.into()))?, file, size)
}

pub fn directory(id: &str, path: &Path) -> Result<()> {
    request(id, Action::Directory(path.into()), &[])
}

pub fn remove_file(id: &str, path: &Path) -> Result<()> {
    request(id, Action::RemoveFile(path.into()), &[])
}

pub fn remove_folder(id: &str, path: &Path) -> Result<()> {
    request(id, Action::RemoveFolder(path.into()), &[])
}

pub fn rename(id: &str, from: &Path, to: &Path) -> Result<()> {
    let (from, to) = (from.into(), to.into());
    request(id, Action::Rename { from, to }, &[])
}

pub fn link(id: &str, from: &Path, to: &Path) -> Result<()> {
    let (from, to) = (from.into(), to.into());
    request(id, Action::Link { from, to }, &[])
}

pub fn remove(id: &str, entry: &Injected) -> Result<()> {
    match entry {
        Injected::File(p) => remove_file(id, p),
        Injected::Folder(p) => remove_folder(id, p),
    }
}

pub fn package(id: &str, src: &Path, dst: &Path, config_path: &Path, contents: &str) -> Result<()> {
    remove_folder(id, dst)?;

    for item in jwalk::WalkDir::new(src).skip_hidden(false) {
        let item = item?;
        let path = item.path();

        let relative = path.strip_prefix(src)?;
        if relative
            .iter()
            .next()
            .is_some_and(|p| p.eq_ignore_ascii_case("Wrappers"))
        {
            continue;
        }

        let target = dst.join(relative);
        if item.file_type().is_dir() {
            directory(id, &target)?;
        } else if item.file_type().is_file()
            && relative.as_os_str().eq_ignore_ascii_case(config_path)
        {
            write(id, &target, contents)?;
        } else if item.file_type().is_file() {
            copy(id, &path, &target)?;
        } else {
            anyhow::bail!("Unsupported package entry {}", path.display());
        }
    }
    Ok(())
}

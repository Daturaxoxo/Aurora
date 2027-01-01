use anyhow::{Context, Result, bail, ensure};
use engine::{Engine, LaunchInfo, StartMethod, mods};
use ipc::{Action, Request};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::windows::{
    fs::{MetadataExt, OpenOptionsExt},
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::path::{Component, Path, PathBuf, Prefix};
use windows_sys::Win32::{Storage::FileSystem::*, System::Threading::*};

pub fn main() -> Result<()> {
    let pid = std::env::args()
        .nth(1)
        .context("Missing Aurora PID")?
        .parse()?;
    ipc::serve(ipc::connect(pid)?, apply)
}

// does protection against aliases, streams and path traversals
fn local(path: &Path) -> bool {
    let mut parts = path.components();
    matches!(parts.next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)))
        && parts.next() == Some(Component::RootDir)
        && path.parent().is_some()
        && parts.all(|part| {
            matches!(part,Component::Normal(s) if {
                let name=s.to_string_lossy();
                !name.contains([':', '\0']) && !name.ends_with([' ','.'])
            })
        })
}

fn pin(dir: &Path, create: bool) -> Result<Vec<File>> {
    let mut held = Vec::new();
    for path in dir
        .ancestors()
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .skip(1)
    {
        if create && !path.try_exists()? {
            fs::create_dir(path)?;
        }

        let file = OpenOptions::new()
            .access_mode(FILE_READ_ATTRIBUTES)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        let meta = file.metadata()?;
        ensure!(
            meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Unsafe directory {}",
            path.display()
        );

        held.push(file);
    }

    Ok(held)
}

fn moddable(engine: &dyn Engine, bin: &Path, path: &Path, action: &Action) -> bool {
    let (Some(manager), Some(game)) = (engine.mod_manager(), bin.ancestors().nth(2)) else {
        return false;
    };
    if matches!(action, Action::Link { .. }) && !mods::is_mod_file(path, &manager.naming()) {
        return false;
    }

    let content = game.join("Content");
    let paks = content.join("Paks");
    if path == paks.join(mods::LAYOUT_FILE) {
        return matches!(action, Action::Write(_));
    }

    let staged = path
        .strip_prefix(&paks)
        .ok()
        .and_then(|relative| relative.iter().next())
        .is_some_and(|folder| {
            let folder = folder.to_string_lossy();
            [mods::INSTALLING_PREFIX, mods::REPLACED_PREFIX]
                .iter()
                .any(|prefix| folder.starts_with(prefix))
        });

    staged
        || mods::MOD_DIRS
            .iter()
            .map(|dir| paks.join(dir))
            .chain([content.join(mods::PROFILES_DIR)])
            .any(|dir| {
                path.starts_with(&dir) && (path != dir || matches!(action, Action::Directory(_)))
            })
}

fn allowed(engine: &dyn Engine, root: &Path, bin: &Path, path: &Path, action: &Action) -> bool {
    if !local(path) {
        return false;
    }

    let moddable = moddable(engine, bin, path, action);
    if moddable || matches!(action, Action::Rename { .. } | Action::Link { .. }) {
        return moddable;
    }

    let file = matches!(action, Action::Write(_) | Action::RemoveFile(_));
    if file && (path.parent() == Some(bin) || (engine.id() == "nte" && path.parent() == Some(root)))
    {
        return engine
            .loaders()
            .iter()
            .flat_map(|l| l.proxies)
            .any(|(proxy, _)| {
                path.file_name()
                    .is_some_and(|p| p.eq_ignore_ascii_case(format!("{proxy}.dll")))
            });
    }

    let addons = bin
        .ancestors()
        .nth(2)
        .map(|game| game.join("Content/Paks").join(mods::ADDONS_DIR));
    for folder in [Some(bin.join("Everlight")), addons].into_iter().flatten() {
        if path == folder {
            return !file;
        }
        if path.starts_with(&folder) {
            return matches!(action, Action::Directory(_) | Action::Write(_));
        }
    }

    if engine.lua().is_none() {
        return false;
    }
    let runtime = bin.join("ue4ss");
    for mods in [runtime.join("Mods"), bin.join("Mods")] {
        if let Ok(relative) = path.strip_prefix(&mods) {
            let count = relative.components().count();
            if matches!(action, Action::RemoveFolder(_)) {
                return count == 1;
            }
            if mods == bin.join("Mods") {
                return (count == 2
                    && (relative.ends_with("enabled.txt")
                        || relative.ends_with("Scripts") && !file))
                    || (count == 3 && relative.ends_with("Scripts/main.lua") && file);
            }
        }
    }

    path.starts_with(&runtime)
        && !matches!(action, Action::RemoveFolder(_))
        && (!file || path != runtime)
}

fn apply(Request { game, root, action }: Request, data: &mut dyn Read) -> Result<()> {
    let engine = engine::get(&game).context("Unknown game")?;

    ensure!(local(&root), "Invalid game directory");

    let _root = pin(&root, false)?;
    let bin = engine
        .verified_bin(&root)
        .context("Unrecognized game installation")?;
    let _bin = pin(&bin, false)?;

    let (source, path) = match &action {
        Action::Launch { direct, launcher } => {
            return launch(engine, &root, *direct, launcher.as_deref()).map(drop);
        }
        Action::Stop { pids, launcher } => {
            return stop(engine, &root, pids, launcher.as_deref());
        }
        Action::Directory(p)
        | Action::Write(p)
        | Action::RemoveFile(p)
        | Action::RemoveFolder(p) => (None, p),
        Action::Rename { from, to } | Action::Link { from, to } => (Some(from), to),
    };
    for path in source.into_iter().chain([path]) {
        ensure!(
            allowed(engine, &root, &bin, path, &action),
            "Refused target {}",
            path.display()
        );
    }

    let dir = path.parent().context("Missing parent")?;
    if matches!(action, Action::Directory(_)) {
        pin(path, true)?;
        return Ok(());
    }
    if let Some(from) = source {
        let _from = pin(from.parent().context("Missing parent")?, false)?;
        let _to = pin(dir, false)?;
        ensure!(
            from.symlink_metadata()?.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
            "Refused link"
        );
        if matches!(action, Action::Link { .. }) {
            fs::hard_link(from, path)?;
        } else {
            fs::rename(from, path)?;
        }
        return Ok(());
    }
    let _held = match pin(dir, false) {
        Err(e)
            if !matches!(action, Action::Write(_))
                && e.downcast_ref::<io::Error>()
                    .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(());
        }
        result => result?,
    };

    match path.symlink_metadata() {
        Ok(meta) => {
            ensure!(
                meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                "Refused link"
            );
            if matches!(action, Action::RemoveFolder(_)) {
                fs::remove_dir_all(path)?;
            } else {
                fs::remove_file(path)?;
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }

    if matches!(action, Action::Write(_)) {
        io::copy(data, &mut File::create_new(path)?)?;
    }

    Ok(())
}

fn epic_launcher() -> Result<std::path::PathBuf> {
    use windows_sys::{Win32::UI::Shell::*, core::w};

    let mut buffer = vec![0u16; 32768];
    let mut len = buffer.len() as u32;
    let status = unsafe {
        AssocQueryStringW(
            ASSOCF_IS_PROTOCOL,
            ASSOCSTR_EXECUTABLE,
            w!("com.epicgames.launcher"),
            w!("open"),
            buffer.as_mut_ptr(),
            &mut len,
        )
    };
    ensure!(
        status == 0 && len > 1,
        "Epic Games Launcher is not registered"
    );

    let path = PathBuf::from(String::from_utf16(&buffer[..len as usize - 1])?);
    ensure!(
        path.file_name()
            .is_some_and(|s| s.eq_ignore_ascii_case("EpicGamesLauncher.exe")),
        "Unexpected Epic protocol handler"
    );

    Ok(path)
}

fn launch(
    engine: &dyn Engine,
    root: &Path,
    direct: bool,
    found: Option<&Path>,
) -> Result<std::process::Child> {
    let launcher = engine
        .launcher()
        .context("Game does not have support for launching")?;

    let method = if direct {
        StartMethod::Direct
    } else {
        StartMethod::Manual
    };
    let (exe, args) = if let Some(file) = found {
        ensure!(
            local(file) && launcher.is_launcher(file),
            "Unrecognized launcher found: {}", // aye brah i aint know you 😂😂😂😂-d
            file.display()
        );
        (file.to_owned(), Vec::new())
    } else {
        match launcher.launch(&engine.scan_root(root), method)? {
            LaunchInfo::Uri(uri) => (epic_launcher()?, vec![uri.to_owned()]),
            LaunchInfo::Process(process) => {
                ensure!(
                    process.executable_path.starts_with(root),
                    "Launcher outside game directory"
                );
                (process.executable_path, process.arguments)
            }
        }
    };
    ensure!(local(&exe), "Invalid launcher path");

    let dir = exe.parent().context("Missing launcher directory")?;
    let _held = pin(dir, false)?;

    let meta = exe.symlink_metadata()?;
    ensure!(
        meta.is_file() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "Invalid launcher"
    );

    std::process::Command::new(&exe)
        .current_dir(dir)
        .args(args)
        .spawn()
        .with_context(|| format!("Failed to launch {}", exe.display()))
}

fn stop(engine: &dyn Engine, root: &Path, pids: &[u32], found: Option<&Path>) -> Result<()> {
    unsafe {
        let launcher = engine.launcher().context("Unsupported game")?;
        let names = launcher.game_processes(engine.detect_region(root));

        let mut dirs = vec![root.canonicalize()?];
        if let Some(dir) = found
            .filter(|file| local(file) && launcher.is_launcher(file))
            .and_then(Path::parent)
        {
            dirs.push(dir.canonicalize()?);
        }
        let mut stopped = false;
        for &pid in pids {
            let raw = OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE,
                0,
                pid,
            );
            if raw.is_null() {
                continue;
            }

            let process = OwnedHandle::from_raw_handle(raw);
            let exe = ipc::image(&process)?.canonicalize()?;
            if !dirs.iter().any(|dir| exe.starts_with(dir))
                || !names.iter().any(|name| {
                    exe.file_name()
                        .is_some_and(|s| s.eq_ignore_ascii_case(name))
                })
            {
                continue;
            }

            if TerminateProcess(process.as_raw_handle(), 1) == 0 {
                return Err(io::Error::last_os_error().into());
            }

            stopped = true;
        }

        if !stopped {
            bail!("No verified game process could be stopped");
        }

        Ok(())
    }
}

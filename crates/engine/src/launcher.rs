use crate::{Engine, Injected, Launcher, addons, lua, modules, monitor, package, storage};
#[cfg(not(windows))]
use crate::{LaunchInfo, StartMethod};

use anyhow::{Context, Result, anyhow, ensure};
use log::*;
use shared::config::{self, File, key};
use std::fs;
use std::path::{Path, PathBuf};

pub fn launch(engine: &dyn Engine, vanilla: bool, allow_mismatch: bool) -> Result<Option<PathBuf>> {
    let Some(launcher) = engine.launcher() else {
        return Err(anyhow!("{engine} does not support launching"));
    };
    if !monitor::begin_launch(engine) {
        return Err(anyhow!("{engine} is already {:?}", monitor::status(engine)));
    }
    let result = run(engine, launcher, vanilla, allow_mismatch);
    match &result {
        Ok(None) => monitor::launch_spawned(engine),
        _ => monitor::launch_failed(engine),
    }
    result
}

fn run(
    engine: &dyn Engine,
    launcher: &dyn Launcher,
    vanilla: bool,
    allow_mismatch: bool,
) -> Result<Option<PathBuf>> {
    ensure!(!storage::moving(), "the mods are being moved");

    #[cfg(windows)]
    {
        ipc::ready()?;
        launcher.cleanup()?;
    }
    #[cfg(not(windows))]
    if let Err(e) = launcher.cleanup() {
        warn!("{e:#}");
    }

    if !vanilla && let Some(file) = inject(engine, launcher, allow_mismatch)? {
        return Ok(Some(file));
    }
    start(engine, launcher)?;
    Ok(None)
}

fn inject(
    engine: &dyn Engine,
    launcher: &dyn Launcher,
    allow_mismatch: bool,
) -> Result<Option<PathBuf>> {
    package::download(engine)?;

    let wrapper = package::get_wrapper(engine)?;
    let wrapper_name = wrapper
        .file_name()
        .with_context(|| format!("{} has no file name", wrapper.display()))?;
    let destinations: Vec<PathBuf> = launcher
        .get_inject_destinations()
        .with_context(|| format!("{engine} could not get inject destinations"))?
        .into_iter()
        .map(|dir| dir.join(wrapper_name))
        .collect();
    if !allow_mismatch {
        for dest in &destinations {
            if package::is_foreign_proxy(engine.id(), dest)
                .with_context(|| format!("failed to hash {}", dest.display()))?
            {
                warn!("{} doesn't match our package", dest.display());
                return Ok(Some(dest.clone()));
            }
        }
    }

    let modules_allowed =
        config::setting::<bool>(engine.id(), key::THIRD_PARTY_MODULES).unwrap_or(false);
    let lua_enabled = lua::enabled(engine);
    let installed = package::install(engine, modules_allowed, lua_enabled)?;

    #[cfg(not(windows))]
    launcher.add_injected_folder(installed.clone());
    if modules_allowed {
        modules::deploy(engine, &installed)?;
    }
    addons::deploy(engine, &installed)?;

    if lua_enabled {
        lua::deploy(engine, &installed)?;
    }
    for dest in destinations {
        launcher.add_injected_file(dest.clone());

        #[cfg(windows)]
        let copied = crate::deployment::copy(engine.id(), &wrapper, &dest);
        #[cfg(not(windows))]
        let copied = std::fs::copy(&wrapper, &dest);
        copied.with_context(|| {
            format!("failed to copy {} to {}", wrapper.display(), dest.display())
        })?;
    }
    Ok(None)
}

#[cfg(windows)]
fn start(engine: &dyn Engine, launcher: &dyn Launcher) -> Result<()> {
    info!("Launching {engine} through AuroraEngine");
    let direct = direct(engine);
    let launcher = engine
        .install_dir()
        .and_then(|root| launcher.find_launcher(&root));
    crate::deployment::request(engine.id(), ipc::Action::Launch { direct, launcher }, &[])
}

#[cfg(not(windows))]
fn start(engine: &dyn Engine, launcher: &dyn Launcher) -> Result<()> {
    let install = crate::install(engine).with_context(|| format!("{engine} is not installed"))?;
    let method = if direct(engine) {
        StartMethod::Direct
    } else {
        StartMethod::Manual
    };
    let launch_info = match launcher.launch(&install, method)? {
        LaunchInfo::Uri(uri) => {
            info!("Launching {engine} via {uri}");
            return open::that_detached(uri).with_context(|| format!("Failed to open {uri}"));
        }
        LaunchInfo::Process(process) => process,
    };

    info!(
        "Launching {}: {}",
        engine.name(),
        launch_info.executable_path.display()
    );
    debug!("Launch arguments: {:?}", launch_info.arguments);

    #[cfg(target_os = "linux")]
    {
        // launch via proton
        // TODO(IMPORTANT): missing from v2:
        //         proton_args: text(&profile, game, ProfileKey::ProtonArgs),
        //         proton_version: text(&profile, game, ProfileKey::ProtonVersion),
        //         proton_custom_path: text(&profile, game, ProfileKey::ProtonCustomPath),
        todo!();
        Ok(())
    }

    #[cfg(not(target_os = "linux"))]
    {
        std::process::Command::new(&launch_info.executable_path)
            .args(&launch_info.arguments)
            .current_dir(&launch_info.working_directory)
            .envs(launch_info.environment.iter().map(|(k, v)| (k, v)))
            .spawn()
            .map_err(|e| anyhow!("Failed to launch {}: {e}", engine.name()))?;
        Ok(())
    }
}

pub(crate) fn untracked_injections(launcher: &dyn Launcher) -> Result<Vec<Injected>> {
    let Some(root) = launcher.install_dir() else {
        return Ok(Vec::new());
    };
    let root = root.canonicalize()?;
    let mut entries = Vec::new();
    let wrappers = package::wrappers_dir(launcher.id());
    for dir in launcher.get_inject_destinations().into_iter().flatten() {
        for (proxy, _) in launcher.loaders().iter().flat_map(|loader| loader.proxies) {
            let name = format!("{proxy}.dll");
            let target = dir.join(&name);
            if matches_source(&root, &target, &wrappers.join(name))? {
                entries.push(Injected::File(target));
            }
        }
    }

    let storage = launcher.mod_manager().and_then(|manager| manager.storage());
    if let Some(storage) = storage.filter(|storage| storage.addons.is_dir()) {
        entries.push(Injected::Folder(storage.addons));
    }

    if let Some(target) = launcher.lua().and_then(|lua| lua.deploy_dir()) {
        let runtime = lua::runtime_dir(launcher.id());
        let source = runtime.join("ue4ss");
        if source.is_dir() {
            for entry in jwalk::WalkDir::new(&source).skip_hidden(false) {
                let entry = entry?;
                if entry.file_type().is_file() {
                    let path = entry.path();
                    let destination = target.join(path.strip_prefix(&runtime)?);
                    if matches_source(&root, &destination, &path)? {
                        entries.push(Injected::File(destination));
                    }
                }
            }
        }
    }
    Ok(entries)
}

fn matches_source(root: &Path, target: &Path, source: &Path) -> Result<bool> {
    let regular_file = |path: &Path| match fs::symlink_metadata(path) {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    };
    Ok(regular_file(target)?
        && regular_file(source)?
        && target.canonicalize()?.starts_with(root)
        && fs::read(target)? == fs::read(source)?)
}

pub(crate) fn add_injected(id: &str, entry: Injected) {
    let mut entries = injected(id);
    if entries.contains(&entry) {
        return;
    }
    entries.push(entry);
    config::set(&File::State, &injected_key(id), entries);
}

pub(crate) fn set_injected(id: &str, entries: Vec<Injected>) {
    if entries.is_empty() {
        config::remove(&File::State, &injected_key(id));
    } else {
        config::set(&File::State, &injected_key(id), entries);
    }
}

pub(crate) fn injected(id: &str) -> Vec<Injected> {
    config::get(&File::State, &injected_key(id)).unwrap_or_default()
}

fn injected_key(id: &str) -> String {
    format!("{}.{id}", key::INJECTED)
}

fn direct(engine: &dyn Engine) -> bool {
    config::setting::<String>(engine.id(), key::START_METHOD).as_deref() == Some("direct")
}

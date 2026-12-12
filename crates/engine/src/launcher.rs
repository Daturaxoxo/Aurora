use crate::{Engine, Injected, Launcher, StartMethod, monitor, package};

use anyhow::{Context, Result, anyhow};
use log::*;
use shared::config::{self, File, key};

pub fn launch(engine: &dyn Engine) -> Result<()> {
    let Some(launcher) = engine.launcher() else {
        return Err(anyhow!("{engine} does not support launching"));
    };
    if !monitor::begin_launch(engine) {
        return Err(anyhow!("{engine} is already {:?}", monitor::status(engine)));
    }
    let result = run(engine, launcher);
    match &result {
        Ok(()) => monitor::launch_spawned(engine),
        Err(_) => monitor::launch_failed(engine),
    }
    result
}

fn run(engine: &dyn Engine, launcher: &dyn Launcher) -> Result<()> {
    package::download(engine)?;
    package::install(engine)?;
    package::customize(engine)?;
    let wrapper = package::get_wrapper(engine)?;
    let wrapper_name = wrapper
        .file_name()
        .with_context(|| format!("{} has no file name", wrapper.display()))?;
    // if none of the package::* functions above errored,
    // package_extract_dir can't be None (safe to unwrap)
    launcher.add_injected_folder(engine.package_extract_dir().unwrap());

    for dest in launcher
        .get_inject_destinations()
        .with_context(|| format!("{engine} could not get inject destinations"))?
    {
        let dest = dest.join(wrapper_name);
        launcher.add_injected_file(dest.clone());
        std::fs::copy(&wrapper, &dest)
            .with_context(|| format!("failed to copy {} to {}", wrapper.display(), dest.display()))?;
    }
    std::fs::remove_file(&wrapper)?;

    let install = crate::install(engine).with_context(|| format!("{engine} is not installed"))?;
    let start_method = match config::setting::<String>(engine.id(), key::START_METHOD).as_deref() {
        Some("direct") => StartMethod::Direct,
        _ => StartMethod::Manual,
    };
    let launch_info = launcher.launch(install.distribution, install.region, start_method)?;

    //TODO(IMPORTANT): missing from v2:
    //         injected_plugins: records(&profile),
    //         proton_args: text(&profile, game, ProfileKey::ProtonArgs),
    //         proton_version: text(&profile, game, ProfileKey::ProtonVersion),
    //         proton_custom_path: text(&profile, game, ProfileKey::ProtonCustomPath),

    // missing step here to inject all the files where they belong

    info!(
        "Launching {}: {}",
        engine.name(),
        launch_info.executable_path.display()
    );
    debug!("Launch arguments: {:?}", launch_info.arguments);

    #[cfg(target_os = "linux")]
    {
        // launch via proton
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

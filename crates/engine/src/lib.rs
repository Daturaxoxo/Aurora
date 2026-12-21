use anyhow::Result;
use log::*;
use serde::{Deserialize, Serialize};
use shared::config::{self, File, key};

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, RwLock};

pub mod cfg;
#[cfg(windows)]
mod deployment;
pub mod launcher;
pub mod lua;
pub mod mods;
pub mod modules;
pub mod monitor;
pub mod nte;
pub mod package;
pub mod pathfind;
pub mod sp;

pub static ENGINES: &[&dyn Engine] = &[&nte::Nte::new(), &sp::Sp::new()];

static INSTALLS: LazyLock<RwLock<HashMap<&'static str, InstallInfo>>> =
    LazyLock::new(Default::default);

pub fn get(id: &str) -> Option<&'static dyn Engine> {
    ENGINES.iter().copied().find(|engine| engine.id() == id)
}

pub fn install(engine: &dyn Engine) -> Option<InstallInfo> {
    cached_install(engine).or_else(|| refresh(engine))
}

pub(crate) fn cached_install(engine: &dyn Engine) -> Option<InstallInfo> {
    INSTALLS.read().ok()?.get(engine.id()).cloned()
}

pub fn refresh(engine: &dyn Engine) -> Option<InstallInfo> {
    let info = engine.scan_root(&engine.install_dir()?);
    info!(
        "Detected {engine}: {:?} / {:?}",
        info.distribution, info.region
    );
    INSTALLS.write().ok()?.insert(engine.id(), info.clone());
    Some(info)
}

pub fn active() -> Option<&'static dyn Engine> {
    let id: String = config::get(&File::State, key::ACTIVE_GAME)?;
    get(&id)
}

pub fn active_id() -> Option<&'static str> {
    active().map(|engine| engine.id())
}

pub fn set_active(id: &str) -> bool {
    if get(id).is_none() {
        return false;
    }
    config::set(&File::State, key::ACTIVE_GAME, id);
    info!("Changed active engine to: {id}");
    true
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub enum Distribution {
    Steam,
    Epic,
    Standalone,
    #[default]
    Unknown,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub enum Region {
    Global,
    China,
    Taiwan,
    #[default]
    Unknown,
}

pub struct RegionInfo<'a> {
    pub launcher_process: &'a str,
    pub helper_processes: &'a [&'a str],
}

#[derive(Clone, Debug)]
pub struct InstallInfo {
    pub root: PathBuf,
    pub distribution: Distribution,
    pub region: Region,
}

impl InstallInfo {
    pub fn new(root: PathBuf, distribution: Distribution, region: Region) -> Self {
        Self {
            root,
            distribution,
            region,
        }
    }
}

pub enum CompatLayer {
    None,
    Proton,
}

pub struct CompatInfo {
    pub compat_layer: CompatLayer,
    pub dll_overrides: Vec<String>,
}

impl CompatInfo {
    pub fn new(compat_layer: CompatLayer, dll_overrides: Vec<String>) -> Self {
        Self {
            compat_layer,
            dll_overrides,
        }
    }
}

pub enum StartMethod {
    Direct,
    Manual,
}

pub enum LaunchInfo {
    Uri(&'static str),
    Process(ProcessLaunch),
}

pub struct ProcessLaunch {
    pub executable_path: PathBuf,
    pub working_directory: PathBuf,
    pub environment: Vec<(String, String)>,
    pub arguments: Vec<String>,
    pub compat: CompatInfo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ModNaming {
    /// Allowed extensions for mods
    pub extensions: &'static [&'static str],

    /// Extensions that need to change for a mod to be disabled
    pub toggle_extensions: &'static [&'static str],

    /// The suffix that is appended when a mod is disabled
    pub disabled_suffix: &'static str,

    /// Suffixes that are ignored when displaying a mod
    pub ignored_suffixes: &'static [&'static str],
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ProxyKind {
    Recommended,
    Crash,
    Audio,
    Network,
    Display,
    Fallback,
    Legacy,
}

pub struct Loader {
    pub id: &'static str,
    pub proxies: &'static [(&'static str, ProxyKind)],
}

pub trait Engine: Send + Sync + 'static {
    fn loaders(&self) -> &'static [Loader];

    fn selected_loader(&self) -> (&'static Loader, &'static str) {
        let file = File::game(self.id());
        let provider = config::get::<String>(&file, key::LOADER_PROVIDER);
        let proxy = config::get::<String>(&file, key::LOADER_PROXY);
        let loaders = self.loaders();
        let loader = loaders
            .iter()
            .find(|l| Some(l.id) == provider.as_deref())
            .unwrap_or(&loaders[0]);
        let proxy = loader
            .proxies
            .iter()
            .copied()
            .find(|p| Some(p.0) == proxy.as_deref())
            .unwrap_or(loader.proxies[0]);
        (loader, proxy.0)
    }

    // Basic functionality that every Game should implement
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn folder_names(&self) -> &[&'static str];
    fn install_dir(&self) -> Option<PathBuf>;
    fn package_install_dir(&self) -> Option<PathBuf>;
    #[cfg(windows)]
    fn verified_bin(&self, root: &Path) -> Option<PathBuf>;
    fn bin_dir(&self) -> PathBuf {
        #[cfg(not(debug_assertions))]
        return std::env::current_exe()
            .unwrap()
            .parent()
            .unwrap()
            .join("Bin")
            .join(self.id());

        #[cfg(debug_assertions)]
        return PathBuf::from("Bin").join(self.id());
    }

    fn detect_distribution(&self, root: &Path) -> Distribution;
    fn detect_region(&self, root: &Path) -> Region;

    fn launchers(&self) -> &[&'static str];
    fn processes(&self) -> &[&'static str];
    fn markers(&self) -> &[&'static str];
    fn scan_root(&self, root: &Path) -> InstallInfo {
        InstallInfo::new(
            root.to_path_buf(),
            self.detect_distribution(root),
            self.detect_region(root),
        )
    }

    fn launch_arguments(&self, distribution: Distribution, region: Region) -> &[&'static str];

    // Extra functionality, depending on the game
    fn launcher(&self) -> Option<&dyn Launcher> {
        None
    }
    fn mod_manager(&self) -> Option<&dyn ModManager> {
        None
    }
    fn model_viewer(&self) -> Option<&dyn ModelViewer> {
        None
    }
    fn addons(&self) -> Option<&dyn Addons> {
        None
    }
    fn gamebanana(&self) -> Option<&dyn GameBanana> {
        None
    }
    fn lua(&self) -> Option<&dyn LuaScripting> {
        None
    }
}

impl std::fmt::Display for dyn Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.name(), self.id())
    }
}

#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum Injected {
    File(PathBuf),
    Folder(PathBuf),
}

pub trait Launcher: Engine {
    fn launch(&self, install: &InstallInfo, start_method: StartMethod) -> Result<LaunchInfo>;
    fn game_processes(&self, region: Region) -> Vec<&'static str>;
    fn after_game_stopped(&self) -> Result<()>;

    /// Where the wrapper should reside
    fn get_inject_destinations(&self) -> Option<Vec<PathBuf>>;
    fn add_injected_file(&self, file: PathBuf) {
        info!("Added injected file: {}", file.display());
        launcher::add_injected(self.id(), Injected::File(file));
    }
    fn add_injected_folder(&self, folder: PathBuf) {
        info!("Added injected folder: {}", folder.display());
        launcher::add_injected(self.id(), Injected::Folder(folder));
    }
    fn get_injected(&self) -> Vec<Injected> {
        launcher::injected(self.id())
    }

    fn cleanup(&self) -> Result<()> {
        let mut remaining = Vec::new();
        let mut failures = Vec::new();
        for entry in self.get_injected() {
            if let Injected::File(file) = &entry {
                match package::is_foreign_proxy(self.id(), file) {
                    Ok(false) => {}
                    Ok(true) => {
                        warn!("Not touching {}, it's not Aurora's.", file.display());
                        continue;
                    }
                    Err(e) => {
                        failures.push(format!("{}: {e}", file.display()));
                        remaining.push(entry);
                        continue;
                    }
                }
            }
            #[cfg(windows)]
            {
                match deployment::remove(self.id(), &entry) {
                    Ok(()) => info!("Cleaned injected {entry:?}"),
                    Err(e) => {
                        failures.push(format!("{entry:?}: {e:#}"));
                        remaining.push(entry);
                    }
                }
            }
            #[cfg(not(windows))]
            {
                let (kind, path, removed) = match &entry {
                    Injected::File(file) => ("file", file, std::fs::remove_file(file)),
                    Injected::Folder(folder) => ("folder", folder, std::fs::remove_dir_all(folder)),
                };
                match removed {
                    Ok(()) => info!("Cleaned injected {kind}: {}", path.display()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        info!("Injected {kind} already gone: {}", path.display())
                    }
                    Err(e) => {
                        failures.push(format!("{}: {e}", path.display()));
                        remaining.push(entry);
                    }
                }
            }
        }
        launcher::set_injected(self.id(), remaining);
        if failures.is_empty() {
            return Ok(());
        }
        Err(anyhow::anyhow!(
            "failed to remove {} injected path(s):\n{}",
            failures.len(),
            failures.join("\n")
        ))
    }
}

pub trait ModManager {
    fn mod_dirs(&self) -> Option<Vec<PathBuf>>;
    fn layout_backup(&self) -> Option<PathBuf>;
    fn naming(&self) -> ModNaming;

    /* install, toggle, list… */
}
pub trait ModelViewer {
    fn content_path(&self) -> Option<PathBuf>;
}
pub trait Addons {
    fn addons_dir(&self) -> PathBuf;
}
pub trait GameBanana {
    fn game_id(&self) -> u32;
}
pub trait LuaScripting {
    fn runtime_url(&self) -> &'static str;
    /// File that exists in the runtime once it's installed
    fn marker(&self) -> &'static str;
    fn deploy_dir(&self) -> Option<PathBuf>;
}

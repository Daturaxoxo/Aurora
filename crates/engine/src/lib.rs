use anyhow::Result;
use log::*;
use shared::config::{self, File, key};

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, RwLock};

pub mod launcher;
pub mod nte;
pub mod pathfind;
pub mod sp;

pub static ENGINES: &[&dyn Engine] = &[&nte::Nte::new(), &sp::Sp::new()];

static INSTALLS: LazyLock<RwLock<HashMap<&'static str, InstallInfo>>> = LazyLock::new(Default::default);

pub fn get(id: &str) -> Option<&'static dyn Engine> {
    ENGINES.iter().copied().find(|engine| engine.id() == id)
}

pub fn install(engine: &dyn Engine) -> Option<InstallInfo> {
    let cached = INSTALLS.read().ok()?.get(engine.id()).cloned();
    cached.or_else(|| refresh(engine))
}

pub fn refresh(engine: &dyn Engine) -> Option<InstallInfo> {
    let info = engine.scan_root(&engine.install_dir()?);
    info!("Detected {engine}: {:?} / {:?}", info.distribution, info.region);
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

pub struct LaunchInfo {
    pub executable_path: PathBuf,
    pub working_directory: PathBuf,
    pub environment: Vec<(String, String)>,
    pub arguments: Vec<String>,
    pub compat: CompatInfo,
}

pub trait Engine: Send + Sync + 'static {
    // Basic functionality that every Game should implement
    fn id(&self) -> &'static str;
    fn name(&self) -> &'static str;
    fn folder_names(&self) -> &[&'static str];
    fn install_dir(&self) -> Option<PathBuf>;
    fn bin_dir(&self) -> PathBuf {
        PathBuf::from("Bin").join(self.id())
    }

    fn detect_distribution(&self, root: &Path) -> Distribution;
    fn detect_region(&self, root: &Path) -> Region;

    fn launchers(&self) -> &[&'static str];
    fn processes(&self) -> &[&'static str];
    fn markers(&self) -> &[&'static str];
    fn scan_root(&self, root: &Path) -> InstallInfo {
        InstallInfo::new(root.to_path_buf(), self.detect_distribution(root), self.detect_region(root))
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
}

impl std::fmt::Display for dyn Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.name(), self.id())
    }
}

pub trait Launcher {
    fn launch(
        &self,
        distribution: Distribution,
        region: Region,
        start_method: StartMethod,
    ) -> Result<LaunchInfo>;
}
pub trait ModManager {
    fn mods_dir(&self) -> PathBuf; /* install, toggle, list… */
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

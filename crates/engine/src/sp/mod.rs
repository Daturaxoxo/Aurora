mod mods;

use std::path::{Path, PathBuf};

use crate::{
    Addons, CompatInfo, CompatLayer, Distribution, Engine, GameBanana, InstallInfo, LaunchInfo,
    Launcher, LuaScripting, ModelViewer, ProcessLaunch, Region, StartMethod, pathfind,
};
use anyhow::{Context, Result, bail};
use shared::config::{self, File, key};

const CLIENT: &str = "SilverPalaceClient.exe";
const WIN64: &str = "SilverPalace/Binaries/Win64";
const PAKS: &str = "SilverPalace/Content/Paks/";
const EPIC_MARKER: &str = "SilverPalace/Binaries/Win64/EOSSDK-Win64-Shipping.dll";
const EPIC_URI: &str =
    "com.epicgames.launcher://apps/2a4ea9858dfc4c838604d7539c0f468a?action=launch&silent=true";
const CONTENT: &str = "SilverPalace/Content";
const LAUNCHER: &str = "Launcher.exe";
const CN_LAUNCHER: &str = "SilverPalaceLauncherCN.exe";
const BILIBILI_FOLDER: &str = "Silver Palace BiliBili";

fn bilibili_client(root: &Path) -> PathBuf {
    root.join("Game").join(BILIBILI_FOLDER)
}

fn install_root(path: PathBuf) -> PathBuf {
    let mut parts = path.iter();
    let mut pop = |name: &str| {
        parts
            .next_back()
            .is_some_and(|p| p.eq_ignore_ascii_case(name))
    };
    if pop(BILIBILI_FOLDER) && pop("Game") {
        let root = parts.as_path();
        if root.join(LAUNCHER).is_file() && bilibili_client(root).join(CLIENT).is_file() {
            return root.to_owned();
        }
    }
    path
}

fn has_cn_launcher(dir: &Path) -> bool {
    dir.join(CN_LAUNCHER).is_file()
        || dir.read_dir().is_ok_and(|entries| {
            entries
                .flatten()
                .any(|entry| entry.path().join(CN_LAUNCHER).is_file())
        })
}

#[cfg(windows)]
fn registered_dir(suffix: &str) -> Option<PathBuf> {
    use windows_sys::Win32::System::Registry::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

    [
        (HKEY_LOCAL_MACHINE, "SOFTWARE"),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node"),
        (HKEY_CURRENT_USER, "SOFTWARE"),
    ]
    .into_iter()
    .find_map(|(hive, base)| {
        let key = format!(
            r"{base}\Microsoft\Windows\CurrentVersion\Uninstall\SilverPalaceLauncher{suffix}"
        );
        let read = |name| pathfind::registry_string(hive as isize, &key, name);
        let valid = |dir: &PathBuf| {
            dir.join(LAUNCHER).is_file()
                && (suffix != "Bilibili"
                    || (dir.is_absolute() && bilibili_client(dir).join(CLIENT).is_file()))
        };
        ["InstallLocation", "InstallPath"]
            .into_iter()
            .filter_map(read)
            .map(|dir| PathBuf::from(dir.to_string_lossy().trim().trim_matches('"')))
            .find(|dir| !dir.as_os_str().is_empty() && valid(dir))
            .or_else(|| {
                let icon = read("DisplayIcon")?;
                let icon = icon.to_string_lossy();
                let file = icon.rsplit_once(',').map_or(&*icon, |(path, _)| path);
                Path::new(file.trim().trim_matches('"'))
                    .parent()
                    .map(Path::to_owned)
                    .filter(valid)
            })
    })
}

#[cfg(not(windows))]
fn registered_dir(_: &str) -> Option<PathBuf> {
    None
}

#[derive(Default)]
pub struct Sp;

impl Sp {
    fn client_dir(&self, root: &Path) -> Option<PathBuf> {
        [
            root.to_owned(),
            root.join("Silver Palace"),
            root.join("Game/Silver Palace Epic"),
            root.join("epic/Game/Silver Palace Epic"),
            bilibili_client(root),
        ]
        .into_iter()
        .find(|dir| dir.join(CLIENT).is_file() || dir.join(EPIC_MARKER).is_file())
    }

    pub const fn new() -> Self {
        Self
    }
}

impl Engine for Sp {
    fn loaders(&self) -> &'static [crate::Loader] {
        use crate::ProxyKind::*;
        &[crate::Loader {
            id: "everlight",
            proxies: &[
                ("dbghelp", Recommended),
                ("winmm", Audio),
                ("winhttp", Network),
                ("dwmapi", Fallback),
                ("xinput1_4", Legacy),
            ],
        }]
    }

    fn id(&self) -> &'static str {
        "sp"
    }

    fn name(&self) -> &'static str {
        "Silver Palace"
    }

    fn folder_names(&self) -> &[&'static str] {
        &["Silver Palace", "Silver Palace Epic", BILIBILI_FOLDER, "SP"]
    }

    fn install_dir(&self) -> Option<PathBuf> {
        let file = File::Game(self.id().into());
        if let Some(path) = config::get::<PathBuf>(&file, key::GAME_DIRECTORY)
            .filter(|path| !path.as_os_str().is_empty())
        {
            return Some(install_root(path));
        }

        if !config::get(&File::Settings, key::PATH_FINDING).unwrap_or(true) {
            return None;
        }
        let root = match registered_dir("Bilibili") {
            Some(dir) => dir,
            None => pathfind::find_game_root(self).ok()??.root,
        };
        let root = install_root(root);
        config::set(&file, key::GAME_DIRECTORY, &root);

        Some(root)
    }

    fn package_install_dir(&self) -> Option<PathBuf> {
        Some(self.client_dir(&self.install_dir()?)?.join(WIN64))
    }

    #[cfg(windows)]
    fn verified_bin(&self, root: &Path) -> Option<PathBuf> {
        let bin = self.client_dir(root)?.join(WIN64);
        bin.is_dir().then_some(bin)
    }

    fn detect_distribution(&self, root: &Path) -> Distribution {
        let Some(client) = self.client_dir(root) else {
            return Distribution::Unknown;
        };
        if client.join(EPIC_MARKER).is_file() {
            Distribution::Epic
        } else {
            Distribution::Standalone
        }
    }

    fn detect_region(&self, root: &Path) -> Region {
        let Some(client) = self.client_dir(root) else {
            return Region::Unknown;
        };
        if client.join(EPIC_MARKER).is_file() {
            return Region::Global;
        }
        let store = client
            .parent()
            .filter(|dir| dir.ends_with("Game"))
            .and_then(Path::parent);
        let mut nearby = client.ancestors().take(2).chain(store);
        if let Some(dir) = nearby.clone().find(|dir| dir.join(LAUNCHER).is_file()) {
            return if has_cn_launcher(dir) {
                Region::China
            } else {
                Region::Global
            };
        }
        if nearby.any(has_cn_launcher) {
            return Region::China;
        }
        let picked = config::get::<PathBuf>(&File::Game(self.id().into()), key::LAUNCHER_PATH);
        let picked_cn = picked
            .as_deref()
            .and_then(Path::parent)
            .filter(|dir| dir.join(LAUNCHER).is_file())
            .map(has_cn_launcher);
        if picked_cn.unwrap_or_else(|| registered_dir("CN").is_some())
            && registered_dir("Global").is_none()
        {
            Region::China
        } else {
            Region::Global
        }
    }

    fn launchers(&self) -> &[&'static str] {
        &[]
    }

    fn processes(&self) -> &[&'static str] {
        &[
            "silverpalacelauncherglobal.exe",
            "silverpalacemonitorglobal.exe",
            "silverpalacelaunchercn.exe",
            "silverpalacemonitorcn.exe",
            "silverpalaceclient.exe",
            "silverpalaceclient-win64-shipping.exe",
        ]
    }

    fn markers(&self) -> &[&'static str] {
        &[CLIENT, "SilverPalace/Content/Paks"]
    }

    fn launch_arguments(&self, _: Distribution, _: Region) -> &[&'static str] {
        &[]
    }

    fn launcher(&self) -> Option<&dyn Launcher> {
        Some(self)
    }

    fn mod_manager(&self) -> Option<&dyn crate::ModManager> {
        Some(self)
    }

    fn model_viewer(&self) -> Option<&dyn ModelViewer> {
        Some(self)
    }

    fn addons(&self) -> Option<&dyn Addons> {
        Some(self)
    }

    fn gamebanana(&self) -> Option<&dyn GameBanana> {
        Some(self)
    }

    fn lua(&self) -> Option<&dyn LuaScripting> {
        Some(self)
    }
}

impl Addons for Sp {}

impl LuaScripting for Sp {}

impl GameBanana for Sp {
    fn game_id(&self) -> u32 {
        24145
    }
}

impl Launcher for Sp {
    fn launch(&self, install: &InstallInfo, _: StartMethod) -> Result<LaunchInfo> {
        match install.distribution {
            Distribution::Epic => return Ok(LaunchInfo::Uri(EPIC_URI)),
            Distribution::Standalone => {}
            _ => bail!("Unknown Silver Palace distribution"),
        }

        let launcher = self
            .find_launcher(&install.root)
            .context("Silver Palace Launcher.exe not found")?;
        Ok(LaunchInfo::Process(ProcessLaunch {
            working_directory: launcher.parent().map(Path::to_owned).unwrap_or_default(),
            executable_path: launcher,
            environment: vec![],
            arguments: vec![],
            compat: CompatInfo::new(CompatLayer::None, vec![]),
        }))
    }

    fn find_launcher(&self, root: &Path) -> Option<PathBuf> {
        if self.detect_distribution(root) != Distribution::Standalone {
            return None;
        }
        let client = self.client_dir(root)?;
        let suffixes = if self.detect_region(root) == Region::China {
            ["CN", "Bilibili", "Global"]
        } else {
            ["Global", "CN", "Bilibili"]
        };
        client
            .ancestors()
            .take(3)
            .map(|dir| dir.join(LAUNCHER))
            .chain(
                suffixes
                    .into_iter()
                    .filter_map(registered_dir)
                    .map(|dir| dir.join(LAUNCHER)),
            )
            .chain(config::get(&File::Game(self.id().into()), key::LAUNCHER_PATH))
            .find(|file| self.is_launcher(file))
    }

    fn missing_launcher(&self) -> bool {
        self.install_dir().is_some_and(|root| {
            self.detect_distribution(&root) == Distribution::Standalone
                && self.find_launcher(&root).is_none()
        })
    }

    fn is_launcher(&self, file: &Path) -> bool {
        let has_process = |dir: &Path| {
            dir.read_dir().is_ok_and(|entries| {
                entries.flatten().any(|entry| {
                    let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
                    name.starts_with("silverpalacelauncher") && name.ends_with(".exe")
                })
            })
        };
        file.is_file()
            && file
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(LAUNCHER))
            && file.parent().is_some_and(|dir| {
                has_process(dir)
                    || dir.read_dir().is_ok_and(|entries| {
                        entries.flatten().any(|entry| has_process(&entry.path()))
                    })
            })
    }

    fn get_inject_destinations(&self) -> Option<Vec<PathBuf>> {
        Some(vec![self.package_install_dir()?])
    }

    fn game_processes(&self, _: Region) -> Vec<&'static str> {
        self.processes().to_vec()
    }

    fn client_processes(&self) -> &[&'static str] {
        &[CLIENT, "SilverPalaceClient-Win64-Shipping.exe"]
    }

    fn after_game_stopped(&self) -> Result<()> {
        self.cleanup()
    }
}

impl ModelViewer for Sp {
    fn content_path(&self) -> Option<PathBuf> {
        Some(self.client_dir(&self.install_dir()?)?.join(CONTENT))
    }
}

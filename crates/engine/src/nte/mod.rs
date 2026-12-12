pub mod launch;

use std::path::{Path, PathBuf};

use crate::*;

use anyhow::Result;
use shared::config;

pub(crate) const WIN64_PATH: &str = "Client/WindowsNoEditor/HT/Binaries/Win64/";
pub(crate) const PAKS_PATH: &str = "Client/WindowsNoEditor/HT/Content/Paks/";
pub(crate) const CONTENT_PATH: &str = "Client/WindowsNoEditor/HT/Content/";

pub const LAUNCHER_MAP: &[(&str, Region)] = &[
    ("NTEGlobalLauncher.exe", Region::Global),
    ("NTELauncher.exe", Region::China),
    ("NTETWLauncher.exe", Region::Taiwan),
];

pub struct Nte {}

impl Nte {
    pub const fn new() -> Self {
        Self {}
    }

    pub const fn region_to_processes<'a>(&self, region: Region) -> RegionInfo<'a> {
        match region {
            Region::Global => RegionInfo {
                launcher_process: "NTEGlobalLauncher.exe",
                helper_processes: &["NTEGlobal.exe", "NTEGlobalGame.exe", "NTEGlobalBrowser.exe"],
            },
            Region::China => RegionInfo {
                launcher_process: "NTELauncher.exe",
                helper_processes: &["NTEGame.exe"],
            },
            Region::Taiwan => RegionInfo {
                launcher_process: "NTETWLauncher.exe",
                helper_processes: &["NTETWGame.exe"],
            },
            Region::Unknown => RegionInfo {
                launcher_process: "Unknown",
                helper_processes: &[],
            },
        }
    }

    pub const fn method_to_args(&self, method: StartMethod) -> &[&str] {
        match method {
            StartMethod::Direct => &["/autoplay"],
            StartMethod::Manual => &[],
        }
    }
}

impl Engine for Nte {
    fn id(&self) -> &'static str {
        "nte"
    }

    fn name(&self) -> &'static str {
        "Neverness to Everness"
    }

    fn folder_names(&self) -> &[&'static str] {
        &["Neverness To Everness", "異環", "NTE"]
    }

    fn install_dir(&self) -> Option<PathBuf> {
        let file = File::Game(self.id().to_string());
        let key = key::GAME_DIRECTORY;
        let config_dir: Option<PathBuf> = config::get(&file, key);
        if config_dir.is_some() {
            return config_dir;
        } else {
            if config::get(&File::Settings, key::PATH_FINDING).unwrap_or(true) {
                if let Ok(root) = pathfind::find_game_root(self) {
                    if root.is_some() {
                        let path_root = root.unwrap().root;
                        config::set(&file, key, &path_root);
                        return Some(path_root);
                    }
                    error!("Could not find game root");
                    return None;
                }
                error!("Could not find game root");
                return None;
            }

            return None;
        }
    }

    fn package_extract_dir(&self) -> Option<PathBuf> {
        Some(self.install_dir()?.join(WIN64_PATH).join("AuroraPackage"))
    }

    fn detect_distribution(&self, root: &Path) -> Distribution {
        let mut distribution = Distribution::Standalone;
        if let Ok(entries) = std::fs::read_dir(root) {
            for entry in entries.filter_map(Result::ok) {
                if !entry.file_name().to_string_lossy().starts_with("NTE") {
                    continue;
                }
                let path = entry.path();
                if path.join("EOSSDK-Win64-Shipping.dll").is_file() {
                    return Distribution::Epic;
                }
                if path.join("steam_api64.dll").is_file() {
                    distribution = Distribution::Steam;
                }
            }
        }
        distribution
    }

    fn detect_region(&self, root: &Path) -> Region {
        if !root.exists() {
            error!(
                "Engine received a game path that does not exist: {}",
                root.display()
            );
            return Region::Unknown;
        }

        for (launcher_exe, region) in LAUNCHER_MAP {
            if root.join(launcher_exe).exists() {
                return *region;
            }
        }

        error!(
            "{} isn't a recognized installation (checked: {:?})",
            root.display(),
            LAUNCHER_MAP
                .iter()
                .map(|(exe, _)| (*exe).to_string())
                .collect::<Vec<_>>(),
        );
        Region::Unknown
    }

    fn launchers(&self) -> &[&'static str] {
        &[
            "ntegloballauncher.exe",
            "ntelauncher.exe",
            "ntetwlauncher.exe",
        ]
    }

    fn processes(&self) -> &[&'static str] {
        &[
            "nteglobal.exe",
            "nteglobalgame.exe",
            "ntegame.exe",
            "ntetwgame.exe",
            "htgame.exe",
        ]
    }

    fn markers(&self) -> &[&'static str] {
        &[
            "NTELauncher.exe",
            "NTEGlobalLauncher.exe",
            "NTETWLauncher.exe",
            PAKS_PATH,
        ]
    }

    fn launch_arguments(&self, distribution: Distribution, _: Region) -> &[&'static str] {
        match distribution {
            Distribution::Standalone | Distribution::Steam | Distribution::Unknown => &[],
            Distribution::Epic => &[
                "-AUTH_PASSWORD=1234",
                "-AUTH_TYPE=exchangecode",
                "-epicdeploymentid=6767676767",
                "-epicsandboxid=676767676767",
            ],
        }
    }

    fn launcher(&self) -> Option<&dyn crate::Launcher> {
        Some(self)
    }
    // fn mod_manager(&self) -> Option<&dyn ModManager> {
    //     Some(&self.mods)
    // }
    fn model_viewer(&self) -> Option<&dyn ModelViewer> {
        Some(self)
    }
    // fn addons(&self) -> Option<&dyn Addons> {
    //     Some(self)
    // }
    // fn gamebanana(&self) -> Option<&dyn GameBanana> {
    //     Some(self)
    // }
}

impl ModelViewer for Nte {
    fn content_path(&self) -> Option<PathBuf> {
        Some(self.install_dir()?.join(CONTENT_PATH))
    }
}

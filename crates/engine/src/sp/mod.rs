use std::path::{Path, PathBuf};

use crate::{Distribution, Engine, ModelViewer, Region, pathfind};

use log::*;
use shared::config;

pub struct Sp {}

impl Sp {
    pub const fn new() -> Self {
        Self {}
    }
}

impl Default for Sp {
    fn default() -> Self {
        Self::new()
    }
}

impl Engine for Sp {
    fn id(&self) -> &'static str {
        "sp"
    }

    fn name(&self) -> &'static str {
        "Silver Palace"
    }

    fn folder_names(&self) -> &[&'static str] {
        &["Silver Palace", "SP"]
    }

    fn install_dir(&self) -> Option<PathBuf> {
        let file = config::File::Game(self.id().to_string());
        let config_dir: Option<PathBuf> = config::get(&file, config::key::GAME_DIRECTORY);
        if config_dir.is_some() {
            config_dir
        } else {
            if let Ok(root) = pathfind::find_game_root(self) {
                if let Some(r) = root {
                    return Some(r.root);
                }
                error!("Could not find game root");
                return None;
            }
            error!("Could not find game root");
            None
        }
    }

    fn detect_distribution(&self, _root: &Path) -> Distribution {
        /*
        let mut distribution = Distribution::Standalone;
        let Some(install_dir) = self.install_dir() else {
            return Distribution::Unknown;
        };
        if let Ok(entries) = std::fs::read_dir(install_dir) {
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
        */
        Distribution::Unknown
    }

    fn detect_region(&self, _root: &Path) -> Region {
        /*
        if !root.exists() {
            error!(
                "Engine received a game path that does not exist: {}",
                root.display()
            );
            return Region::Unknown;
        }

        for (launcher_exe, version) in LAUNCHER_MAP {
            if root.join(launcher_exe).exists() {
                return *version;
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
        */
        Region::Unknown
    }

    fn launchers(&self) -> &[&'static str] {
        todo!()
    }

    fn processes(&self) -> &[&'static str] {
        todo!()
    }

    fn markers(&self) -> &[&'static str] {
        todo!()
    }

    // fn mod_manager(&self) -> Option<&dyn ModManager> {
    //     Some(&self.mods)
    // }
    fn model_viewer(&self) -> Option<&dyn ModelViewer> {
        Some(self)
    }

    fn launch_arguments(&self, _: Distribution, _: Region) -> &[&'static str] {
        todo!()
    }

    fn package_install_dir(&self) -> Option<PathBuf> {
        todo!()
    }

    // fn addons(&self) -> Option<&dyn Addons> {
    //     Some(self)
    // }
    // fn gamebanana(&self) -> Option<&dyn GameBanana> {
    //     Some(self)
    // }
}

impl ModelViewer for Sp {
    fn content_path(&self) -> Option<PathBuf> {
        todo!()
    }
}

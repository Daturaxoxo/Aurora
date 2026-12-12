use crate::{nte::Nte, *};
use anyhow::{Context, Result, anyhow};

#[cfg(unix)]
//TODO(IMPORTANT): need to add rest of wrappers here
const PROTON_DLL_OVERRIDES: &[&str] = &["version", "dsound", "dwmapi"];

impl Launcher for Nte {
    fn launch(
        &self,
        distribution: Distribution,
        region: Region,
        start_method: StartMethod,
    ) -> Result<LaunchInfo> {
        let game_path = self
            .install_dir()
            .with_context(|| "Could not get game path when launching.")?;

        if !game_path.exists() || !game_path.is_dir() {
            return Err(anyhow!(
                "game installation {} is missing",
                game_path.to_string_lossy()
            ));
        }

        let executable_path = game_path.join(self.region_to_processes(region).launcher_process);
        if !executable_path.is_file() {
            return Err(anyhow!(
                "launcher {} is missing",
                executable_path.to_string_lossy()
            ));
        }

        let arguments: Vec<String> = self
            .launch_arguments(distribution, region)
            .iter()
            .chain(self.method_to_args(start_method))
            .map(ToString::to_string)
            .collect();

        let compat = {
            #[cfg(unix)]
            {
                CompatInfo::new(CompatLayer::Proton, PROTON_DLL_OVERRIDES)
            }

            #[cfg(windows)]
            {
                CompatInfo::new(CompatLayer::None, vec![])
            }
        };

        Ok(LaunchInfo {
            executable_path,
            working_directory: game_path,
            environment: vec![],
            arguments,
            compat,
        })
    }

    fn get_inject_destinations(&self) -> Option<Vec<PathBuf>> {
        let install_dir = self.install_dir()?;
        Some(vec![
            install_dir.clone(),
            install_dir.join(super::WIN64_PATH),
        ])
    }

    fn game_processes(&self, region: Region) -> Vec<&'static str> {
        let info = self.region_to_processes(region);
        std::iter::once(info.launcher_process)
            .filter(|_| region != Region::Unknown)
            .chain(info.helper_processes.iter().copied())
            .chain(self.processes().iter().copied())
            .collect()
    }

    fn after_game_stopped(&self) -> Result<()> {
        self.cleanup()
    }
}

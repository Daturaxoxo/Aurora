use crate::{Engine, StartMethod};

use anyhow::{Context, Result, anyhow};
use log::*;
use shared::config::{self, File, key};

pub fn launch(engine: &dyn Engine) -> Result<()> {
    let Some(launcher) = engine.launcher() else {
        return Err(anyhow!("{engine} does not support launching"));
    };
    let install = crate::install(engine).with_context(|| format!("{engine} is not installed"))?;

    let start_method = StartMethod::Manual; // @daturas u do this i cba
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

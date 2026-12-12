use super::{
    EngineKind, Game, GameDescriptor, InstallationFacts,
    capabilities::{GameBananaSupport, LauncherSupport, ModLayout, ModManagerSupport, ModNaming},
    identity::{GameId, SafeRelativePath},
    launch::{CompatRequirement, LaunchPlan, LaunchPlatform, LaunchRequest, StartMethodDescriptor},
    pak::{EngineComponent, EngineLoader, PakLayout, PakSupport},
};
use anyhow::{Result, anyhow};
use log::warn;
use std::{fs, path::Path, sync::LazyLock};

const PROCESSES: &[&str] = &[
    "silverpalacelauncherglobal.exe",
    "silverpalacemonitorglobal.exe",
    "silverpalaceclient.exe",
    "silverpalaceclient-win64-shipping.exe",
];

const FOLDER_NAMES: &[&str] = &["Silver Palace"];
const CLIENT_EXE: &str = "SilverPalaceClient.exe";
const LAUNCHER_EXE: &str = "Launcher.exe";
const GAME_EXE: &str = "SilverPalaceClient-Win64-Shipping.exe";
const LAUNCHER_PROCESS: &str = "SilverPalaceLauncherGlobal.exe";
const HELPER_PROCESSES: &[&str] = &["SilverPalaceMonitorGlobal.exe", CLIENT_EXE];
const BINARIES: &str = "SilverPalace/Binaries/Win64";
const PAKS: &str = "SilverPalace/Content/Paks";
const MODS: &str = "SilverPalace/Content/Paks/AuroraMods";
const VERSION_FILE: &str = "version.txt";
const VERSION_PREFIX: &str = "version:";
const VARIANT: &str = "global";
const DISTRIBUTION: &str = "standalone";
const GAMEBANANA_ID: u32 = 24145;

const MARKERS: &[&str] = &[CLIENT_EXE, PAKS];
const ENGINE_DIR: &str = "Everlight";
const PAYLOAD_FILES: &[&str] = &[
    "AuroraEngine.dll",
    "Everlight/Everlight.asi",
    "Everlight/Configuration/Everlight.cfg",
    "Plugins/ipc.asi",
    "Wrappers/dbghelp.dll",
];

const SIGNATURE: &[u8] = include_bytes!("../../../../../production/engine/SP/everlight.sig");
const SIGNATURE_PATH: &str = "Everlight/Configuration/Everlight.sig";
const LOADERS: &[EngineLoader] = &[EngineLoader {
    dll: "dbghelp.dll",
    label: "settings.engine-method.default",
}];
const COMPONENTS: &[EngineComponent] = &[
    EngineComponent::required("Everlight/Everlight.asi").deployed_as("Everlight/Everlight.asi"),
    EngineComponent::required("Everlight/Configuration/Everlight.cfg")
        .deployed_as("Everlight/Configuration/Everlight.cfg"),
    EngineComponent::optional("Plugins/ipc.asi").deployed_as("Everlight/Plugins/ipc.asi"),
];

const START_METHODS: &[StartMethodDescriptor] = &[StartMethodDescriptor {
    id: "manual",
    label: "settings.start-method.manual",
    opens_launcher: true,
    confirmation: None,
}];
const PROTON_DLL_OVERRIDES: &[&str] = &["dbghelp"];

const MOD_NAMING: ModNaming = ModNaming {
    extensions: &["pak", "utoc", "ucas"],
    toggle_extensions: &["pak"],
    disabled_suffix: ".disabled",
    display_suffixes: &["_P"],
};

pub static SP: LazyLock<SilverPalace> = LazyLock::new(SilverPalace::new);

pub struct SilverPalace {
    descriptor: GameDescriptor,
}

fn path(raw: &str) -> SafeRelativePath {
    SafeRelativePath::parse(raw)
        .unwrap_or_else(|e| panic!("Silver Palace path '{raw}' is invalid: {e}"))
}

fn parse_version(contents: &str) -> Option<String> {
    contents.lines().find_map(|line| {
        let line = line.trim();
        let prefix = line.get(..VERSION_PREFIX.len())?;
        prefix
            .eq_ignore_ascii_case(VERSION_PREFIX)
            .then(|| line[VERSION_PREFIX.len()..].trim().to_string())
            .filter(|version| !version.is_empty())
    })
}

impl SilverPalace {
    fn new() -> Self {
        Self {
            descriptor: GameDescriptor {
                id: GameId::parse("sp").expect("Silver Palace id is valid"),
                display_name: "Silver Palace",
                aliases: FOLDER_NAMES,
                launchers: Vec::new(),
                markers: MARKERS.iter().copied().map(path).collect(),
                processes: PROCESSES,
                game_executable: Some(path(CLIENT_EXE)),
                binaries: Some(path(BINARIES)),
                payload_dir: path("sp"),
                payload_files: PAYLOAD_FILES.iter().copied().map(path).collect(),
                steam: None,
                engine: Some(EngineKind::Pak),
            },
        }
    }
}

impl Game for SilverPalace {
    fn descriptor(&self) -> &GameDescriptor {
        &self.descriptor
    }

    fn inspect_installation(&self, root: &Path) -> Result<InstallationFacts> {
        if !path(CLIENT_EXE).resolve_under(root).is_file() {
            return Err(anyhow!(
                "{} isn't a {} installation (missing {CLIENT_EXE})",
                root.display(),
                self.descriptor.display_name
            ));
        }
        Ok(InstallationFacts::new(
            root.to_path_buf(),
            VARIANT,
            DISTRIBUTION,
        ))
    }

    fn region(&self, installation: &InstallationFacts) -> Option<&'static str> {
        (installation.variant() == VARIANT).then_some("global")
    }

    fn launcher(&self) -> Option<&dyn LauncherSupport> {
        Some(self)
    }

    fn mod_manager(&self) -> Option<&dyn ModManagerSupport> {
        Some(self)
    }

    fn gamebanana(&self) -> Option<&dyn GameBananaSupport> {
        Some(self)
    }

    fn pak(&self) -> Option<&dyn PakSupport> {
        Some(self)
    }
}

impl LauncherSupport for SilverPalace {
    fn start_methods(&self) -> &[StartMethodDescriptor] {
        START_METHODS
    }

    fn launch_plan(&self, request: &LaunchRequest<'_>) -> Result<LaunchPlan> {
        if !START_METHODS.iter().any(|m| m.id == request.start_method) {
            return Err(anyhow!("unsupported method: {}", request.start_method));
        }
        let root = request.installation.root();
        let launcher_dir = root
            .parent()
            .ok_or_else(|| anyhow!("{} has no launcher folder", root.display()))?;
        let executable = launcher_dir.join(LAUNCHER_EXE);
        if !executable.is_file() {
            return Err(anyhow!("launcher {} is missing", executable.display()));
        }

        let (compatibility, dll_overrides) = match request.platform {
            LaunchPlatform::Windows => (None, Vec::new()),
            LaunchPlatform::Linux => (
                Some(CompatRequirement::Proton),
                PROTON_DLL_OVERRIDES
                    .iter()
                    .map(ToString::to_string)
                    .collect(),
            ),
        };

        Ok(LaunchPlan {
            executable,
            working_directory: launcher_dir.to_path_buf(),
            arguments: Vec::new(),
            environment: Vec::new(),
            compatibility,
            dll_overrides,
        })
    }
}

impl PakSupport for SilverPalace {
    fn layout(&self, installation: &InstallationFacts) -> PakLayout {
        let root = installation.root();
        PakLayout {
            binaries: path(BINARIES).resolve_under(root),
            paks: path(PAKS).resolve_under(root),
            mods: path(MODS).resolve_under(root),
            launcher_process: LAUNCHER_PROCESS,
            game_process: GAME_EXE,
            helper_processes: HELPER_PROCESSES.to_vec(),
        }
    }

    fn signature(&self) -> &'static [u8] {
        SIGNATURE
    }

    fn signature_path(&self) -> &'static str {
        SIGNATURE_PATH
    }

    fn owned_dirs(&self) -> &[&'static str] {
        &[ENGINE_DIR]
    }

    fn loaders(&self) -> &[EngineLoader] {
        LOADERS
    }

    fn components(&self) -> &[EngineComponent] {
        COMPONENTS
    }

    fn content_version(&self, installation: &InstallationFacts) -> Option<String> {
        let file = path(PAKS).resolve_under(installation.root()).join(VERSION_FILE);
        match fs::read_to_string(&file) {
            Ok(contents) => {
                let version = parse_version(&contents);
                if version.is_none() {
                    warn!("{} has no version line", file.display());
                }
                version
            }
            Err(e) => {
                warn!("Could not read {}: {e}", file.display());
                None
            }
        }
    }
}

impl ModManagerSupport for SilverPalace {
    fn layout(&self, game_root: &Path) -> ModLayout {
        ModLayout {
            roots: vec![path(MODS).resolve_under(game_root)],
            naming: MOD_NAMING,
        }
    }

    fn naming(&self) -> &ModNaming {
        &MOD_NAMING
    }
}

impl GameBananaSupport for SilverPalace {
    fn remote_game_id(&self) -> u32 {
        GAMEBANANA_ID
    }
}

#[cfg(test)]
mod tests {
    use super::parse_version;

    #[test]
    fn reads_version_line() {
        assert_eq!(parse_version("version: 1.0.0.0"), Some("1.0.0.0".into()));
        assert_eq!(parse_version("Version:2.1\n"), Some("2.1".into()));
        assert_eq!(parse_version("nothing here"), None);
    }
}

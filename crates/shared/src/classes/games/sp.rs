use super::{
    EngineKind, Game, GameDescriptor, InstallationFacts, ProtonPreference,
    capabilities::{
        AddonSupport, CharacterCatalogue, CharacterSupport, GameBananaSupport, LauncherSupport,
        LuaDeployment, LuaLayout, LuaSupport, ModLayout, ModManagerSupport, ModNaming,
        ModuleSupport, OverlayAddon, PakAddon, RemoteCharacter, ScreenshotMutation,
        ScreenshotNesting, ScreenshotSource, ScreenshotSourceKind, ScreenshotSupport, ShippedAddon,
    },
    identity::{GameId, SafeRelativePath},
    launch::{CompatRequirement, LaunchPlan, LaunchPlatform, LaunchRequest, StartMethodDescriptor},
    pak::{EngineComponent, EngineLoader, PakLayout, PakSupport},
    platform::PlatformPaths,
};
use crate::config::{self, ProfileKey};
use anyhow::{Result, anyhow};
use log::warn;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::LazyLock,
};

const PROCESSES: &[&str] = &[
    "silverpalacelauncherglobal.exe",
    "silverpalacemonitorglobal.exe",
    "silverpalacelaunchercn.exe",
    "silverpalacemonitorcn.exe",
    "silverpalaceclient.exe",
    "silverpalaceclient-win64-shipping.exe",
];

const FOLDER_NAMES: &[&str] = &[
    "Silver Palace",
    "Silver Palace Epic",
    "Silver Palace BiliBili",
];
const CLIENT_EXE: &str = "SilverPalaceClient.exe";
const LAUNCHER_EXE: &str = "Launcher.exe";
const GAME_EXE: &str = "SilverPalaceClient-Win64-Shipping.exe";
const GLOBAL_LAUNCHER_PROCESS: &str = "SilverPalaceLauncherGlobal.exe";
const GLOBAL_HELPER_PROCESSES: &[&str] = &["SilverPalaceMonitorGlobal.exe", CLIENT_EXE];
const CN_LAUNCHER_PROCESS: &str = "SilverPalaceLauncherCN.exe";
const CN_HELPER_PROCESSES: &[&str] = &["SilverPalaceMonitorCN.exe", CLIENT_EXE];
const BINARIES: &str = "SilverPalace/Binaries/Win64";
const PAKS: &str = "SilverPalace/Content/Paks";
const MODS: &str = "SilverPalace/Content/Paks/AuroraMods";
const PHOTOS: &str = "Silver Palace/Photo";
const VERSION_FILE: &str = "version.txt";
const VERSION_PREFIX: &str = "version:";
const GLOBAL: &str = "global";
const CN: &str = "cn";
const STANDALONE: &str = "standalone";
const EPIC: &str = "epic";
const EPIC_MARKER: &str = "EOSSDK-Win64-Shipping.dll";
const EPIC_APP: &str = "2a4ea9858dfc4c838604d7539c0f468a";
const GAMEBANANA_ID: u32 = 24145;
const CHARACTER_CATEGORY: u32 = 52707;

const MARKERS: &[&str] = &[CLIENT_EXE, PAKS];
const ENGINE_DIR: &str = "Everlight";
const MODULES_DIR: &str = "Everlight/Modules";
const OVERLAY_DIR: &str = "Everlight/Plugins";
const LUA_DIR: &str = "Everlight/Lua";
const LUA_RUNTIME_URL: &str = "https://host.getaurora.moe/files/addons/lua/sp/core.zip";
const LUA_RUNTIME: &str = "Lua";
const LUA_LOADER: &str = "ScriptingAPI-x64-86.asi";
const LUA_LOADER_DEPLOYED: &str = "ScriptingAPI-x64-86.dll";
const UE4SS: &str = "ue4ss";
const PAYLOAD_FILES: &[&str] = &[
    "Everlight.asi",
    "Configurations/Everlight.cfg",
    "Plugins/ipc.asi",
    "Wrappers/dbghelp.dll",
    "Wrappers/winhttp.dll",
    "Wrappers/winmm.dll",
    "Wrappers/dwmapi.dll",
    "Wrappers/xinput1_4.dll",
];

const SIGNATURE: &[u8] = include_bytes!("../../../../../production/engine/SP/everlight.sig");
const SIGNATURE_PATH: &str = "Everlight/Configuration/Everlight.sig";
const LOADERS: &[EngineLoader] = &[
    EngineLoader {
        dll: "dbghelp.dll",
        label: "settings.engine-method.default",
    },
    EngineLoader {
        dll: "winhttp.dll",
        label: "settings.engine-method.alternate",
    },
    EngineLoader {
        dll: "winmm.dll",
        label: "settings.engine-method.compatibility",
    },
    EngineLoader {
        dll: "dwmapi.dll",
        label: "settings.engine-method.fallback",
    },
    EngineLoader {
        dll: "xinput1_4.dll",
        label: "settings.engine-method.legacy",
    },
];
const COMPONENTS: &[EngineComponent] = &[
    EngineComponent::required("Everlight.asi").deployed_as("Everlight/Everlight.asi"),
    EngineComponent::required("Configurations/Everlight.cfg")
        .deployed_as("Everlight/Configuration/Everlight.cfg"),
    EngineComponent::optional("EverlightEngineLib-x64.asi")
        .deployed_as("Everlight/EverlightEngineLib-x64.asi"),
    EngineComponent::optional("Plugins/ipc.asi").deployed_as("Everlight/Plugins/ipc.asi"),
];

const START_METHODS: &[StartMethodDescriptor] = &[StartMethodDescriptor {
    id: "manual",
    label: "settings.start-method.manual",
    opens_launcher: true,
    confirmation: None,
}];
const PROTON_DLL_OVERRIDES: &[&str] = &["dbghelp", "winhttp", "winmm", "dwmapi", "xinput1_4"];

const MOD_NAMING: ModNaming = ModNaming {
    extensions: &["pak", "utoc", "ucas"],
    toggle_extensions: &["pak"],
    disabled_suffix: ".disabled",
    bypass_suffix: Some(".llc"),
    display_suffixes: &["_P"],
};

const MODULE_NAMING: ModNaming = ModNaming {
    extensions: &["asi"],
    toggle_extensions: &["asi"],
    disabled_suffix: ".disabled",
    bypass_suffix: None,
    display_suffixes: &[],
};

const CHARACTERS: CharacterCatalogue = CharacterCatalogue {
    assets: "sp",
    aliases: &[
        ("cynthia", "cynthia ii"),
        ("kaboom", "captain kaboom"),
        ("redrose", "red rose"),
        ("red_rose", "red rose"),
    ],
    hidden: &[],
    renamed: &[
        ("captain kaboom", "Captain Kaboom"),
        ("cynthia ii", "Cynthia II"),
        ("red rose", "Red Rose"),
    ],
};

const fn remote(name: &'static str, category: u32) -> RemoteCharacter {
    RemoteCharacter { name, category }
}

const REMOTE_CHARACTERS: &[RemoteCharacter] = &[
    remote("Alf", 52708),
    remote("Argos", 52709),
    remote("Bentham", 52710),
    remote("Captain Kaboom", 52711),
    remote("Cinderella", 52712),
    remote("Cordelia", 52713),
    remote("Cynthia II", 52714),
    remote("Feys", 52715),
    remote("Firtho", 52716),
    remote("Gratia", 52717),
    remote("Grimm", 52718),
    remote("Gucia", 52719),
    remote("Hugin", 52720),
    remote("Lorin", 52721),
    remote("Morgane", 52722),
    remote("Munin", 52723),
    remote("Red Rose", 52724),
    remote("Rex", 52725),
    remote("Skink", 52726),
    remote("Susan", 52727),
    remote("Tinsley", 52728),
];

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
    fn known_launchers(&self) -> Vec<(&'static str, PathBuf)> {
        let picked = match config::read_profile(&self.descriptor.id) {
            Ok(profile) => profile
                .get(ProfileKey::LauncherPath)
                .and_then(|path| path.as_str())
                .and_then(picked_launcher),
            Err(e) => {
                warn!("Could not read the picked {LAUNCHER_EXE}: {e:#}");
                None
            }
        };
        registered_launchers().into_iter().chain(picked).collect()
    }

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
                proton: ProtonPreference::Latest,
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
        let (variant, distribution) = if path(BINARIES)
            .resolve_under(root)
            .join(EPIC_MARKER)
            .is_file()
        {
            (GLOBAL, EPIC)
        } else if path(CLIENT_EXE).resolve_under(root).is_file() {
            (detect_variant(root, &self.known_launchers()), STANDALONE)
        } else {
            return Err(anyhow!(
                "{} isn't a {} installation (missing {CLIENT_EXE} and {EPIC_MARKER})",
                root.display(),
                self.descriptor.display_name
            ));
        };
        Ok(InstallationFacts::new(
            root.to_path_buf(),
            variant,
            distribution,
        ))
    }

    fn region(&self, installation: &InstallationFacts) -> Option<&'static str> {
        match installation.variant() {
            GLOBAL => Some("global"),
            CN => Some("china"),
            _ => None,
        }
    }

    fn launcher(&self) -> Option<&dyn LauncherSupport> {
        Some(self)
    }

    fn addons(&self) -> Option<&dyn AddonSupport> {
        Some(self)
    }

    fn mod_manager(&self) -> Option<&dyn ModManagerSupport> {
        Some(self)
    }

    fn modules(&self) -> Option<&dyn ModuleSupport> {
        Some(self)
    }

    fn lua(&self) -> Option<&dyn LuaSupport> {
        Some(self)
    }

    fn characters(&self) -> Option<&dyn CharacterSupport> {
        Some(self)
    }

    fn gamebanana(&self) -> Option<&dyn GameBananaSupport> {
        Some(self)
    }

    fn screenshots(&self) -> Option<&dyn ScreenshotSupport> {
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

    #[cfg(target_os = "linux")]
    fn heroic_uri(&self, installation: &InstallationFacts) -> Option<String> {
        (installation.distribution() == EPIC)
            .then(|| format!("heroic://launch?appName={EPIC_APP}&runner=legendary"))
    }

    fn launch_plan(&self, request: &LaunchRequest<'_>) -> Result<LaunchPlan> {
        if !START_METHODS.iter().any(|m| m.id == request.start_method) {
            return Err(anyhow!("unsupported method: {}", request.start_method));
        }
        if request.installation.distribution() == EPIC {
            return Ok(epic_launch_plan(request));
        }
        let root = request.installation.root();
        let known = self.known_launchers();
        let candidates = launcher_dirs(root, request.installation.variant(), &known);
        let launcher_dir = find_launcher_dir(&candidates).ok_or_else(|| {
            let searched: Vec<String> = candidates
                .iter()
                .map(|dir| dir.join(LAUNCHER_EXE).display().to_string())
                .collect();
            anyhow!(
                "{LAUNCHER_EXE} is missing (looked in {})",
                searched.join(", ")
            )
        })?;
        let executable = launcher_dir.join(LAUNCHER_EXE);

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
            uri: None,
            working_directory: launcher_dir.to_path_buf(),
            arguments: Vec::new(),
            environment: Vec::new(),
            compatibility,
            dll_overrides,
        })
    }

    fn missing_launcher(&self, installation: &InstallationFacts) -> Option<&'static str> {
        if installation.distribution() == EPIC {
            return None;
        }
        let known = self.known_launchers();
        let candidates = launcher_dirs(installation.root(), installation.variant(), &known);
        find_launcher_dir(&candidates)
            .is_none()
            .then_some(LAUNCHER_EXE)
    }

    fn is_launcher(&self, file: &Path) -> bool {
        file.is_file()
            && file
                .file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case(LAUNCHER_EXE))
            && file.parent().is_some_and(|dir| {
                has_launcher_process(dir, GLOBAL_LAUNCHER_PROCESS) || has_cn_launcher(dir)
            })
    }
}

#[cfg(windows)]
const REGISTRY_KEYS: &[(&str, &str)] = &[
    (GLOBAL, "SilverPalaceLauncherGlobal"),
    (CN, "SilverPalaceLauncherCN"),
    (CN, "SilverPalaceLauncherBilibili"),
];

#[cfg(windows)]
fn registered_launchers() -> Vec<(&'static str, PathBuf)> {
    const HKEY_CURRENT_USER: isize = -2_147_483_647;
    const HKEY_LOCAL_MACHINE: isize = -2_147_483_646;
    const UNINSTALL_KEYS: &[(isize, &str)] = &[
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        ),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall",
        ),
        (
            HKEY_CURRENT_USER,
            r"SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall",
        ),
    ];

    let clean = |path: PathBuf| -> PathBuf {
        PathBuf::from(path.to_string_lossy().trim().trim_matches('"'))
    };
    let icon_file = |path: PathBuf| -> PathBuf {
        let text = path.to_string_lossy().trim().trim_matches('"').to_string();
        let end = text
            .to_ascii_lowercase()
            .rfind(".exe")
            .map_or(text.len(), |i| i + 4);
        PathBuf::from(&text[..end])
    };

    let mut found: Vec<(&'static str, PathBuf)> = Vec::new();
    for (variant, key) in REGISTRY_KEYS {
        for (hive, base) in UNINSTALL_KEYS {
            let subkey = format!(r"{base}\{key}");
            let dir = crate::pathfind::registry_string(*hive, &subkey, "InstallLocation")
                .map(clean)
                .filter(|dir| !dir.as_os_str().is_empty())
                .or_else(|| {
                    crate::pathfind::registry_string(*hive, &subkey, "DisplayIcon")
                        .map(icon_file)
                        .and_then(|icon| icon.parent().map(Path::to_path_buf))
                });
            if let Some(dir) = dir
                && !found.iter().any(|(_, known)| known == &dir)
            {
                found.push((variant, dir));
            }
        }
    }
    found
}

#[cfg(not(windows))]
const fn registered_launchers() -> Vec<(&'static str, PathBuf)> {
    Vec::new()
}

fn launcher_dirs(
    root: &Path,
    variant: &str,
    registered: &[(&'static str, PathBuf)],
) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = root.ancestors().take(3).map(Path::to_path_buf).collect();
    let matching = registered.iter().filter(|(v, _)| *v == variant);
    let others = registered.iter().filter(|(v, _)| *v != variant);
    for (_, dir) in matching.chain(others) {
        if !dirs.contains(dir) {
            dirs.push(dir.clone());
        }
    }
    dirs
}

fn find_launcher_dir(candidates: &[PathBuf]) -> Option<&Path> {
    candidates
        .iter()
        .map(PathBuf::as_path)
        .find(|dir| dir.join(LAUNCHER_EXE).is_file())
}

fn picked_launcher(file: &str) -> Option<(&'static str, PathBuf)> {
    let dir = Path::new(file)
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())?;
    let variant = if has_cn_launcher(dir) { CN } else { GLOBAL };
    Some((variant, dir.to_path_buf()))
}

fn has_cn_launcher(dir: &Path) -> bool {
    has_launcher_process(dir, CN_LAUNCHER_PROCESS)
}

fn has_launcher_process(dir: &Path, process: &str) -> bool {
    if dir.join(process).is_file() {
        return true;
    }
    fs::read_dir(dir).is_ok_and(|entries| {
        entries
            .flatten()
            .map(|entry| entry.path())
            .any(|sub| sub.is_dir() && sub.join(process).is_file())
    })
}

fn detect_variant(root: &Path, registered: &[(&'static str, PathBuf)]) -> &'static str {
    let nearby = launcher_dirs(root, GLOBAL, &[]);
    if let Some(dir) = find_launcher_dir(&nearby) {
        return if has_cn_launcher(dir) { CN } else { GLOBAL };
    }
    if nearby.iter().any(|dir| has_cn_launcher(dir)) {
        return CN;
    }
    let installed = |variant: &str| {
        registered
            .iter()
            .any(|(v, dir)| *v == variant && dir.join(LAUNCHER_EXE).is_file())
    };
    if !installed(GLOBAL) && installed(CN) {
        CN
    } else {
        GLOBAL
    }
}

fn epic_launch_plan(request: &LaunchRequest<'_>) -> LaunchPlan {
    let (compatibility, dll_overrides) = match request.platform {
        LaunchPlatform::Windows => (None, Vec::new()),
        LaunchPlatform::Linux => (
            Some(CompatRequirement::EpicLauncher {
                app: EPIC_APP.to_string(),
            }),
            PROTON_DLL_OVERRIDES
                .iter()
                .map(ToString::to_string)
                .collect(),
        ),
    };
    LaunchPlan {
        executable: PathBuf::new(),
        uri: Some(format!(
            "com.epicgames.launcher://apps/{EPIC_APP}?action=launch&silent=true"
        )),
        working_directory: request.installation.root().to_path_buf(),
        arguments: Vec::new(),
        environment: Vec::new(),
        compatibility,
        dll_overrides,
    }
}

impl PakSupport for SilverPalace {
    fn layout(&self, installation: &InstallationFacts) -> PakLayout {
        let root = installation.root();
        let (launcher_process, helper_processes) = if installation.variant() == CN {
            (CN_LAUNCHER_PROCESS, CN_HELPER_PROCESSES)
        } else {
            (GLOBAL_LAUNCHER_PROCESS, GLOBAL_HELPER_PROCESSES)
        };
        PakLayout {
            binaries: path(BINARIES).resolve_under(root),
            paks: path(PAKS).resolve_under(root),
            mods: path(MODS).resolve_under(root),
            launcher_process,
            game_process: GAME_EXE,
            helper_processes: helper_processes.to_vec(),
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

    fn modules_dir(&self) -> Option<&'static str> {
        Some(MODULES_DIR)
    }

    fn overlay_dir(&self) -> Option<&'static str> {
        Some(OVERLAY_DIR)
    }

    fn loaders(&self) -> &[EngineLoader] {
        LOADERS
    }

    fn components(&self) -> &[EngineComponent] {
        COMPONENTS
    }

    fn content_version(&self, installation: &InstallationFacts) -> Option<String> {
        let file = path(PAKS)
            .resolve_under(installation.root())
            .join(VERSION_FILE);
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

const SHIPPED_ADDONS: &[ShippedAddon] = &[
    ShippedAddon {
        name: "Censorship Remover",
        config_key: "csn_rem",
        legacy_names: &[],
    },
    ShippedAddon {
        name: "HUD Control",
        config_key: "hud_control",
        legacy_names: &[],
    },
    ShippedAddon {
        name: "Interactive Map",
        config_key: "interactive_map",
        legacy_names: &[],
    },
    ShippedAddon {
        name: "Readable Dialogue",
        config_key: "readable_dialogue",
        legacy_names: &[],
    },
    ShippedAddon {
        name: "More Like AAA",
        config_key: "more_like_aaa",
        legacy_names: &[],
    },
    ShippedAddon {
        name: "Snowy Silver Palace",
        config_key: "snowy_sp",
        legacy_names: &[],
    },
    ShippedAddon {
        name: "Hide UID",
        config_key: "uid_rem",
        legacy_names: &[],
    },
    ShippedAddon {
        name: "ReShade",
        config_key: "rshd",
        legacy_names: &[],
    },
    ShippedAddon {
        name: "OptiScaler",
        config_key: "optsc",
        legacy_names: &[],
    },
];
const OVERLAY_ADDONS: &[OverlayAddon] = &[
    OverlayAddon {
        config_key: "rshd",
        folder: "ReShade",
        persist: &["ReShade.ini", "ReShadePreset.ini"],
    },
    OverlayAddon {
        config_key: "optsc",
        folder: "OptiScaler",
        persist: &["OptiScaler.ini", "fakenvapi.ini"],
    },
];
const PAK_ADDONS: &[PakAddon] = &[
    PakAddon {
        config_key: "csn_rem",
        folder: "CensorshipRemover",
        base_names: &["pakchunk0-CameraUnlock-WindowsClient_99_P"],
    },
    PakAddon {
        config_key: "hud_control",
        folder: "HUDControl",
        base_names: &["HUDControl_99_P"],
    },
    PakAddon {
        config_key: "interactive_map",
        folder: "InteractiveMap",
        base_names: &["SPInteractiveMap_99_P"],
    },
    PakAddon {
        config_key: "readable_dialogue",
        folder: "ReadableDialogue",
        base_names: &["ReadableText_99_P", "ReadableText_Table_P"],
    },
    PakAddon {
        config_key: "more_like_aaa",
        folder: "MoreLikeAAA",
        base_names: &["MoreLikeAAA_99_P"],
    },
    PakAddon {
        config_key: "snowy_sp",
        folder: "SnowySP",
        base_names: &["OSnowSP_99_P", "OSnowSP_Lua_99_P"],
    },
    PakAddon {
        config_key: "uid_rem",
        folder: "HideUID",
        base_names: &["HideUID_99_P"],
    },
];

impl AddonSupport for SilverPalace {
    fn shipped_addons(&self) -> &[ShippedAddon] {
        SHIPPED_ADDONS
    }

    fn is_available(&self, _config_key: &str, _installation: Option<&InstallationFacts>) -> bool {
        true
    }

    fn overlay_addons(&self) -> &[OverlayAddon] {
        OVERLAY_ADDONS
    }

    fn pak_addons(&self) -> &[PakAddon] {
        PAK_ADDONS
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

impl ModuleSupport for SilverPalace {
    fn naming(&self) -> &ModNaming {
        &MODULE_NAMING
    }
}

impl LuaSupport for SilverPalace {
    fn layout(&self, payload_root: &Path, game_root: Option<&Path>) -> LuaLayout {
        let runtime = path(LUA_RUNTIME).resolve_under(payload_root);
        let ue4ss = runtime.join(UE4SS);
        let deploy = game_root.map_or_default(|root| {
            let target = path(LUA_DIR).resolve_under(&path(BINARIES).resolve_under(root));
            vec![
                LuaDeployment {
                    label: "Lua scripting API",
                    source: runtime.join(LUA_LOADER),
                    destination: target.join(LUA_LOADER_DEPLOYED),
                },
                LuaDeployment {
                    label: "Lua ue4ss folder",
                    source: ue4ss.clone(),
                    destination: target.join(UE4SS),
                },
            ]
        });

        LuaLayout {
            marker: ue4ss.join("UE4SS.dll"),
            scripts: ue4ss.join("Mods"),
            settings: ue4ss.join("UE4SS-settings.ini"),
            runtime,
            deploy,
        }
    }

    fn runtime_url(&self) -> &str {
        LUA_RUNTIME_URL
    }
}

impl CharacterSupport for SilverPalace {
    fn catalogue(&self) -> &CharacterCatalogue {
        &CHARACTERS
    }
}

impl ScreenshotSupport for SilverPalace {
    fn sources(
        &self,
        _installation: Option<&InstallationFacts>,
        platform: &PlatformPaths,
    ) -> Vec<ScreenshotSource> {
        platform
            .pictures
            .iter()
            .map(|pictures| ScreenshotSource {
                kind: ScreenshotSourceKind::Pictures,
                dir: path(PHOTOS).resolve_under(pictures),
                nesting: ScreenshotNesting::Flat,
            })
            .collect()
    }

    fn permits(&self, mutation: ScreenshotMutation) -> bool {
        matches!(
            mutation,
            ScreenshotMutation::Delete | ScreenshotMutation::Rename
        )
    }
}

impl GameBananaSupport for SilverPalace {
    fn remote_game_id(&self) -> u32 {
        GAMEBANANA_ID
    }

    fn character_category(&self) -> u32 {
        CHARACTER_CATEGORY
    }

    fn fallback_characters(&self) -> &[RemoteCharacter] {
        REMOTE_CHARACTERS
    }
}

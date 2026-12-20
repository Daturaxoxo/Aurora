use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, anyhow};
use log::{debug, info, warn};

use crate::classes::heroic::{self, RunnerKind};
use crate::classes::launch_options::{self, LaunchOptions};
use crate::engine::contract::LaunchInput;
use shared::classes::games::{
    GameDescriptor, ProtonPreference, SteamMetadata, launch::CompatRequirement,
};
use shared::classes::steam::{compat_data_dir_for, find_steam_root, steam_libraries};
use shared::classes::steam::{real_home, real_user};

enum ExistingPrefix {
    Proton(PathBuf),
    Wine(PathBuf),
}

fn existing_prefix(exe: &Path) -> Option<ExistingPrefix> {
    let drive_c = exe.ancestors().find(|dir| {
        dir.file_name()
            .is_some_and(|name| name.eq_ignore_ascii_case("drive_c"))
    })?;
    let prefix = drive_c.parent()?;
    if !prefix.join("system.reg").is_file() {
        return None;
    }
    if prefix.file_name().is_some_and(|name| name == "pfx")
        && let Some(compat) = prefix.parent()
        && compat.join("version").is_file()
    {
        return Some(ExistingPrefix::Proton(compat.to_path_buf()));
    }
    if prefix.join("version").is_file()
        && let (Ok(pfx), Ok(own)) = (prefix.join("pfx").canonicalize(), prefix.canonicalize())
        && pfx == own
    {
        return Some(ExistingPrefix::Proton(prefix.to_path_buf()));
    }
    Some(ExistingPrefix::Wine(prefix.to_path_buf()))
}

pub fn launch_via_proton(
    request: &LaunchInput,
    game: &GameDescriptor,
) -> Result<std::process::Child> {
    let game_id = game.id.as_str();
    let steam = game.steam.as_ref();
    let plan = &request.plan;
    let exe = plan.executable.as_path();
    debug!("launch_via_proton: exe={}", exe.display());

    if plan.compatibility != Some(CompatRequirement::Proton) {
        return Err(anyhow!(
            "the launch plan for {} has no Proton requirement",
            exe.display()
        ));
    }
    let app_id = steam.map_or("0", |steam| steam.app_id);

    let prefix = existing_prefix(exe);
    let heroic = match &prefix {
        Some(ExistingPrefix::Wine(dir) | ExistingPrefix::Proton(dir)) => heroic::runner_for(dir),
        None => None,
    };
    let heroic = match (&prefix, heroic) {
        (Some(ExistingPrefix::Wine(_)), Some(runner)) if runner.kind == RunnerKind::Wine => {
            Some(runner)
        }
        (Some(ExistingPrefix::Proton(_)), Some(runner)) if runner.kind == RunnerKind::Proton => {
            Some(runner)
        }
        (_, Some(runner)) => {
            warn!(
                "Heroic's runner {} ({:?}) does not fit this prefix; ignoring it",
                runner.name, runner.kind
            );
            None
        }
        _ => None,
    };

    if let (Some(ExistingPrefix::Wine(dir)), Some(runner)) = (&prefix, &heroic) {
        info!(
            "Using Heroic's runner {} at {}",
            runner.name,
            runner.bin.display()
        );
        return launch_in_wine_prefix(request, &runner.bin, dir, &runner.env);
    }

    let steam_root = find_steam_root();
    if let Some(root) = &steam_root {
        debug!("Using Steam root at {}", root.display());
    }

    let proton_bin = if let Some(runner) = &heroic {
        info!(
            "Using Heroic's runner {} at {}",
            runner.name,
            runner.bin.display()
        );
        runner.bin.clone()
    } else {
        let root = steam_root
            .as_deref()
            .ok_or_else(|| anyhow!("could not determine Steam client install directory"))?;
        find_dwproton_script(
            root,
            &request.proton_version,
            &request.proton_custom_path,
            game.proton,
        )
        .ok_or_else(|| {
            anyhow!(
                "DW-Proton is not installed (looked for a DW-Proton build in {})",
                root.join("compatibilitytools.d").display()
            )
        })?
    };

    let compat_data = match prefix {
        Some(ExistingPrefix::Wine(dir)) => {
            let wine = find_wine_binary(&proton_bin).ok_or_else(|| {
                anyhow!("could not locate a wine binary (checked Proton dirs and PATH)")
            })?;
            return launch_in_wine_prefix(request, &wine, &dir, &[]);
        }
        Some(ExistingPrefix::Proton(compat)) => {
            info!(
                "{} lives inside the Proton prefix {}; launching it there",
                exe.display(),
                compat.display()
            );
            compat
        }
        None => aurora_compat_data(steam.map_or(game_id, |steam| steam.app_id))?,
    };
    let steam_root = steam_root.unwrap_or_default();

    if is_in_steam_library(exe) {
        debug!("launch_via_proton: exe lives inside a Steam library");
    } else {
        debug!("launch_via_proton: exe is outside any Steam library");
    }

    let work_dir = plan.working_directory.as_path();
    if !compat_data.join("pfx").is_dir() {
        info!(
            "Prefix at {} does not exist yet; bootstrapping it via Proton",
            compat_data.join("pfx").display()
        );
        if let Err(e) = bootstrap_prefix(&proton_bin, &steam_root, &compat_data, work_dir, app_id) {
            warn!("Could not bootstrap the Proton prefix ({e:#})");
        }
    }

    ensure_dll_overrides(
        &proton_bin,
        &compat_data.join("pfx"),
        &plan.dll_overrides,
        steam,
    );

    let umu = steam.is_none().then(|| find_in_path("umu-run")).flatten();
    info!(
        "Launching {} via Proton at {} (compat data {}){}",
        exe.display(),
        proton_bin.display(),
        compat_data.display(),
        umu.as_ref()
            .map_or_else(String::new, |umu| format!(" through {}", umu.display()))
    );

    let opts = proton_launch_options(&request.proton_args);

    let mut command_line: Vec<OsString> = Vec::new();
    command_line.extend(opts.wrapper.iter().map(OsString::from));
    if let Some(umu) = &umu {
        command_line.push(umu.as_os_str().to_os_string());
    } else {
        command_line.push(proton_bin.as_os_str().to_os_string());
        command_line.push(OsString::from("waitforexitandrun"));
    }
    command_line.push(exe.as_os_str().to_os_string());
    command_line.extend(plan.arguments.iter().map(OsString::from));
    command_line.extend(opts.trailing_args.iter().map(OsString::from));

    let mut command_line = command_line.into_iter();
    let program = PathBuf::from(
        command_line
            .next()
            .expect("the Proton path is always present"),
    );

    let mut cmd = command_as_real_user(&program);
    cmd.args(command_line);
    cmd.envs(plan.environment.iter().map(|(k, v)| (k, v)));
    if let Some(runner) = &heroic {
        cmd.envs(runner.env.iter().map(|(k, v)| (k, v)));
    }
    for (k, v) in &opts.env {
        cmd.env(k, v);
    }
    if umu.is_some() {
        cmd.env("WINEPREFIX", &compat_data)
            .env("PROTONPATH", proton_bin.parent().unwrap_or(&proton_bin))
            .env("GAMEID", "umu-default");
    }
    capture_output(&mut cmd);

    let child = cmd
        .current_dir(work_dir)
        .env("PWD", work_dir)
        .env("STEAM_COMPAT_CLIENT_INSTALL_PATH", &steam_root)
        .env("STEAM_COMPAT_DATA_PATH", &compat_data)
        .env("SteamAppId", app_id)
        .env("SteamGameId", app_id)
        .spawn()
        .with_context(|| {
            format!(
                "failed to spawn {} for {}",
                program.display(),
                exe.display()
            )
        })?;

    Ok(child)
}

fn capture_output(cmd: &mut Command) {
    let path = shared::logger::wine_log_path();
    let file = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::File::create(&path));
    let file = match file {
        Ok(file) => file,
        Err(e) => {
            warn!(
                "Could not create {} ({e}); Wine output is not saved",
                path.display()
            );
            return;
        }
    };
    if let Err(e) = chown_to_real_user(&path) {
        debug!("could not chown {}: {e:#}", path.display());
    }
    match file.try_clone() {
        Ok(copy) => {
            cmd.stdout(copy).stderr(file);
            info!("Saving Wine output to {}", path.display());
        }
        Err(e) => warn!(
            "Could not share {} ({e}); Wine output is not saved",
            path.display()
        ),
    }
}

fn launch_in_wine_prefix(
    request: &LaunchInput,
    wine: &Path,
    prefix: &Path,
    runner_env: &[(String, String)],
) -> Result<std::process::Child> {
    let plan = &request.plan;
    let exe = plan.executable.as_path();
    let work_dir = plan.working_directory.as_path();

    info!(
        "{} lives inside the Wine prefix {}; launching it there with {}",
        exe.display(),
        prefix.display(),
        wine.display()
    );

    for dll in &plan.dll_overrides {
        if let Err(e) = set_override(wine, prefix, dll) {
            warn!(
                "Could not set the {dll}.dll override in {} ({e:#})",
                prefix.display()
            );
        }
    }

    let opts = proton_launch_options(&request.proton_args);

    let mut command_line: Vec<OsString> = Vec::new();
    command_line.extend(opts.wrapper.iter().map(OsString::from));
    command_line.push(wine.as_os_str().to_os_string());
    command_line.push(exe.as_os_str().to_os_string());
    command_line.extend(plan.arguments.iter().map(OsString::from));
    command_line.extend(opts.trailing_args.iter().map(OsString::from));

    let mut command_line = command_line.into_iter();
    let program = PathBuf::from(
        command_line
            .next()
            .expect("the wine path is always present"),
    );

    let mut cmd = command_as_real_user(&program);
    cmd.args(command_line);
    cmd.envs(plan.environment.iter().map(|(k, v)| (k, v)));
    cmd.envs(runner_env.iter().map(|(k, v)| (k, v)));
    for (k, v) in &opts.env {
        cmd.env(k, v);
    }
    if !plan.dll_overrides.is_empty() {
        cmd.env(
            "WINEDLLOVERRIDES",
            format!("{}=n,b", plan.dll_overrides.join(",")),
        );
    }
    capture_output(&mut cmd);

    cmd.current_dir(work_dir)
        .env("PWD", work_dir)
        .env("WINEPREFIX", prefix)
        .spawn()
        .with_context(|| {
            format!(
                "failed to spawn {} for {}",
                program.display(),
                exe.display()
            )
        })
}

pub fn prepare_epic_prefix(app: &str, overrides: &[String]) {
    if overrides.is_empty() {
        return;
    }
    match apply_epic_overrides(app, overrides) {
        Ok(prefix) => info!(
            "Applied Wine DLL overrides {overrides:?} to Epic prefix {}",
            prefix.display()
        ),
        Err(e) => warn!(
            "Could not configure Wine DLL overrides in the Epic Games Launcher prefix ({e:#}); \
             mods will not load until the game has been started once from the Epic Games Launcher"
        ),
    }
}

pub fn prepare_heroic_prefix(app: &str, overrides: &[String]) {
    if overrides.is_empty() {
        return;
    }
    match apply_heroic_overrides(app, overrides) {
        Ok(prefix) => info!(
            "Applied Wine DLL overrides {overrides:?} to Heroic prefix {}",
            prefix.display()
        ),
        Err(e) => warn!(
            "Could not configure Wine DLL overrides in the Heroic prefix ({e:#}); \
             mods will not load until the game has been started once from Heroic"
        ),
    }
}

fn apply_heroic_overrides(app: &str, overrides: &[String]) -> Result<PathBuf> {
    let found = heroic::prefix_for_app(app)
        .ok_or_else(|| anyhow!("no Heroic settings with a usable Wine runner for {app}"))?;
    if !found.prefix.join("system.reg").is_file() {
        return Err(anyhow!("prefix {} does not exist", found.prefix.display()));
    }
    debug!("Using Heroic runner wine at {}", found.wine.display());
    for dll in overrides {
        set_override(&found.wine, &found.prefix, dll)
            .with_context(|| format!("failed to set override for {dll}.dll"))?;
    }
    Ok(found.prefix)
}

fn apply_epic_overrides(app: &str, overrides: &[String]) -> Result<PathBuf> {
    let compat = epic_data_root()
        .ok_or_else(|| anyhow!("could not determine the user's home directory"))?
        .join("com.epicgames.eglv2")
        .join("compat");
    let compat_data = compat.join("compatdata").join(app);
    let prefix = compat_data.join("pfx");
    if !prefix.is_dir() {
        return Err(anyhow!("prefix {} does not exist", prefix.display()));
    }
    let wine = epic_runtime_wine(&compat, &compat_data).ok_or_else(|| {
        anyhow!(
            "no Proton runtime found in {}",
            compat.join("runtime").display()
        )
    })?;
    debug!("Using Epic runtime wine at {}", wine.display());
    for dll in overrides {
        set_override(&wine, &prefix, dll)
            .with_context(|| format!("failed to set override for {dll}.dll"))?;
    }
    Ok(prefix)
}

fn epic_data_root() -> Option<PathBuf> {
    let xdg = std::env::var_os("XDG_DATA_HOME")
        .filter(|dir| !dir.is_empty() && std::env::var_os("SUDO_USER").is_none())
        .map(PathBuf::from);
    xdg.or_else(|| real_home().map(|home| home.join(".local").join("share")))
}

fn epic_runtime_wine(compat: &Path, compat_data: &Path) -> Option<PathBuf> {
    let wine_in = |dir: &Path| {
        let wine = dir.join("files").join("bin").join("wine");
        wine.is_file().then_some(wine)
    };
    let used = std::fs::read_to_string(compat_data.join("config_info")).ok();
    let from_prefix = used
        .iter()
        .flat_map(|text| text.lines())
        .find_map(|line| Path::new(line.trim()).ancestors().find_map(wine_in));
    from_prefix.or_else(|| {
        let mut runtimes: Vec<PathBuf> = std::fs::read_dir(compat.join("runtime"))
            .ok()?
            .flatten()
            .map(|entry| entry.path())
            .collect();
        runtimes.sort();
        runtimes.iter().rev().find_map(|dir| wine_in(dir))
    })
}

pub fn open_uri(uri: &str) -> Result<()> {
    let mut child = command_as_real_user(Path::new("xdg-open"))
        .arg(uri)
        .spawn()
        .context("failed to spawn xdg-open")?;
    std::thread::spawn(move || {
        if let Ok(status) = child.wait()
            && !status.success()
        {
            warn!("xdg-open exited with {status}");
        }
    });
    Ok(())
}

fn proton_launch_options(raw: &str) -> LaunchOptions {
    let raw = raw.trim();

    if raw.is_empty() {
        return LaunchOptions::default();
    }

    let opts = launch_options::parse(raw);

    info!(
        "Proton launch options: env={:?} wrapper={:?} args={:?} (%command% {})",
        opts.env,
        opts.wrapper,
        opts.trailing_args,
        if opts.has_command {
            "present"
        } else {
            "absent, treating the remaining tokens as game arguments"
        }
    );

    opts
}

fn bootstrap_prefix(
    proton_bin: &Path,
    steam_root: &Path,
    compat_data: &Path,
    work_dir: &Path,
    app_id: &str,
) -> Result<()> {
    let status = command_as_real_user(proton_bin)
        .args(["run", "wineboot"])
        .current_dir(work_dir)
        .env("PWD", work_dir)
        .env("STEAM_COMPAT_CLIENT_INSTALL_PATH", steam_root)
        .env("STEAM_COMPAT_DATA_PATH", compat_data)
        .env("SteamAppId", app_id)
        .env("SteamGameId", app_id)
        .env("WINEDEBUG", "-all")
        .status()
        .with_context(|| format!("failed to spawn {} run wineboot", proton_bin.display()))?;

    if !status.success() {
        return Err(anyhow!("`proton run wineboot` exited with {status}"));
    }

    Ok(())
}

fn ensure_dll_overrides(
    proton_bin: &Path,
    prefix: &Path,
    overrides: &[String],
    steam: Option<&SteamMetadata>,
) {
    match apply_overrides(proton_bin, prefix, overrides) {
        Ok(()) => info!(
            "Applied WINEDLLOVERRIDES for {overrides:?} to prefix {}",
            prefix.display()
        ),
        Err(e) => warn!(
            "Could not automatically configure Wine DLL overrides ({e:#}); \
             mods will not load unless this is set manually via `winecfg`{}",
            steam.map_or_else(String::new, |steam| format!(
                " or `protontricks {} winecfg`",
                steam.app_id
            ))
        ),
    }
}

fn apply_overrides(proton_bin: &Path, prefix: &Path, overrides: &[String]) -> Result<()> {
    if !prefix.is_dir() {
        return Err(anyhow!("prefix {} does not exist", prefix.display()));
    }

    let wine = find_wine_binary(proton_bin)
        .ok_or_else(|| anyhow!("could not locate a wine binary (checked Proton dirs and PATH)"))?;

    debug!("Using wine binary at {}", wine.display());

    for dll in overrides {
        set_override(&wine, prefix, dll)
            .with_context(|| format!("failed to set override for {dll}.dll"))?;
    }

    Ok(())
}

fn set_override(wine: &Path, prefix: &Path, dll_name: &str) -> Result<()> {
    let status = command_as_real_user(wine)
        .env("WINEPREFIX", prefix)
        .env("WINEDEBUG", "-all")
        .args([
            "reg",
            "add",
            r"HKEY_CURRENT_USER\Software\Wine\DllOverrides",
            "/v",
            dll_name,
            "/d",
            "native,builtin",
            "/f",
        ])
        .status()
        .with_context(|| format!("failed to spawn `wine reg add` for {dll_name}"))?;

    if !status.success() {
        return Err(anyhow!("`wine reg add` exited with {status}"));
    }

    Ok(())
}

fn is_in_steam_library(exe: &Path) -> bool {
    let Ok(exe) = exe.canonicalize() else {
        warn!(
            "could not canonicalize {}; treating it as outside Steam",
            exe.display()
        );
        return false;
    };

    steam_libraries()
        .iter()
        .filter_map(|library| library.canonicalize().ok())
        .any(|library| exe.starts_with(&library))
}

fn aurora_compat_data(id: &str) -> Result<PathBuf> {
    let dir = compat_data_dir_for(id)
        .ok_or_else(|| anyhow!("could not determine the user's home directory"))?;

    std::fs::create_dir_all(&dir)
        .with_context(|| format!("could not create compat data directory {}", dir.display()))?;

    let compatdata_dir = dir
        .parent()
        .ok_or_else(|| anyhow!("{} has no parent directory", dir.display()))?;
    let aurora_dir = compatdata_dir
        .parent()
        .ok_or_else(|| anyhow!("{} has no parent directory", compatdata_dir.display()))?;

    for created in [aurora_dir, compatdata_dir, dir.as_path()] {
        if let Err(e) = chown_to_real_user(created) {
            warn!(
                "could not chown {} to the invoking user: {e:#}",
                created.display()
            );
        }
    }

    Ok(dir)
}

fn command_as_real_user(program: &Path) -> Command {
    use std::os::unix::process::CommandExt;
    let mut cmd = Command::new(program);
    let Some(user) = real_user() else { return cmd };
    if unsafe { libc::geteuid() } != 0 || user.uid == 0 {
        return cmd;
    }

    cmd.uid(user.uid).gid(user.gid);
    cmd.env("HOME", &user.home);
    cmd.env("USER", &user.name);
    cmd.env("LOGNAME", &user.name);

    let runtime_dir = PathBuf::from(format!("/run/user/{}", user.uid));
    if runtime_dir.is_dir() {
        cmd.env("XDG_RUNTIME_DIR", &runtime_dir);
    }

    debug!(
        "Dropping privileges to uid {} for {}",
        user.uid,
        program.display()
    );
    cmd
}

fn chown_to_real_user(path: &Path) -> Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let Some(user) = real_user() else {
        return Ok(());
    };

    let c_path = CString::new(path.as_os_str().as_bytes())
        .with_context(|| format!("{} contains an interior NUL", path.display()))?;

    if unsafe { libc::chown(c_path.as_ptr(), user.uid, user.gid) } != 0 {
        return Err(std::io::Error::last_os_error())
            .with_context(|| format!("chown {}", path.display()));
    }
    Ok(())
}

struct DwProtonBuild {
    rank: (u8, bool, Vec<u64>),
    name: String,
    script: PathBuf,
}

impl DwProtonBuild {
    const fn new(rank: (u8, bool, Vec<u64>), name: String, script: PathBuf) -> Self {
        Self { rank, name, script }
    }
}

fn dwproton_builds(steam_root: &Path, preference: ProtonPreference) -> Vec<DwProtonBuild> {
    let tools_dir = steam_root.join("compatibilitytools.d");
    let Ok(entries) = std::fs::read_dir(&tools_dir) else {
        debug!("could not read {}", tools_dir.display());
        return Vec::new();
    };

    let mut builds = Vec::new();

    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy().into_owned();
        let lower = name.to_lowercase();
        if !lower.contains("dw-proton") && !lower.contains("dwproton") {
            continue;
        }

        let script = entry.path().join("proton");
        if !script.is_file() {
            debug!("skipping DW-Proton candidate {name}: no `proton` script inside");
            continue;
        }

        let is_latest = lower.contains("latest");
        let vkey = version_key(&name);

        let priority = match (preference, vkey.first()) {
            (ProtonPreference::Latest, _) => u8::from(is_latest) * 3,
            (ProtonPreference::Stable, Some(&10)) => 2,
            (ProtonPreference::Stable, Some(&11)) => 1,
            (ProtonPreference::Stable, _) => 0,
        };

        builds.push(DwProtonBuild::new(
            (priority, is_latest, vkey),
            name,
            script,
        ));
    }

    builds.sort_by(|a, b| b.rank.cmp(&a.rank));
    builds
}

pub fn installed_dwproton_builds(preference: ProtonPreference) -> Vec<String> {
    let Some(steam_root) = find_steam_root() else {
        warn!("could not determine the Steam client install directory; no DW-Proton builds listed");
        return Vec::new();
    };

    dwproton_builds(&steam_root, preference)
        .into_iter()
        .map(|build| build.name)
        .collect()
}

pub fn resolve_proton_dirs(picked: &Path) -> Vec<PathBuf> {
    if is_proton_dir(picked) {
        return vec![picked.to_path_buf()];
    }

    let Ok(entries) = std::fs::read_dir(picked) else {
        warn!("could not read {}", picked.display());
        return Vec::new();
    };

    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| is_proton_dir(path))
        .collect();

    dirs.sort();
    dirs
}

fn is_proton_dir(dir: &Path) -> bool {
    dir.join("proton").is_file()
}

fn saved_custom_paths() -> Vec<PathBuf> {
    let configured = shared::config::get(shared::config::key::PROTON_CUSTOM_PATHS);
    let Some(paths) = configured.as_array() else {
        return Vec::new();
    };

    paths
        .iter()
        .filter_map(|path| path.as_str())
        .map(PathBuf::from)
        .collect()
}

fn save_custom_paths(paths: &[PathBuf]) {
    let paths: Vec<String> = paths
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();

    shared::config::set(shared::config::key::PROTON_CUSTOM_PATHS, paths);
}

pub fn custom_proton_builds() -> Vec<PathBuf> {
    saved_custom_paths()
        .into_iter()
        .filter(|dir| {
            let valid = is_proton_dir(dir);
            if !valid {
                debug!("custom Proton installation {} is gone", dir.display());
            }
            valid
        })
        .collect()
}

pub fn add_custom_proton_builds(dirs: &[PathBuf]) {
    let mut paths = saved_custom_paths();

    for dir in dirs {
        if paths.contains(dir) {
            debug!("{} was already added", dir.display());
        } else {
            paths.push(dir.clone());
        }
    }

    save_custom_paths(&paths);
}

pub fn remove_custom_proton_build(dir: &Path) {
    let mut paths = saved_custom_paths();
    paths.retain(|path| path != dir);
    save_custom_paths(&paths);
}

fn selected_custom_proton(configured: &str) -> Option<PathBuf> {
    let configured = configured.trim();

    if configured.is_empty() {
        return None;
    }

    let dir = PathBuf::from(configured);
    if !is_proton_dir(&dir) {
        warn!(
            "the selected Proton installation {} no longer exists; \
             falling back to automatic selection",
            dir.display()
        );
        return None;
    }

    Some(dir)
}

pub fn is_proton_version_not_recommended(version: &str, preference: ProtonPreference) -> bool {
    debug!("is_proton_version_not_recommended: version={version:?} preference={preference:?}");
    if version.is_empty() {
        return false;
    }
    match preference {
        ProtonPreference::Stable => !version.contains("10."),
        ProtonPreference::Latest => !version.to_lowercase().contains("latest"),
    }
}

fn find_dwproton_script(
    steam_root: &Path,
    configured: &str,
    custom_path: &str,
    preference: ProtonPreference,
) -> Option<PathBuf> {
    if let Some(dir) = selected_custom_proton(custom_path) {
        info!(
            "Using the manually selected Proton installation at {}",
            dir.display()
        );
        return Some(dir.join("proton"));
    }

    let builds = dwproton_builds(steam_root, preference);

    let configured = configured.trim();

    if !configured.is_empty() {
        match builds.iter().find(|build| build.name == configured) {
            Some(build) => {
                info!(
                    "Using the configured DW-Proton build {} at {}",
                    build.name,
                    build.script.display()
                );
                return Some(build.script.clone());
            }
            None => warn!(
                "The configured DW-Proton build {configured:?} is not installed any more; \
                 falling back to automatic selection"
            ),
        }
    }

    let build = builds.into_iter().next()?;

    info!(
        "Selected DW-Proton build {} at {}",
        build.name,
        build.script.display()
    );

    Some(build.script)
}

fn version_key(name: &str) -> Vec<u64> {
    let mut parts = Vec::new();
    let mut current = String::new();

    for ch in name.chars() {
        if ch.is_ascii_digit() {
            current.push(ch);
        } else if !current.is_empty() {
            parts.extend(current.parse::<u64>().ok());
            current.clear();
        }
    }
    if !current.is_empty() {
        parts.extend(current.parse::<u64>().ok());
    }

    parts
}

fn find_wine_binary(proton_bin: &Path) -> Option<PathBuf> {
    if let Some(build_dir) = proton_bin.parent() {
        for candidate in [
            build_dir.join("files").join("bin").join("wine"),
            build_dir.join("dist").join("bin").join("wine"),
        ] {
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }

    which_wine()
}

fn which_wine() -> Option<PathBuf> {
    find_in_path("wine")
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

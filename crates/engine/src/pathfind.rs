use anyhow::{Result, anyhow};
use jwalk::WalkDir;
use log::*;
use rayon::iter::{IntoParallelIterator as _, ParallelIterator as _};

use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::{Engine, InstallInfo};

const MAX_ANCESTOR_HOPS: usize = 6; // maximum number of ancestor jumps done when searching for the install root
const MAX_DESCENDANT_DEPTH: usize = 3;
const LIBRARY_FOLDERS: &[&str] = &[
    "common",
    "Games",
    "SteamLibrary",
    "Program Files",
    "Program Files (x86)",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provenance {
    Configured,
    Ancestor,
    Child,
    SteamLibrary,
    KnownLocation,
    CompatData,
    MarkerScan,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiscoveryInputs {
    pub steam_libraries: Vec<PathBuf>,
    pub install_bases: Vec<PathBuf>,
    pub compat_prefixes: Vec<PathBuf>,
    pub scan_roots: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstallationCandidate {
    root: PathBuf,
    provenance: Vec<Provenance>,
}

impl InstallationCandidate {
    pub fn root(&self) -> &Path {
        &self.root
    }
    pub fn provenance(&self) -> &[Provenance] {
        &self.provenance
    }
}

fn is_library_folder(name: &str) -> bool {
    LIBRARY_FOLDERS.iter().any(|f| f.eq_ignore_ascii_case(name))
}

pub fn validate_game_path(engine: &dyn Engine, path: &Path) -> bool {
    if !path.is_dir() {
        return false;
    }

    let launchers = engine.launchers();
    let executables = engine.processes();
    let markers = engine.markers();
    for m in markers {
        if Path::new(&path.join(m)).exists() {
            trace!("Validated {} via marker {m}", path.display());
            return true;
        }
    }
    for entry in path.read_dir().unwrap().flatten() {
        if launchers
            .iter()
            .find(|l| l.eq_ignore_ascii_case(&entry.file_name().to_string_lossy()))
            .is_some()
        {
            trace!("Validated {} ", path.display(),);
            return true;
        }

        if executables
            .iter()
            .find(|e| e.eq_ignore_ascii_case(&entry.file_name().to_string_lossy()))
            .is_some()
        {
            trace!("Validated {} via client tree", path.display());

            return true;
        }
    }

    trace!(
        "Validation failed for {}: no launcher or binary match",
        path.display()
    );
    false
}

fn folder_name_matches(engine: &dyn Engine, candidate: &str) -> bool {
    engine
        .folder_names()
        .iter()
        .any(|alias| alias.eq_ignore_ascii_case(candidate))
}

fn has_launcher(engine: &dyn Engine, path: &Path) -> bool {
    engine
        .launchers()
        .iter()
        .any(|launcher| path.join(launcher).exists())
}

pub fn resolve_game_root(engine: &dyn Engine, path: &Path) -> Option<(PathBuf, Provenance)> {
    if path.as_os_str().is_empty() {
        return None;
    }

    let mut ancestors = path.ancestors().take(MAX_ANCESTOR_HOPS + 1);
    let root = ancestors
        .clone()
        .find(|dir| has_launcher(engine, dir))
        .or_else(|| ancestors.find(|dir| validate_game_path(engine, dir)));

    if let Some(root) = root {
        if root == path {
            return Some((root.to_path_buf(), Provenance::Configured));
        }
        info!(
            "{} points inside the install; using its root {}",
            path.display(),
            root.display()
        );
        return Some((root.to_path_buf(), Provenance::Ancestor));
    }

    let mut level = child_dirs(path);
    for _ in 0..MAX_DESCENDANT_DEPTH {
        let found = level.iter().find(|child| {
            let name = child.file_name().unwrap_or_default().to_string_lossy();
            (folder_name_matches(engine, &name) || has_launcher(engine, child))
                && validate_game_path(engine, child)
        });
        if let Some(child) = found {
            info!(
                "{} is above the install; using {}",
                path.display(),
                child.display()
            );
            return Some((child.clone(), Provenance::Child));
        }
        level = level.iter().flat_map(|dir| child_dirs(dir)).collect();
    }

    None
}

fn child_dirs(path: &Path) -> Vec<PathBuf> {
    let mut children: Vec<PathBuf> = fs::read_dir(path)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .map(|entry| entry.path())
        .collect();
    children.sort();
    children
}

#[cfg(windows)]
fn should_descend(_parent: &Path, name: &str) -> bool {
    const EXCLUDED: &[&str] = &[
        "Windows",
        "AppData",
        "ProgramData",
        "$Recycle.Bin",
        "System Volume Information",
    ];

    !EXCLUDED.iter().any(|e| e.eq_ignore_ascii_case(name))
}

#[cfg(not(windows))]
fn should_descend(parent: &Path, name: &str) -> bool {
    const PRUNED_ROOTS: &[&str] = &[
        "proc",
        "sys",
        "dev",
        "boot",
        "etc",
        "tmp",
        "usr",
        "bin",
        "sbin",
        "lib",
        "lib32",
        "lib64",
        "libx32",
        "var",
        "lost+found",
        "snap",
    ];

    if parent == Path::new("/") {
        return !PRUNED_ROOTS.contains(&name);
    }

    if parent == Path::new("/run") {
        return matches!(name, "media" | "mount" | "mnt");
    }

    true
}

fn steam_candidates(engine: &dyn Engine, libraries: &[PathBuf]) -> Vec<PathBuf> {
    let mut found = Vec::new();

    for library in libraries {
        let common = library.join("steamapps").join("common");
        let Ok(entries) = fs::read_dir(&common) else {
            continue;
        };

        trace!("Scanning Steam library {}", common.display());

        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .map(|entry| entry.path())
            .collect();
        dirs.sort();

        for path in dirs {
            let name = path.file_name().unwrap_or_default().to_string_lossy();

            if folder_name_matches(engine, &name) {
                if validate_game_path(engine, &path) {
                    found.push(path);
                }
            } else if has_launcher(engine, &path) {
                info!(
                    "Steam library entry {} was renamed but carries a launcher",
                    path.display()
                );
                found.push(path);
            }
        }
    }

    found
}

fn known_location_candidates(engine: &dyn Engine, bases: &[PathBuf]) -> Vec<PathBuf> {
    bases
        .iter()
        .flat_map(|base| {
            engine
                .folder_names()
                .iter()
                .map(move |name| base.join(name))
        })
        .filter(|candidate| {
            trace!("Probing default install path {}", candidate.display());
            validate_game_path(engine, candidate)
        })
        .collect()
}

fn compat_data_candidates(engine: &dyn Engine, prefixes: &[PathBuf]) -> Vec<PathBuf> {
    if prefixes.is_empty() {
        return Vec::new();
    }

    debug!(
        "Searching {} Proton prefix(es) for the game",
        prefixes.len()
    );

    let per_prefix: Vec<Vec<PathBuf>> = prefixes
        .to_vec()
        .into_par_iter()
        .map(|prefix| {
            let mut found: Vec<PathBuf> = WalkDir::new(&prefix)
                .follow_links(false)
                .skip_hidden(true)
                .process_read_dir(|_, _, (), dir_entry_results| {
                    dir_entry_results.retain(|dir_entry_result| {
                        dir_entry_result
                            .as_ref()
                            .is_ok_and(|dir_entry| dir_entry.file_type.is_dir())
                    });
                })
                .into_iter()
                .filter_map(|dir_entry_result| {
                    let entry = dir_entry_result.ok()?;
                    if !folder_name_matches(engine, &entry.file_name().to_string_lossy()) {
                        return None;
                    }

                    let path = entry.path();
                    trace!("Prefix {} contains {}", prefix.display(), path.display());
                    validate_game_path(engine, &path).then_some(path)
                })
                .collect();
            found.sort();
            found
        })
        .collect();

    per_prefix.into_iter().flatten().collect()
}

fn scan_candidate(engine: &dyn Engine, roots: &[PathBuf]) -> Option<PathBuf> {
    roots.to_vec().into_par_iter().find_map_any(|root| {
        WalkDir::new(root)
            .follow_links(false)
            .skip_hidden(true)
            .process_read_dir(|_, parent, (), dir_entry_results| {
                dir_entry_results.retain(|dir_entry_result| {
                    if let Ok(dir_entry) = dir_entry_result {
                        if !dir_entry.file_type.is_dir() {
                            return false;
                        }

                        should_descend(parent, &dir_entry.file_name.to_string_lossy())
                    } else {
                        true
                    }
                });
            })
            .into_iter()
            .find_map(|dir_entry_result| {
                let entry = dir_entry_result.ok()?;
                if !entry.file_type().is_dir() {
                    return None;
                }

                let name = entry.file_name().to_string_lossy().into_owned();
                let matches_name = folder_name_matches(engine, &name);
                let in_library = entry
                    .parent_path()
                    .file_name()
                    .is_some_and(|parent| is_library_folder(&parent.to_string_lossy()));

                if !matches_name && !in_library {
                    return None;
                }

                let path = entry.path();
                let valid = if matches_name {
                    validate_game_path(engine, &path)
                } else {
                    has_launcher(engine, &path)
                };

                if !valid {
                    if matches_name {
                        debug!(
                            "{} matches the game folder name but holds no game files; \
                             continuing the search",
                            path.display()
                        );
                    }
                    return None;
                }

                Some(path)
            })
    })
}

fn same_location(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

fn push_candidate(
    candidates: &mut Vec<InstallationCandidate>,
    root: PathBuf,
    provenance: Provenance,
) {
    if let Some(existing) = candidates
        .iter_mut()
        .find(|candidate| same_location(&candidate.root, &root))
    {
        if !existing.provenance.contains(&provenance) {
            existing.provenance.push(provenance);
        }
        return;
    }

    candidates.push(InstallationCandidate {
        root,
        provenance: vec![provenance],
    });
}

fn check_absolute(field: &str, paths: &[PathBuf]) -> Result<()> {
    paths
        .iter()
        .find(|path| !path.is_absolute())
        .map_or(Ok(()), |path| {
            Err(anyhow!(
                "discovery input {field} has a relative path {}",
                path.display()
            ))
        })
}

pub fn find_game_root(engine: &dyn Engine) -> Result<Option<SelectedRoot>> {
    let instant = std::time::Instant::now();
    let candidates = discover(engine, &DiscoveryInputs::observe_host(engine))?;
    let found = select_root(engine, None, &candidates)?;
    info!(
        "Discovery found {} candidate(s) in {:?}",
        candidates.len(),
        instant.elapsed()
    );
    Ok(found)
}

pub fn discover(
    engine: &dyn Engine,
    inputs: &DiscoveryInputs,
) -> Result<Vec<InstallationCandidate>> {
    check_absolute("steam_libraries", &inputs.steam_libraries)?;
    check_absolute("install_bases", &inputs.install_bases)?;
    check_absolute("compat_prefixes", &inputs.compat_prefixes)?;
    check_absolute("scan_roots", &inputs.scan_roots)?;

    let mut candidates = Vec::new();
    for root in steam_candidates(engine, &inputs.steam_libraries) {
        push_candidate(&mut candidates, root, Provenance::SteamLibrary);
    }
    for root in known_location_candidates(engine, &inputs.install_bases) {
        push_candidate(&mut candidates, root, Provenance::KnownLocation);
    }
    for root in compat_data_candidates(engine, &inputs.compat_prefixes) {
        push_candidate(&mut candidates, root, Provenance::CompatData);
    }

    if candidates.is_empty() && !inputs.scan_roots.is_empty() {
        info!("Falling back to a full filesystem scan");
        if let Some(root) = scan_candidate(engine, &inputs.scan_roots) {
            push_candidate(&mut candidates, root, Provenance::MarkerScan);
        }
    }

    Ok(candidates)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedRoot {
    pub root: PathBuf,
    pub provenance: Vec<Provenance>,
}

pub fn select_configured(engine: &dyn Engine, path: &Path) -> Option<SelectedRoot> {
    resolve_game_root(engine, path).map(|(root, provenance)| SelectedRoot {
        root,
        provenance: vec![provenance],
    })
}

pub fn select_root(
    engine: &dyn Engine,
    configured: Option<&Path>,
    candidates: &[InstallationCandidate],
) -> Result<Option<SelectedRoot>> {
    if let Some(path) = configured.filter(|path| !path.as_os_str().is_empty()) {
        return select_configured(engine, path)
            .map(Some)
            .ok_or_else(|| anyhow!("{} is not a game installation", path.display()));
    }

    Ok(candidates
        .iter()
        .find(|candidate| validate_game_path(engine, &candidate.root))
        .map(|candidate| SelectedRoot {
            root: candidate.root.clone(),
            provenance: candidate.provenance.clone(),
        }))
}

pub fn resolve_installation(
    engine: &dyn Engine,
    configured: Option<&Path>,
    candidates: &[InstallationCandidate],
) -> Result<Option<InstallInfo>> {
    let Some(selected) = select_root(engine, configured, candidates)? else {
        return Ok(None);
    };

    Ok(Some(engine.scan_root(&selected.root)))
}

impl DiscoveryInputs {
    pub fn observe_host(engine: &dyn Engine) -> Self {
        let steam_libraries = steam_libraries();

        #[cfg(target_os = "linux")]
        let compat_prefixes = crate::classes::steam::compatdata_prefixes(
            &steam_libraries,
            engine.descriptor().steam.as_ref(),
        );
        #[cfg(not(target_os = "linux"))]
        let compat_prefixes = {
            let _ = engine;
            Vec::new()
        };

        Self {
            install_bases: install_bases(),
            steam_libraries,
            compat_prefixes,
            scan_roots: get_root_paths(),
        }
    }
}

fn home_dir() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    {
        crate::classes::steam::real_home().or_else(dirs::home_dir)
    }
    #[cfg(not(target_os = "linux"))]
    {
        dirs::home_dir()
    }
}

fn install_bases() -> Vec<PathBuf> {
    if cfg!(windows) {
        let mut bases = vec![PathBuf::from(r"C:\Program Files")];
        bases.extend(
            get_root_paths()
                .into_iter()
                .filter(|root| root.as_os_str() != std::ffi::OsStr::new(r"C:\"))
                .map(|root| root.join("Program Files")),
        );
        return bases;
    }

    let Some(home) = home_dir() else {
        return Vec::new();
    };

    vec![
        home.clone(),
        home.join("Games"),
        home.join("Games/Heroic"),
        home.join(".wine/drive_c/Program Files"),
        home.join(".wine/drive_c/Program Files (x86)"),
        home.join(".wine/drive_c/Games"),
        PathBuf::from("/opt"),
    ]
}

#[cfg(target_os = "linux")]
fn steam_libraries() -> Vec<PathBuf> {
    crate::classes::steam::steam_libraries()
}

#[cfg(windows)]
pub(super) fn registry_string(hive: isize, subkey: &str, value: &str) -> Option<PathBuf> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::{OsStrExt as _, OsStringExt as _};
    use windows_sys::Win32::System::Registry::RegGetValueW;

    const RRF_RT_REG_SZ: u32 = 0x0000_0002;
    const ERROR_SUCCESS: u32 = 0;

    fn wide(text: &str) -> Vec<u16> {
        OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }

    let subkey_w = wide(subkey);
    let value_w = wide(value);
    let mut size: u32 = 0;

    let status = unsafe {
        RegGetValueW(
            hive as *mut _,
            subkey_w.as_ptr(),
            value_w.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &raw mut size,
        )
    };

    if status != ERROR_SUCCESS || size == 0 {
        trace!("Registry value {subkey}\\{value} is unavailable (status {status})");
        return None;
    }

    let mut buffer = vec![0u16; (size as usize).div_ceil(2)];
    let mut written = size;

    let status = unsafe {
        RegGetValueW(
            hive as *mut _,
            subkey_w.as_ptr(),
            value_w.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr().cast(),
            &raw mut written,
        )
    };

    if status != ERROR_SUCCESS {
        warn!("Could not read registry value {subkey}\\{value} (status {status})");
        return None;
    }

    let chars = (written as usize / 2).min(buffer.len());
    let text: Vec<u16> = buffer[..chars]
        .iter()
        .copied()
        .take_while(|unit| *unit != 0)
        .collect();

    if text.is_empty() {
        return None;
    }

    Some(PathBuf::from(std::ffi::OsString::from_wide(&text)))
}

#[cfg(windows)]
fn parse_library_folders(vdf_path: &Path) -> Vec<PathBuf> {
    let Ok(text) = fs::read_to_string(vdf_path) else {
        return Vec::new();
    };

    text.lines()
        .filter_map(|line| {
            let rest = line.trim().strip_prefix("\"path\"")?;
            let value = rest.trim().strip_prefix('"')?.strip_suffix('"')?;
            Some(PathBuf::from(value.replace("\\\\", "\\")))
        })
        .collect()
}

#[cfg(windows)]
fn steam_libraries() -> Vec<PathBuf> {
    const HKEY_CURRENT_USER: isize = -2_147_483_647;
    const HKEY_LOCAL_MACHINE: isize = -2_147_483_646;

    let mut roots: Vec<PathBuf> = [
        (HKEY_CURRENT_USER, r"Software\Valve\Steam", "SteamPath"),
        (
            HKEY_LOCAL_MACHINE,
            r"SOFTWARE\WOW6432Node\Valve\Steam",
            "InstallPath",
        ),
        (HKEY_LOCAL_MACHINE, r"SOFTWARE\Valve\Steam", "InstallPath"),
    ]
    .into_iter()
    .filter_map(|(hive, subkey, value)| registry_string(hive, subkey, value))
    .collect();

    roots.push(PathBuf::from(r"C:\Program Files (x86)\Steam"));

    let mut libraries = Vec::new();
    for root in roots {
        let steamapps = root.join("steamapps");
        if !steamapps.is_dir() {
            continue;
        }

        trace!("Found a Steam install at {}", root.display());
        libraries.push(root);
        libraries.extend(parse_library_folders(&steamapps.join("libraryfolders.vdf")));
    }

    libraries.sort();
    libraries.dedup();
    libraries
}

#[cfg(not(any(target_os = "linux", windows)))]
const fn steam_libraries() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(windows)]
fn suppress_error_dialogs() {
    use std::sync::Once;
    const SEM_FAILCRITICALERRORS: u32 = 0x0001;
    static ONCE: Once = Once::new();

    ONCE.call_once(|| unsafe {
        use windows_sys::Win32::System::Diagnostics::Debug::SetErrorMode;

        let previous = SetErrorMode(SEM_FAILCRITICALERRORS);
        SetErrorMode(previous | SEM_FAILCRITICALERRORS);
    });
}

fn get_root_paths() -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        suppress_error_dialogs();

        (b'A'..=b'Z')
            .filter_map(|b| {
                let path = PathBuf::from(format!("{}:\\", b as char));
                if !path.exists() {
                    return None;
                }

                if fs::read_dir(&path).is_err() {
                    debug!("Skipping drive {} because it is not ready", path.display());
                    return None;
                }

                Some(path)
            })
            .collect()
    }
    #[cfg(not(windows))]
    {
        vec![PathBuf::from("/")]
    }
}

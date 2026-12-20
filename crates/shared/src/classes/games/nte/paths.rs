use std::{
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use super::NTE_GAME_EXE;

pub const GAME_FOLDER_NAME: &str = "Neverness To Everness";
pub const PICTURE_FOLDER: &str = "NevernessToEverness";

const CLIENT: &str = "Client";
const QUALITY_DIRS: &[&str] = &["fhd", "hd"];

cfg_select! {
    windows => {
        pub const CLIENT_WIN64: &str = "Client\\WindowsNoEditor\\HT\\Binaries\\Win64";
        pub const WIN64: &str = "WindowsNoEditor\\HT\\Binaries\\Win64";
        pub const PAK_DIR: &str = "WindowsNoEditor\\HT\\Content\\Paks\\AuroraMods";
        pub const SELFIE: &str = "WindowsNoEditor\\Selfie";
    }
    unix => {
        pub const CLIENT_WIN64: &str = "Client/WindowsNoEditor/HT/Binaries/Win64";
        pub const WIN64: &str = "WindowsNoEditor/HT/Binaries/Win64";
        pub const PAK_DIR: &str = "WindowsNoEditor/HT/Content/Paks/AuroraMods";
        pub const SELFIE: &str = "WindowsNoEditor/Selfie";
    }
}

fn game_exe_modified(client: &Path) -> Option<SystemTime> {
    let meta = fs::metadata(client.join(WIN64).join(NTE_GAME_EXE)).ok()?;
    Some(meta.modified().unwrap_or(SystemTime::UNIX_EPOCH))
}

fn child_dir(root: &Path, name: &str) -> PathBuf {
    fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .find(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .eq_ignore_ascii_case(name)
        })
        .map_or_else(|| root.join(name), |entry| entry.path())
}

pub fn client_dir(root: &Path) -> PathBuf {
    let standard = root.join(CLIENT);
    QUALITY_DIRS
        .iter()
        .map(|dir| child_dir(root, dir).join(CLIENT))
        .chain(std::iter::once(standard.clone()))
        .filter_map(|client| game_exe_modified(&client).map(|modified| (modified, client)))
        .max_by_key(|(modified, _)| *modified)
        .map_or(standard, |(_, client)| client)
}

pub fn win64(root: &Path) -> PathBuf {
    client_dir(root).join(WIN64)
}

pub fn pak_dir(root: &Path) -> PathBuf {
    client_dir(root).join(PAK_DIR)
}

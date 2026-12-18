use std::{
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

use super::NTE_GAME_EXE;

pub const GAME_FOLDER_NAME: &str = "Neverness To Everness";
pub const PICTURE_FOLDER: &str = "NevernessToEverness";

const CLIENT: &str = "Client";
const FHD: &str = "fhd";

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

pub fn client_dir(root: &Path) -> PathBuf {
    let standard = root.join(CLIENT);
    let fhd = root.join(FHD).join(CLIENT);
    let use_fhd = match (game_exe_modified(&standard), game_exe_modified(&fhd)) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(standard), Some(fhd)) => fhd > standard,
    };
    if use_fhd { fhd } else { standard }
}

pub fn win64(root: &Path) -> PathBuf {
    client_dir(root).join(WIN64)
}

pub fn pak_dir(root: &Path) -> PathBuf {
    client_dir(root).join(PAK_DIR)
}
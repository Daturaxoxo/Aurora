use std::path::PathBuf;

use crate::mods::{AURORA_MOD_DIR, LAYOUT_FILE, PROFILES_DIR, USER_MOD_DIR};
use crate::{ModManager, ModNaming, nte::Nte};

const NAMING: ModNaming = ModNaming {
    extensions: &["pak", "utoc", "ucas"],
    toggle_extensions: &["pak"],
    disabled_suffix: ".disabled",
    ignored_suffixes: &["_P"],
};  

impl ModManager for Nte {
    fn mod_dirs(&self) -> Option<Vec<PathBuf>> {
        let paks = self.client_dir()?.join(super::PAKS_PATH);
        Some(vec![paks.join(AURORA_MOD_DIR), paks.join(USER_MOD_DIR)])
    }

    fn layout_backup(&self) -> Option<PathBuf> {
        Some(
            self.client_dir()?
                .join(super::PAKS_PATH)
                .join(LAYOUT_FILE),
        )
    }

    fn profiles_dir(&self) -> Option<PathBuf> {
        let paks = self.client_dir()?.join(super::PAKS_PATH);
        Some(paks.with_file_name(PROFILES_DIR))
    }

    fn naming(&self) -> ModNaming {
        NAMING
    }
}

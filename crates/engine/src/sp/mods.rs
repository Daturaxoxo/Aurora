use std::path::PathBuf;

use crate::mods::{AURORA_MOD_DIR, LAYOUT_FILE, PROFILES_DIR, USER_MOD_DIR};
use crate::{Engine, ModManager, ModNaming, sp::Sp};

const NAMING: ModNaming = ModNaming {
    extensions: &["pak", "utoc", "ucas"],
    toggle_extensions: &["pak"],
    disabled_suffix: ".disabled",
    ignored_suffixes: &["_P"],
};

impl Sp {
    fn pak_path(&self) -> Option<PathBuf> {
        Some(self.client_dir(&self.install_dir()?)?.join(super::PAKS))
    }
}

impl ModManager for Sp {
    fn mod_dirs(&self) -> Option<Vec<PathBuf>> {
        let paks = self.pak_path()?;
        Some(vec![paks.join(AURORA_MOD_DIR), paks.join(USER_MOD_DIR)])
    }

    fn layout_backup(&self) -> Option<PathBuf> {
        Some(self.pak_path()?.join(LAYOUT_FILE))
    }

    fn profiles_dir(&self) -> Option<PathBuf> {
        Some(self.pak_path()?.with_file_name(PROFILES_DIR))
    }

    fn naming(&self) -> ModNaming {
        NAMING
    }
}

use std::path::PathBuf;

use crate::{ModManager, ModNaming, nte::Nte};

const NAMING: ModNaming = ModNaming {
    extensions: &["pak", "utoc", "ucas"],
    toggle_extensions: &["pak"],
    disabled_suffix: ".disabled",
    ignored_suffixes: &["_P"],
};

const AURORA_MOD_DIR: &str = "AuroraMods";

impl ModManager for Nte {
    fn mod_dirs(&self) -> Option<Vec<PathBuf>> {
        let paks = self.client_dir()?.join(super::PAKS_PATH);
        Some(vec![paks.join(AURORA_MOD_DIR), paks.join("~mods")])
    }

    fn layout_backup(&self) -> Option<PathBuf> {
        Some(
            self.client_dir()?
                .join(super::PAKS_PATH)
                .join("AuroraLayout.toml"),
        )
    }

    fn naming(&self) -> ModNaming {
        NAMING
    }
}

use std::path::PathBuf;

use crate::{ModManager, ModNaming, nte::Nte};

const NAMING: ModNaming = ModNaming {
    extensions: &["pak", "utoc", "ucas"],
    toggle_extensions: &["pak"],
    disabled_suffix: ".disabled",
    ignored_suffixes: &["_P"],
};  

impl ModManager for Nte {
    fn paks_dir(&self) -> Option<PathBuf> {
        Some(self.client_dir()?.join(super::PAKS_PATH))
    }

    fn naming(&self) -> ModNaming {
        NAMING
    }
}

use std::path::PathBuf;

use crate::{Engine, ModManager, ModNaming, sp::Sp};

const NAMING: ModNaming = ModNaming {
    extensions: &["pak", "utoc", "ucas"],
    toggle_extensions: &["pak"],
    disabled_suffix: ".disabled",
    ignored_suffixes: &["_P"],
};

impl ModManager for Sp {
    fn paks_dir(&self) -> Option<PathBuf> {
        Some(self.client_dir(&self.install_dir()?)?.join(super::PAKS))
    }

    fn naming(&self) -> ModNaming {
        NAMING
    }
}

use super::PakEngine;
use anyhow::{Context, Result, anyhow};
use log::*;
use shared::classes::games::capabilities::ModNaming;
use shared::utils::read_dir_recursive;
use std::fs;
use std::path::Path;

impl PakEngine {
    pub(super) fn set_mods_bypassed(&self, bypass: bool) -> Result<()> {
        let mods = self
            .game
            .mod_manager()
            .filter(|mods| mods.naming().bypass_suffix.is_some());
        let Some(mods) = mods else {
            if bypass {
                return Err(anyhow!(
                    "{} cannot be launched without mods",
                    self.game.descriptor().display_name
                ));
            }
            return Ok(());
        };

        let layout = mods.layout(&self.game_path);
        for root in &layout.roots {
            let renamed = rename_paks(root, &layout.naming, bypass)?;
            if renamed > 0 {
                let action = if bypass { "Bypassed" } else { "Restored" };
                info!("{action} {renamed} mod pak(s) in {}", root.display());
            }
        }
        Ok(())
    }
}

fn rename_paks(root: &Path, naming: &ModNaming, bypass: bool) -> Result<usize> {
    if !root.is_dir() {
        return Ok(0);
    }

    let mut renamed = 0;
    for entry in read_dir_recursive(&root.to_path_buf()) {
        if entry.file_type().is_dir() {
            continue;
        }
        let Some(name) = naming.bypassed(&entry.file_name().to_string_lossy(), bypass) else {
            continue;
        };
        let old = entry.path();
        let new = old.with_file_name(name);
        // the live pak was installed after the bypassed one, so it is the one to keep
        if !bypass && new.exists() {
            warn!(
                "{} already exists, leaving {} untouched",
                new.display(),
                old.display()
            );
            continue;
        }
        fs::rename(&old, &new).with_context(|| format!("Could not rename {}", old.display()))?;
        renamed += 1;
    }
    Ok(renamed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use shared::classes::games::find_game;
    use std::path::PathBuf;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("aurora-{name}-{}", std::process::id()));
            fs::remove_dir_all(&dir).ok();
            fs::create_dir_all(dir.join("Group/Mod")).unwrap();
            Self(dir)
        }

        fn write(&self, name: &str, contents: &str) {
            fs::write(self.0.join(name), contents).unwrap();
        }

        fn read(&self, name: &str) -> Option<String> {
            fs::read_to_string(self.0.join(name)).ok()
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).ok();
        }
    }

    fn naming() -> ModNaming {
        *find_game("sp").unwrap().mod_manager().unwrap().naming()
    }

    #[test]
    fn only_live_paks_are_bypassed_and_restored() {
        let dir = TempDir::new("bypass-roundtrip");
        dir.write("a.pak", "a");
        dir.write("Group/Mod/b.PAK", "b");
        dir.write("Group/Mod/b.utoc", "toc");
        dir.write("Group/Mod/c.pak.disabled", "c");

        assert_eq!(rename_paks(&dir.0, &naming(), true).unwrap(), 2);
        assert_eq!(dir.read("a.pak"), None);
        assert_eq!(dir.read("a.pak.llc").as_deref(), Some("a"));
        assert_eq!(dir.read("Group/Mod/b.PAK.llc").as_deref(), Some("b"));
        assert_eq!(dir.read("Group/Mod/b.utoc").as_deref(), Some("toc"));
        assert_eq!(rename_paks(&dir.0, &naming(), true).unwrap(), 0);

        assert_eq!(rename_paks(&dir.0, &naming(), false).unwrap(), 2);
        assert_eq!(dir.read("a.pak").as_deref(), Some("a"));
        assert_eq!(dir.read("Group/Mod/b.PAK").as_deref(), Some("b"));
        assert_eq!(dir.read("Group/Mod/c.pak.disabled").as_deref(), Some("c"));
    }

    #[test]
    fn restoring_keeps_a_newer_pak() {
        let dir = TempDir::new("bypass-conflict");
        dir.write("a.pak", "new");
        dir.write("a.pak.llc", "old");

        assert_eq!(rename_paks(&dir.0, &naming(), false).unwrap(), 0);
        assert_eq!(dir.read("a.pak").as_deref(), Some("new"));
    }

    #[test]
    fn a_missing_mods_folder_is_fine() {
        let dir = TempDir::new("bypass-missing");
        assert_eq!(
            rename_paks(&dir.0.join("nope"), &naming(), true).unwrap(),
            0
        );
    }
}

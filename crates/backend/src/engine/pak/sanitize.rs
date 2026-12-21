use anyhow::{Result, anyhow};
use log::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

use shared::utils::read_dir_recursive;

use super::PakEngine;
use super::files::FileGroup;
use crate::classes::addons::overlay;
use crate::engine::contract::{InjectedPluginRecord, RecordChanges};

fn flagged_files(pak_dir: &Path, prefixes: &[&str]) -> Vec<(String, PathBuf)> {
    read_dir_recursive(&pak_dir.to_path_buf())
        .iter()
        .filter(|e| e.file_type().is_file())
        .map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|(name, _)| {
            let lower = name.to_lowercase();
            // debug!("Checking flag for {name}");
            prefixes.iter().any(|p| lower.starts_with(p))
        })
        .map(|(name, path)| (format!("Flagged {name}"), path))
        .collect()
}

fn remove_incompatible(win64: &Path, incompatible: &[&str]) -> Vec<(String, PathBuf)> {
    fs::read_dir(win64)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            if path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("log"))
            {
                return None;
            }

            let name = e.file_name().to_string_lossy().to_lowercase();
            incompatible
                .iter()
                .any(|frag| name.contains(frag))
                .then(|| {
                    (
                        format!("Incompatible {}", e.file_name().to_string_lossy()),
                        path,
                    )
                })
        })
        .collect()
}

fn matches_wrapper(path: &Path, wrapper: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    let same = match (fs::read(path), fs::read(wrapper)) {
        (Ok(placed), Ok(ours)) => placed == ours,
        (Err(e), _) | (_, Err(e)) => {
            warn!(
                "Could not compare {} with {}: {e}",
                path.display(),
                wrapper.display()
            );
            false
        }
    };
    if !same {
        info!(
            "Aurora won't touch {}, it doesn't seem to be Aurora's proxy.",
            path.display()
        );
    }
    same
}

fn removed_records(injected: &[InjectedPluginRecord]) -> RecordChanges {
    let mut changes = RecordChanges::default();
    let mut kept = 0;
    for record in injected {
        if record.path.exists() {
            kept += 1;
        } else {
            changes.remove(record.clone());
        }
    }

    if kept > 0 {
        warn!("{kept} injected plugin(s) could not be removed, keeping them tracked");
    }
    changes
}

impl PakEngine {
    pub fn sanitize_files(
        &self,
        stop_processes: bool,
        injected: &[InjectedPluginRecord],
    ) -> (Result<()>, RecordChanges) {
        info!("Starting system sanitization");
        if stop_processes {
            trace!("Killing processes");
            if let Err(e) = self.kill_game_processes() {
                return (Err(e), RecordChanges::default());
            }
        }

        let injected_paths: Vec<PathBuf> = injected.iter().map(|r| r.path.clone()).collect();
        overlay::persist_settings(
            self.overlay_addons(),
            self.payload.addons(),
            &self.overlay_destination(),
            &injected_paths,
            &self.loader_names(),
        );

        let tracked = &injected_paths;
        let mut failures: Vec<String> = Vec::new();
        let mut targets: Vec<(String, PathBuf)> = self
            .managed_files()
            .into_iter()
            .filter(|f| !matches!(f.group, FileGroup::OverlayAddon | FileGroup::LoaderDll))
            .map(|f| (f.label, f.destination))
            .chain([(
                "Everlight signature".to_string(),
                self.signature_destination(),
            )])
            .chain(
                self.owned_dir_paths()
                    .into_iter()
                    .map(|dir| ("Engine folder".to_string(), dir)),
            )
            .chain(self.lua.iter().flat_map(|lua| {
                lua.deploy
                    .iter()
                    .map(|deploy| (deploy.label.to_string(), deploy.destination.clone()))
            }))
            .chain(
                self.pak
                    .loaders()
                    .iter()
                    .flat_map(|loader| {
                        let wrapper = self.payload.wrappers().join(loader.dll);
                        self.loader_targets(loader.dll)
                            .into_iter()
                            .filter(move |(_, path)| {
                                !tracked.contains(path) && matches_wrapper(path, &wrapper)
                            })
                    }),
            )
            .chain(
                injected
                    .iter()
                    .map(|r| ("Injected plugin".to_string(), r.path.clone())),
            )
            .chain(remove_incompatible(
                &self.layout.binaries,
                self.pak.incompatible_files(),
            ))
            .chain(flagged_files(&self.layout.paks, self.pak.flagged_paks()))
            .collect();
        targets.sort_by(|a, b| a.1.cmp(&b.1));
        targets.dedup_by(|a, b| a.1 == b.1);
        let owned = self.owned_dir_paths();
        targets.retain(|(_, path)| !owned.iter().any(|dir| path != dir && path.starts_with(dir)));

        let handles: Vec<_> = targets
            .into_iter()
            .map(|(label, path)| {
                thread::spawn(move || Self::remove_target(&label, &path).map_err(|e| e.to_string()))
            })
            .collect();

        for handle in handles {
            match handle.join() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => failures.push(e),
                Err(panic) => {
                    error!("Sanitize worker thread panicked: {panic:?}");
                    failures.push(format!("worker thread panicked: {panic:?}"));
                }
            }
        }

        let records = removed_records(injected);

        if !failures.is_empty() {
            return (
                Err(anyhow!(
                    "Sanitization failed for {} target(s): {}",
                    failures.len(),
                    failures.join("; ")
                )),
                records,
            );
        }

        (Ok(()), records)
    }

    fn remove_target(label: &str, path: &Path) -> Result<()> {
        if !path.exists() {
            return Ok(());
        }

        for attempt in 1..=5 {
            match Self::try_remove(path) {
                Ok(()) => {
                    info!("Removed {label} ({})", path.display());
                    return Ok(());
                }
                Err(e) => {
                    if attempt < 5 {
                        warn!(
                            "Failed to remove {} (attempt {attempt}/5): {e}. Retrying in {}s...",
                            path.display(),
                            Duration::from_secs(1).as_secs()
                        );
                        thread::sleep(Duration::from_secs(1));
                    } else {
                        error!(
                            "Failed to remove {} after 5 attempts, giving up: {e}",
                            path.display()
                        );
                        let holders = super::locks::holders(path);
                        if !holders.is_empty() {
                            error!("{} is held by: {}", path.display(), holders.join(", "));
                        }
                        return Err(anyhow!("{label} ({}): {e}", path.display()));
                    }
                }
            }
        }

        Ok(())
    }

    fn try_remove(path: &Path) -> std::io::Result<()> {
        if path.is_file() {
            let metadata = fs::metadata(path)?;
            let mut perms = metadata.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            perms.set_readonly(false);
            fs::set_permissions(path, perms)?;

            fs::remove_file(path)
        } else if path.is_dir() || path.is_symlink() {
            fs::remove_dir_all(path)
        } else {
            Ok(())
        }
    }
}
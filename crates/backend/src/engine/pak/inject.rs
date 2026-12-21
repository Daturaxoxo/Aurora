use super::PakEngine;
use super::files::{FileGroup, ManagedFile, group_by_addon};
use crate::classes::validate::ensure_dir;
use crate::engine::contract::{InjectedPluginRecord, LaunchInput, ModuleSelection, RecordChanges};
use crate::engine::lua::LuaManager;
use anyhow::{Context, Result, anyhow};
use log::*;

use shared::classes::games::pak::Activation;
use std::fs;
use std::path::Path;

impl PakEngine {
    pub fn inject(&mut self, request: &LaunchInput, records: &mut RecordChanges) -> Result<()> {
        info!("Injecting into {}...", self.game.descriptor().display_name);
        info!("Game path:  {}", self.game_path.display());
        info!("Payload:    {}", self.payload.root().display());
        info!("Mods path:  {}", self.layout.mods.display());
        info!("Distribution: {}", self.installation.distribution());

        self.deployment = request.deployment.clone();
        self.repair_addon_components();

        let files = self.managed_files();
        Self::check_required(&files)?;

        let (cleaned, removed) = self.cleanup(&request.injected_plugins);
        records.extend(removed);
        cleaned?;
        self.set_mods_bypassed(false)?;

        self.report_skipped_components();
        Self::copy_non_addon_files(&files, records)?;
        super::everlight::install_signature(&self.signature_destination(), self.pak.signature())?;
        self.copy_pak_addons(&files)?;
        self.copy_overlay_addons(&files, records);

        if let Some(lua) = self.lua.as_ref().filter(|lua| lua.installed()) {
            info!(
                "UE4SS Lua runtime detected in {}, copying into the game",
                lua.runtime.display()
            );
            LuaManager::setup(lua)?;
        }

        self.copy_custom_files(&request.deployment.modules, records)?;

        self.launch_game(request)
    }

    pub fn launch_clean(
        &mut self,
        request: &LaunchInput,
        records: &mut RecordChanges,
    ) -> Result<()> {
        info!(
            "Launching {} without mods, nothing will be injected",
            self.game.descriptor().display_name
        );
        self.deployment = request.deployment.clone();

        let (cleaned, removed) = self.cleanup(&request.injected_plugins);
        records.extend(removed);
        cleaned?;
        self.set_mods_bypassed(true)?;

        self.launch_game(request)
    }

    fn check_required(files: &[ManagedFile]) -> Result<()> {
        for f in files.iter().filter(|f| f.required) {
            if !f.source.exists() {
                error!(
                    "Missing required Bin file, the following file is required for Aurora to function properly and could not be restored: {}",
                    f.source.display()
                );
                return Err(anyhow!("Missing required Bin file"));
            }
        }
        Ok(())
    }

    fn report_skipped_components(&self) {
        for component in self.applicable_components() {
            let name = component.file_name();
            match component.activation {
                Activation::ChecksumGuard if self.settings.ignore_checksum => {
                    info!("'Ignore Checksum Matching' is enabled, skipping {name}");
                }
                Activation::Optional | Activation::ChecksumGuard
                    if !self.component_source(component).exists() =>
                {
                    warn!(
                        "{name} is missing from {}, launching without it",
                        self.payload.root().display()
                    );
                }
                Activation::Addon(key)
                    if self.addon_active(key) && !self.component_source(component).exists() =>
                {
                    debug!("Addon '{key}' is enabled but {name} is not installed; skipping.");
                }
                _ => {}
            }
        }
    }

    fn copy_non_addon_files(files: &[ManagedFile], records: &mut RecordChanges) -> Result<()> {
        let to_copy: Vec<&ManagedFile> = files
            .iter()
            .filter(|f| {
                f.enabled && !matches!(f.group, FileGroup::PakAddon | FileGroup::OverlayAddon)
            })
            .collect();

        for f in &to_copy {
            if let Some(parent) = f.destination.parent() {
                ensure_dir(&parent.to_path_buf())?;
            }
        }

        info!("Copying {} file(s) to game directories...", to_copy.len());

        to_copy.into_iter().try_for_each(|f| -> Result<()> {
            fs::copy(&f.source, &f.destination).map_err(|e| {
                error!(
                    "Failed to copy {} to {}: {e}",
                    f.source.display(),
                    f.destination.display()
                );
                e
            })?;
            trace!(
                "Copied {} to {}",
                f.source.display(),
                f.destination.display()
            );
            if matches!(f.group, FileGroup::Component | FileGroup::LoaderDll) {
                records.add(InjectedPluginRecord {
                    path: f.destination.clone(),
                });
            }
            Ok(())
        })
    }

    fn copy_pak_addons(&mut self, files: &[ManagedFile]) -> Result<()> {
        let mut warnings = vec![];

        for (addon, entries) in group_by_addon(files) {
            let enabled = entries.first().is_some_and(|f| f.enabled);
            if !enabled {
                continue;
            }

            let missing: Vec<&str> = entries
                .iter()
                .filter(|f| !f.source.exists())
                .map(|f| f.label.as_str())
                .collect();
            let is_io_store = |label: &str| {
                Path::new(label).extension().is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("ucas") || ext.eq_ignore_ascii_case("utoc")
                })
            };
            let pak_only = missing.len() == 2
                && entries.len() == 3
                && missing.iter().all(|label| is_io_store(label));

            if !missing.is_empty() && !pak_only {
                let source = entries
                    .first()
                    .with_context(|| "Failed to get first pak addon")?
                    .source
                    .display();

                if missing.len() == entries.len() {
                    debug!("PAK Addon '{addon}' is enabled but not installed ({source}), skipping");
                    continue;
                }

                let msg = format!(
                    "PAK Addon '{addon}'. Path: {source}. Missing required files: {}",
                    missing.join(", ")
                );
                error!("{msg}");
                warnings.push(msg);
                continue;
            }

            for f in entries.iter().filter(|f| f.source.exists()) {
                fs::copy(&f.source, &f.destination)?;
            }
            info!("PAK Addon '{addon}': copied successfully");
        }

        self.last_addon_warnings = warnings;
        Ok(())
    }

    fn copy_overlay_addons(&mut self, files: &[ManagedFile], records: &mut RecordChanges) {
        let mut copied = Vec::new();

        for f in files
            .iter()
            .filter(|f| f.group == FileGroup::OverlayAddon && f.enabled)
        {
            if !f.source.exists() {
                continue;
            }

            if f.destination.exists() {
                let msg = format!(
                    "Overlay addon '{}': '{}' already exists in the game folder, leaving it untouched",
                    f.addon.as_deref().unwrap_or_default(),
                    f.label
                );
                warn!("{msg}");
                self.last_addon_warnings.push(msg);
                continue;
            }

            let parent = f.destination.parent().map(fs::create_dir_all);
            let result = if let Some(Err(e)) = parent {
                Err(e.into())
            } else if f.source.is_dir() {
                crate::engine::lua::copy_dir_all(&f.source, &f.destination)
            } else {
                fs::copy(&f.source, &f.destination)
                    .map(|_| ())
                    .map_err(Into::into)
            };

            if f.destination.exists() {
                copied.push(f.destination.clone());
            }

            match result {
                Ok(()) => trace!(
                    "Overlay addon: copied {} to {}",
                    f.source.display(),
                    f.destination.display()
                ),
                Err(e) => {
                    let msg = format!(
                        "Overlay addon '{}': could not copy '{}': {e}",
                        f.addon.as_deref().unwrap_or_default(),
                        f.label
                    );
                    error!("{msg}");
                    self.last_addon_warnings.push(msg);
                }
            }
        }

        if !copied.is_empty() {
            info!(
                "Copied {} overlay addon file(s) to {}",
                copied.len(),
                self.overlay_destination().display()
            );
            for path in copied {
                records.add(InjectedPluginRecord { path });
            }
        }
    }

    fn copy_custom_files(
        &self,
        modules: &[ModuleSelection],
        records: &mut RecordChanges,
    ) -> Result<()> {
        let target = self.modules_destination();
        let mut enabled = modules
            .iter()
            .filter(|m| m.enabled)
            .map(|m| &m.path)
            .peekable();
        if enabled.peek().is_some() {
            fs::create_dir_all(&target)
                .with_context(|| format!("Failed to create {}", target.display()))?;
        }
        for file in enabled {
            info!(
                "Copying custom file {} to {}",
                file.display(),
                target.display()
            );
            let file_name = file
                .file_name()
                .ok_or_else(|| anyhow!("Failed to get file name"))?;
            let destination = target.join(file_name);
            if let Err(e) = fs::copy(file, &destination) {
                error!("Failed to copy custom file {}: {e}", file.display());
                return Err(anyhow!(
                    "Failed to copy custom file {}: {e}",
                    file.display()
                ));
            }
            records.add(InjectedPluginRecord { path: destination });
        }
        Ok(())
    }

    fn launch_game(&self, request: &LaunchInput) -> Result<()> {
        #[cfg(target_os = "linux")]
        use crate::classes::linux;
        #[cfg(target_os = "linux")]
        use shared::classes::games::launch::CompatRequirement;

        let plan = &request.plan;
        let game_name = self.game.descriptor().display_name;

        if let Some(uri) = &plan.uri {
            info!("Launching {game_name} via {uri}");
            #[cfg(target_os = "linux")]
            match &plan.compatibility {
                Some(CompatRequirement::EpicLauncher { app }) => {
                    linux::prepare_epic_prefix(app, &plan.dll_overrides);
                }
                Some(CompatRequirement::HeroicLauncher { app }) => {
                    linux::prepare_heroic_prefix(app, &plan.dll_overrides);
                }
                _ => {}
            }
            return open_uri(uri).map_err(|e| anyhow!("Failed to launch {game_name}: {e}"));
        }

        info!("Launching {game_name}: {}", plan.executable.display());
        debug!("Launch arguments: {:?}", plan.arguments);

        #[cfg(target_os = "linux")]
        {
            let descriptor = self.game.descriptor();
            crate::classes::linux::launch_via_proton(request, descriptor)?;
            Ok(())
        }

        #[cfg(not(target_os = "linux"))]
        {
            std::process::Command::new(&plan.executable)
                .args(&plan.arguments)
                .current_dir(&plan.working_directory)
                .envs(plan.environment.iter().map(|(k, v)| (k, v)))
                .spawn()
                .map_err(|e| anyhow!("Failed to launch {game_name}: {e}"))?;
            Ok(())
        }
    }
}

#[cfg(target_os = "windows")]
fn open_uri(uri: &str) -> Result<()> {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let wide = |text: &str| -> Vec<u16> { text.encode_utf16().chain(std::iter::once(0)).collect() };
    let operation = wide("open");
    let file = wide(uri);
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            file.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;

    if result <= 32 {
        return Err(anyhow!("the shell could not open {uri} (code {result})"));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn open_uri(uri: &str) -> Result<()> {
    crate::classes::linux::open_uri(uri)
}

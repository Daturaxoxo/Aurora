#[cfg(target_os = "linux")]
use crate::runtime::GameContext;
use crate::runtime::{self, Operation};
use anyhow::{Result, anyhow};
use backend::engine::contract::{
    AddonSelection, CommandTag, DeploymentSelection, EngineInput, EngineSettings,
    InjectedPluginRecord, LaunchInput, ModuleSelection, Readiness, RecordChanges, SanitizeInput,
    ValidateInput,
};
use backend::handler::EngineCommand;
use log::*;
use serde_json::Value;
#[cfg(target_os = "linux")]
use shared::classes::games::launch::{CompatRequirement, EpicFrontend};
use shared::classes::games::{
    Game, InstallationFacts,
    capabilities::AddonSupport,
    launch::{LaunchPlatform, LaunchRequest, StartMethodDescriptor, select_start_method},
    payload::{PayloadResolutionMode, PayloadRoots, ResolvedPayloadLayout, resolve_payload},
};
use shared::config::{self, GameProfile, ProfileKey, ProfilePatch};
use shared::utils;
use std::path::PathBuf;
pub fn session_active() -> bool {
    runtime::get().is_ok_and(runtime::GameRuntime::session_active)
}

#[cfg(not(target_os = "linux"))]
pub fn launch(with_mods: bool) -> Result<()> {
    start(with_mods)
}

#[cfg(target_os = "linux")]
pub fn launch(with_mods: bool) -> Result<()> {
    start(with_mods, epic_frontend().unwrap_or(EpicFrontend::Epic))
}

#[cfg(target_os = "linux")]
pub fn launch_via(with_mods: bool, frontend: EpicFrontend) -> Result<()> {
    start(with_mods, frontend)
}

fn start(with_mods: bool, #[cfg(target_os = "linux")] frontend: EpicFrontend) -> Result<()> {
    let runtime = runtime::get()?;
    let guard = runtime.try_begin_session()?;
    let context = guard.context();
    let game = context.game();
    let installation = context
        .installation()
        .filter(|_| context.readiness() == Readiness::Ready)
        .ok_or_else(|| anyhow!("Engine not initialized, set a valid game path in settings"))?;
    let name = game.descriptor().display_name;
    let launcher = game
        .launcher()
        .ok_or_else(|| anyhow!("{name} cannot be launched"))?;

    let profile = config::read_profile(context.id())?;
    let (_, start_method) =
        selected_start_method(game, &profile.value(ProfileKey::StartMethod, game))
            .ok_or_else(|| anyhow!("{name} has no start methods"))?;
    info!("Start method: {}", start_method.id);
    let plan = launcher
        .launch_plan(&LaunchRequest {
            installation,
            start_method: start_method.id,
            platform: LaunchPlatform::host(),
        })
        .map_err(|e| anyhow!("Cannot launch {name}: {e}"))?;
    #[cfg(target_os = "linux")]
    let plan = {
        let mut plan = plan;
        if frontend == EpicFrontend::Heroic
            && let Some(uri) = launcher.heroic_uri(installation)
        {
            info!("Launching {name} through the Heroic Games Launcher");
            plan.uri = Some(uri);
            plan.compatibility = match plan.compatibility.take() {
                Some(CompatRequirement::EpicLauncher { app }) => {
                    Some(CompatRequirement::HeroicLauncher { app })
                }
                other => other,
            };
        }
        plan
    };

    let input = LaunchInput {
        tag: context.tag(),
        plan,
        with_mods,
        deployment: deployment(game, &profile),
        injected_plugins: records(&profile),
        proton_args: text(&profile, game, ProfileKey::ProtonArgs),
        proton_version: text(&profile, game, ProfileKey::ProtonVersion),
        proton_custom_path: text(&profile, game, ProfileKey::ProtonCustomPath),
    };
    runtime.submit(Operation::Launch, guard, EngineCommand::Launch(input))
}

#[cfg(target_os = "linux")]
fn heroic_available() -> bool {
    runtime::get()
        .ok()
        .and_then(|r| r.snapshot().context)
        .is_some_and(|context| heroic_available_for(&context))
}

#[cfg(target_os = "linux")]
pub fn heroic_available_for(context: &GameContext) -> bool {
    let supported = context
        .installation()
        .zip(context.game().launcher())
        .is_some_and(|(installation, launcher)| launcher.heroic_uri(installation).is_some());
    supported && backend::classes::heroic::is_installed()
}

#[cfg(target_os = "linux")]
pub fn epic_frontend() -> Option<EpicFrontend> {
    if !heroic_available() {
        return Some(EpicFrontend::Epic);
    }
    let context = runtime::get().ok()?.snapshot().context?;
    let saved = config::read_profile(context.id())
        .map(|profile| profile.value(ProfileKey::LinuxEpicLauncher, context.game()))
        .unwrap_or_default();
    saved.as_str().and_then(EpicFrontend::parse)
}

pub fn missing_launcher() -> Option<(&'static dyn Game, &'static str)> {
    let context = runtime::get().ok()?.snapshot().context?;
    let game = context.game();
    let file = game.launcher()?.missing_launcher(context.installation()?)?;
    Some((game, file))
}

pub fn validate() -> Result<()> {
    let runtime = runtime::get()?;
    let guard = runtime.try_begin_mutation()?;
    let profile = config::read_profile(guard.context().id())?;
    let input = ValidateInput {
        tag: guard.context().tag(),
        deployment: deployment(guard.context().game(), &profile),
    };
    runtime.submit(Operation::Validate, guard, EngineCommand::Validate(input))
}

pub fn sanitize() -> Result<()> {
    let runtime = runtime::get()?;
    let guard = runtime.try_begin_mutation()?;
    let profile = config::read_profile(guard.context().id())?;
    let input = SanitizeInput {
        tag: guard.context().tag(),
        stop_processes: true,
        injected_plugins: records(&profile),
    };
    runtime.submit(Operation::Sanitize, guard, EngineCommand::Sanitize(input))
}

pub fn kill() -> Result<()> {
    let runtime = runtime::get()?;
    let guard = runtime.try_begin_mutation()?;
    let tag = guard.context().tag();
    runtime.submit(Operation::Kill, guard, EngineCommand::KillProcesses(tag))
}

pub fn engine_input(
    game: &dyn Game,
    tag: CommandTag,
    installation: Option<InstallationFacts>,
    payload: Option<ResolvedPayloadLayout>,
) -> Result<EngineInput> {
    let profile = config::read_profile(&tag.game_id)?;
    Ok(EngineInput {
        injected_plugins: records(&profile),
        tag,
        installation,
        settings: settings(&profile, game),
        payload,
        deployment: deployment(game, &profile),
    })
}

pub fn persist_records(tag: &CommandTag, changes: &RecordChanges) {
    let result = config::read_profile(&tag.game_id).and_then(|profile| {
        let records = changes.apply(&parse_records(profile.get(ProfileKey::InjectedPlugins)));
        let paths: Vec<String> = records
            .iter()
            .map(|r| r.path.to_string_lossy().into_owned())
            .collect();
        trace!("Recording {} injected plugin(s) for {tag}", paths.len());
        config::update_profile(
            &tag.game_id,
            &ProfilePatch::new().set(ProfileKey::InjectedPlugins, paths),
        )
    });
    if let Err(e) = result {
        error!("Could not save the injected plugins for {tag}: {e}");
    }
}

fn parse_records(value: Option<&Value>) -> Vec<InjectedPluginRecord> {
    value.and_then(Value::as_array).map_or_default(|list| {
        list.iter()
            .filter_map(Value::as_str)
            .map(|p| InjectedPluginRecord { path: p.into() })
            .collect()
    })
}

fn records(profile: &GameProfile) -> Vec<InjectedPluginRecord> {
    parse_records(profile.get(ProfileKey::InjectedPlugins))
}

pub fn selected_start_method(
    game: &dyn Game,
    raw: &Value,
) -> Option<(usize, StartMethodDescriptor)> {
    let methods = game.launcher()?.start_methods();
    select_start_method(methods, raw, &game.profile_default(ProfileKey::StartMethod))
}

pub fn start_method(game: &dyn Game) -> Option<StartMethodDescriptor> {
    let raw = config::read_profile(&game.descriptor().id).map_or_else(
        |_| game.profile_default(ProfileKey::StartMethod),
        |p| p.value(ProfileKey::StartMethod, game),
    );
    selected_start_method(game, &raw).map(|(_, method)| method)
}

fn text(profile: &GameProfile, game: &dyn Game, key: ProfileKey) -> String {
    profile
        .value(key, game)
        .as_str()
        .unwrap_or_default()
        .to_string()
}

fn engine_method_index(game: &dyn Game, raw: &Value) -> Option<i64> {
    let index = raw
        .as_i64()
        .or_else(|| raw.as_str().and_then(|s| s.trim().parse().ok()))?;
    let loaders = game.pak().map_or(0, |pak| pak.loaders().len());
    usize::try_from(index)
        .is_ok_and(|i| i < loaders)
        .then_some(index)
}

pub fn selected_engine_method(game: &dyn Game, raw: &Value) -> i64 {
    engine_method_index(game, raw).unwrap_or_else(|| {
        if !raw.is_null() {
            warn!(
                "{} has no engine method {raw}, using the default one",
                game.descriptor().id
            );
        }
        engine_method_index(game, &game.profile_default(ProfileKey::EngineMethod)).unwrap_or(0)
    })
}

fn settings(profile: &GameProfile, game: &dyn Game) -> EngineSettings {
    EngineSettings {
        engine_method: selected_engine_method(game, &profile.value(ProfileKey::EngineMethod, game)),
        ignore_checksum: profile
            .value(ProfileKey::IgnoreChecksum, game)
            .as_bool()
            .unwrap_or(false),
    }
}

fn deployment(game: &dyn Game, profile: &GameProfile) -> DeploymentSelection {
    let addons = game
        .addons()
        .map_or_default(AddonSupport::shipped_addons)
        .iter()
        .map(|addon| AddonSelection {
            config_key: addon.config_key.to_string(),
            enabled: ProfileKey::from_key(addon.config_key)
                .and_then(|key| profile.get(key))
                .and_then(Value::as_bool)
                .unwrap_or(false),
        })
        .collect();

    let enabled = profile
        .value(ProfileKey::CustomAddonsToggled, game)
        .as_bool()
        .unwrap_or(false);
    let selected: Vec<PathBuf> = profile
        .value(ProfileKey::CustomAddons, game)
        .as_array()
        .map_or_default(|list| {
            list.iter()
                .filter_map(Value::as_str)
                .map(PathBuf::from)
                .collect()
        });
    let modules = game
        .modules()
        .map_or_default(|support| support.validate_selection(&selected))
        .into_iter()
        .map(|path| ModuleSelection { path, enabled })
        .collect();

    DeploymentSelection { addons, modules }
}

pub fn payload(game: &dyn Game) -> Result<Option<ResolvedPayloadLayout>> {
    if game.descriptor().engine.is_none() {
        return Ok(None);
    }
    let bin = utils::get_bin_path().ok_or_else(|| anyhow!("Could not resolve bin path"))?;
    let roots = PayloadRoots::new(bin);
    let resolve = || resolve_payload(game, &roots, payload_mode(game));
    let resolved = resolve();

    #[cfg(target_os = "windows")]
    let resolved = resolved.or_else(|e| {
        repair_payload(game, &e);
        resolve()
    });
    resolved.map(Some)
}

#[cfg(target_os = "windows")]
fn repair_payload(game: &dyn Game, cause: &anyhow::Error) {
    let d = game.descriptor();
    warn!("Repairing the {} files before using them: {cause:#}", d.id);
    match shared::repair::restore_missing_payload(&d.payload_dir.to_string()) {
        Ok(report) => info!(
            "Restored {} {} file(s), {} failed",
            report.restored.len(),
            d.id,
            report.failed.len()
        ),
        Err(e) => warn!("Could not repair the {} files: {e:#}", d.id),
    }
}

#[cfg(target_os = "linux")]
fn payload_mode(game: &dyn Game) -> PayloadResolutionMode {
    let failed = shared::appimage::report()
        .is_some_and(|report| report.target_failed(&game.descriptor().id));
    if failed {
        PayloadResolutionMode::LegacyFlatOnly
    } else {
        PayloadResolutionMode::TargetOnly
    }
}

#[cfg(not(target_os = "linux"))]
const fn payload_mode(_game: &dyn Game) -> PayloadResolutionMode {
    PayloadResolutionMode::TargetOnly
}

/*
A lot of the code below is licensed under the MIT License, as it's originally
from https://github.com/trumank/retoc.
Copyright belongs to:
Copyright (c) 2025 Truman Kilen and Archengius
*/

use std::{
    fs::File,
    io::{BufWriter, Cursor},
    path::{Path, PathBuf},
    str::FromStr as _,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use anyhow::{Context as _, Result};
use log::*;
use rayon::iter::{IntoParallelRefIterator as _, ParallelIterator as _};
use retoc::{
    AesKey, Config, EIoChunkType, EIoStoreTocVersion, FGuid, FIoChunkId, FSFileWriter,
    FileWriterTrait, ParallelPakWriter, UEPath,
    asset_conversion::{self, FZenPackageContext},
    build_verse_cell_store,
    iostore::{self, IoStoreTrait, PackageInfo},
    shader_library::{
        get_shader_asset_info_filename_from_library_filename, rebuild_shader_library_from_io_store,
    },
    version::EngineVersion,
};

#[derive(Copy, Clone)]
pub struct PakSettings {
    pub convert_assets: bool,
    pub convert_shaders: bool,
    pub convert_script_objects: bool,
    pub compress_shaders: bool,
}

pub fn convert_to_legacy(
    file_path: PathBuf,
    filter: Vec<String>,
    output: PathBuf,
    settings: PakSettings,
    aes_key: Option<String>,
) -> Result<()> {
    // TODO(IMPORTANT): Change this depending on the game
    let version = EngineVersion::UE5_6;
    let mut config = Config {
        ..Default::default()
    };
    if let Some(aes) = aes_key {
        config
            .aes_keys
            .insert(FGuid::default(), AesKey::from_str(&aes)?);
    }
    let config = Arc::new(config);

    if file_path.extension() == Some(std::ffi::OsStr::new("pak")) {
        let mut file = BufWriter::new(File::create(&output)?);
        let mut pak = repak::PakBuilder::new()
            .compression([repak::Compression::Oodle])
            .writer(
                &mut file,
                repak::Version::V11, // TODO V11 is compatible with most IO store versions but will need to be changed for <= 4.26
                "../../../".to_string(),
                None,
            );

        // some stack space to store action result
        let mut result = None;
        let result_ref = &mut result;
        rayon::in_place_scope(|scope| -> Result<()> {
            let (tx, rx) = std::sync::mpsc::sync_channel(0);

            let writer = ParallelPakWriter {
                entry_builder: pak.entry_builder(),
                tx,
            };

            scope.spawn(move |_| {
                *result_ref = Some(to_legacy_inner(
                    file_path, filter, output, version, &writer, settings, config,
                ));
            });

            for (path, entry) in rx {
                pak.write_entry(path, entry)?;
            }
            Ok(())
        })?;
        result.unwrap()?; // unwrap action result and return error if occured

        pak.write_index()?;
    } else {
        let file_writer = FSFileWriter::new(&output);
        to_legacy_inner(
            file_path,
            filter,
            output,
            version,
            &file_writer,
            settings,
            config,
        )?;
    }

    Ok(())
}

fn to_legacy_inner(
    input: PathBuf,
    filter: Vec<String>,
    output: PathBuf,
    version: EngineVersion,
    file_writer: &dyn FileWriterTrait,
    settings: PakSettings,
    config: Arc<Config>,
) -> Result<()> {
    let iostore = iostore::open(input, config.clone())?;
    if settings.convert_assets {
        to_legacy_assets(&filter, &output, version, file_writer, &*iostore)?;
    }
    if settings.convert_shaders {
        to_legacy_shaders(filter, &output, settings, file_writer, &*iostore)?;
    }
    if settings.convert_script_objects
        && iostore.container_file_version().is_some()
        && iostore.container_file_version().unwrap() > EIoStoreTocVersion::PerfectHash
    {
        let script_objects = iostore.load_script_objects()?;
        let mut script_objects_buffer: Vec<u8> = Vec::new();
        script_objects.serialize_new(&mut Cursor::new(&mut script_objects_buffer))?;
        file_writer.write_file(
            String::from("scriptobjects.bin"),
            false,
            script_objects_buffer,
        )?;
    }
    Ok(())
}

fn to_legacy_assets(
    filter: &Vec<String>,
    output: &Path,
    version: EngineVersion,
    file_writer: &dyn FileWriterTrait,
    iostore: &dyn IoStoreTrait,
) -> Result<()> {
    let mut packages_to_extract = vec![];
    for package_info in iostore.packages() {
        let chunk_id =
            FIoChunkId::from_package_id(package_info.id(), 0, EIoChunkType::ExportBundleData);
        let package_path = iostore.chunk_path(chunk_id).with_context(|| {
            format!(
                "{:?} has no path name entry. Cannot extract",
                package_info.id()
            )
        })?;

        if !filter.is_empty() && filter.iter().any(|f| package_path.contains(f)) {
            continue;
        }

        packages_to_extract.push((package_info, package_path));
    }

    // Construct Verse Cell Store and populate it with intrinsics
    let script_cell_store = build_verse_cell_store(&vec![]);

    let package_file_version = version.package_file_version();
    let package_context = FZenPackageContext::create(
        iostore,
        Some(package_file_version),
        Some(script_cell_store.clone()),
    );

    let count = packages_to_extract.len();
    let failed_count = AtomicUsize::new(0);

    let process = |(package_info, package_path): &(PackageInfo, String)| -> Result<()> {
        trace!("{package_path}");

        let path = package_path
            .strip_prefix("../../../")
            .with_context(|| format!("failed to strip mount prefix from {package_path}"))?;

        let res = asset_conversion::build_legacy(
            &package_context,
            package_info.id(),
            UEPath::new(&path),
            file_writer,
        )
        .with_context(|| format!("Failed to convert {}", package_path.clone()));
        if let Err(err) = res {
            info!("{err:#}");
            failed_count.fetch_add(1, Ordering::SeqCst);
        }
        Ok(())
    };

    packages_to_extract.par_iter().try_for_each(process)?;

    let failed_count = failed_count.load(Ordering::SeqCst);
    info!(
        "Extracted {} ({failed_count} failed) legacy assets to {}",
        count - failed_count,
        output.display()
    );

    Ok(())
}

fn to_legacy_shaders(
    filter: Vec<String>,
    output: &Path,
    settings: PakSettings,
    file_writer: &dyn FileWriterTrait,
    iostore: &dyn IoStoreTrait,
) -> Result<()> {
    let compress_shaders = settings.compress_shaders;
    let mut libraries_extracted = 0;
    for chunk_info in iostore
        .chunks()
        .filter(|x| x.id().get_chunk_type() == EIoChunkType::ShaderCodeLibrary)
    {
        let shader_library_path = chunk_info.path().with_context(|| {
            format!(
                "Failed to retrieve pathname for shader library chunk {:?}",
                chunk_info.id()
            )
        })?;

        if !filter.is_empty() && !filter.iter().any(|f| shader_library_path.contains(f)) {
            continue;
        }
        trace!("Extracting Shader Library: {shader_library_path}");
        let path = shader_library_path
            .strip_prefix("../../../")
            .with_context(|| format!("failed to strip mount prefix from {shader_library_path}"))?;

        let shader_asset_info_path = get_shader_asset_info_filename_from_library_filename(path)?;
        let (shader_library_buffer, shader_asset_info_buffer) =
            rebuild_shader_library_from_io_store(iostore, chunk_info.id(), compress_shaders)?;
        file_writer.write_file(path.to_string(), false, shader_library_buffer)?;
        file_writer.write_file(
            shader_asset_info_path,
            compress_shaders,
            shader_asset_info_buffer,
        )?;
        libraries_extracted += 1;
    }

    info!(
        "Extracted {libraries_extracted} shader code libraries to {:?}",
        output
    );

    Ok(())
}

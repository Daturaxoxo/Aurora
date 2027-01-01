/*
A lot of the code below is licensed under the MIT License, as it's originally
from https://github.com/trumank/retoc.
Copyright belongs to:
Copyright (c) 2025 Truman Kilen and Archengius
*/

use std::{
    collections::{HashMap, HashSet},
    fs::File,
    io::{BufWriter, Cursor},
    path::{Path, PathBuf},
    str::FromStr as _,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use anyhow::{Context as _, Result};
use log::*;
use rayon::iter::{IntoParallelRefIterator as _, ParallelIterator as _};
use retoc::{
    AesKey, Config, EIoChunkType, EIoStoreTocVersion, FGuid, FIoChunkId, FIoChunkIdRaw, FPackageId,
    FSFileWriter, FileWriterTrait, ParallelPakWriter, UEPath,
    asset_conversion::{self, FZenPackageContext},
    build_verse_cell_store,
    container_header::{EIoContainerHeaderVersion, StoreEntry},
    iostore::{self, ChunkInfo, IoStoreTrait, PackageInfo},
    legacy_asset::FLegacyPackageHeader,
    pak_path_to_game_path,
    ser::{ReadExt as _, WriteExt as _},
    shader_library::{
        get_shader_asset_info_filename_from_library_filename, rebuild_shader_library_from_io_store,
    },
};

pub use retoc::version::EngineVersion;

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
    filter: &[String],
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

        if !filter.is_empty() && !filter.iter().any(|f| package_path.contains(f)) {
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
            error!("{err:#}");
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

    if failed_count > 0 {
        anyhow::bail!("{failed_count} of {count} assets failed to convert");
    }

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

pub type SharedStore = Arc<dyn IoStoreTrait>;

pub struct LayeredStore {
    layers: Vec<SharedStore>,
}

impl LayeredStore {
    pub fn new(layers: Vec<SharedStore>) -> Self {
        Self { layers }
    }

    fn find(&self, chunk_id: FIoChunkId) -> Option<&dyn IoStoreTrait> {
        self.layers
            .iter()
            .map(Arc::as_ref)
            .find(|layer| layer.has_chunk_id(chunk_id))
    }
}

impl IoStoreTrait for LayeredStore {
    fn container_name(&self) -> &str {
        "LAYERED"
    }

    fn container_file_version(&self) -> Option<EIoStoreTocVersion> {
        self.layers.iter().find_map(|l| l.container_file_version())
    }

    fn container_header_version(&self) -> Option<EIoContainerHeaderVersion> {
        self.layers
            .iter()
            .find_map(|l| l.container_header_version())
    }

    fn print_info(&self, depth: usize) {
        for layer in &self.layers {
            layer.print_info(depth);
        }
    }

    fn read(&self, chunk_id: FIoChunkId) -> Result<Vec<u8>> {
        self.find(chunk_id)
            .with_context(|| format!("{chunk_id:?} not found in any layer"))?
            .read(chunk_id)
    }

    fn read_raw(&self, chunk_id_raw: FIoChunkIdRaw) -> Result<Vec<u8>> {
        self.layers
            .iter()
            .find(|l| l.has_chunk_id_raw(chunk_id_raw))
            .with_context(|| format!("{chunk_id_raw:?} not found in any layer"))?
            .read_raw(chunk_id_raw)
    }

    fn has_chunk_id(&self, chunk_id: FIoChunkId) -> bool {
        self.find(chunk_id).is_some()
    }

    fn has_chunk_id_raw(&self, chunk_id_raw: FIoChunkIdRaw) -> bool {
        self.layers.iter().any(|l| l.has_chunk_id_raw(chunk_id_raw))
    }

    fn chunks(&self) -> Box<dyn Iterator<Item = ChunkInfo<'_>> + Send + '_> {
        let mut seen = HashSet::new();
        Box::new(self.chunks_all().filter(move |c| seen.insert(c.id())))
    }

    fn chunks_all(&self) -> Box<dyn Iterator<Item = ChunkInfo<'_>> + Send + '_> {
        Box::new(self.layers.iter().flat_map(|l| l.chunks_all()))
    }

    fn packages(&self) -> Box<dyn Iterator<Item = PackageInfo<'_>> + Send + '_> {
        let mut seen = HashSet::new();
        Box::new(self.packages_all().filter(move |p| seen.insert(p.id())))
    }

    fn packages_all(&self) -> Box<dyn Iterator<Item = PackageInfo<'_>> + Send + '_> {
        Box::new(self.layers.iter().flat_map(|l| l.packages_all()))
    }

    fn child_containers(&self) -> Box<dyn Iterator<Item = &dyn IoStoreTrait> + '_> {
        Box::new(self.layers.iter().map(Arc::as_ref))
    }

    fn chunk_path(&self, chunk_id: FIoChunkId) -> Option<String> {
        self.layers.iter().find_map(|l| l.chunk_path(chunk_id))
    }

    fn package_store_entry(&self, package_id: FPackageId) -> Option<StoreEntry> {
        self.layers
            .iter()
            .find_map(|l| l.package_store_entry(package_id))
    }

    fn lookup_package_redirect(&self, source_package_id: FPackageId) -> Option<FPackageId> {
        self.layers
            .iter()
            .find_map(|l| l.lookup_package_redirect(source_package_id))
    }
}

pub struct AesKeys {
    main: String,
    keys: HashMap<FGuid, AesKey>,
}

impl AesKeys {
    pub fn parse(text: &str) -> Result<Self> {
        let text = text.trim();
        if !text.starts_with('{') {
            return Self::new(text);
        }
        let json: serde_json::Value = serde_json::from_str(text).context("invalid AES key list")?;
        let main = json["mainKey"]
            .as_str()
            .context("the AES key list has no mainKey")?;
        let mut keys = Self::new(main)?;
        for entry in json["dynamicKeys"].as_array().into_iter().flatten() {
            let (Some(guid), Some(key)) = (entry["guid"].as_str(), entry["key"].as_str()) else {
                continue;
            };
            let key =
                AesKey::from_str(key).with_context(|| format!("invalid AES key for {guid}"))?;
            keys.keys.insert(parse_guid(guid)?, key);
        }
        Ok(keys)
    }

    fn new(main: &str) -> Result<Self> {
        let key = AesKey::from_str(main).context("invalid AES key")?;
        Ok(Self {
            main: main.to_string(),
            keys: HashMap::from([(FGuid::default(), key)]),
        })
    }

    pub fn main(&self) -> &str {
        &self.main
    }
}

fn parse_guid(text: &str) -> Result<FGuid> {
    let value = u128::from_str_radix(&text.replace('-', ""), 16)
        .with_context(|| format!("invalid key guid {text}"))?;
    let mut bytes = Vec::with_capacity(16);
    for shift in [96, 64, 32, 0] {
        bytes.extend_from_slice(&((value >> shift) as u32).to_le_bytes());
    }
    Cursor::new(bytes).de()
}

fn key_config(keys: Option<&AesKeys>) -> Arc<Config> {
    Arc::new(Config {
        aes_keys: keys.map(|k| k.keys.clone()).unwrap_or_default(),
        ..Default::default()
    })
}

pub fn open_layer(dir: &Path, keys: Option<&AesKeys>) -> Result<SharedStore> {
    iostore::open(dir, key_config(keys))
        .map(Arc::from)
        .with_context(|| format!("failed to open IoStore containers in {}", dir.display()))
}

pub fn open_containers(paths: &[PathBuf], keys: Option<&AesKeys>) -> Vec<SharedStore> {
    let config = key_config(keys);
    let mut containers: Vec<SharedStore> = paths
        .par_iter()
        .filter_map(|path| match iostore::open(path, config.clone()) {
            Ok(container) => Some(Arc::from(container)),
            Err(e) => {
                warn!("skipping {}: {e:#}", path.display());
                None
            }
        })
        .collect();
    containers.sort_by(|a, b| {
        iostore::sort_container_name(b.container_name())
            .cmp(&iostore::sort_container_name(a.container_name()))
    });
    containers
}

pub fn package_id_from_path(game_path: &str) -> u64 {
    FPackageId::from_name(game_path).0
}

pub fn package_path(store: &dyn IoStoreTrait, package_id: u64) -> Option<String> {
    let chunk =
        FIoChunkId::from_package_id(FPackageId(package_id), 0, EIoChunkType::ExportBundleData);
    if !store.has_chunk_id(chunk) {
        return None;
    }

    mount_path_to_game_path(&store.chunk_path(chunk)?)
}

#[derive(Debug, Clone)]
pub struct ZenPackageEntry {
    pub game_path: String,
    pub package_id: u64,
}

pub fn list_packages(store: &dyn IoStoreTrait) -> Vec<ZenPackageEntry> {
    packages(store).collect()
}

pub fn container_packages(store: &dyn IoStoreTrait) -> Vec<(String, Vec<ZenPackageEntry>)> {
    store
        .child_containers()
        .map(|c| (c.container_name().to_string(), list_packages(c)))
        .collect()
}

pub fn renamed_packages(store: &dyn IoStoreTrait) -> Vec<ZenPackageEntry> {
    let chunks: Vec<ChunkInfo> = store.chunks_all().collect();
    chunks
        .par_iter()
        .filter_map(package_entry)
        .filter(|p| package_id_from_path(&p.game_path) != p.package_id)
        .filter(|p| package_path(store, p.package_id).as_ref() == Some(&p.game_path))
        .collect()
}

pub fn packages(store: &dyn IoStoreTrait) -> impl Iterator<Item = ZenPackageEntry> + '_ {
    store.chunks().filter_map(|c| package_entry(&c))
}

fn package_entry(chunk: &ChunkInfo) -> Option<ZenPackageEntry> {
    if chunk.id().get_chunk_type() != EIoChunkType::ExportBundleData {
        return None;
    }
    Some(ZenPackageEntry {
        game_path: mount_path_to_game_path(&chunk.path()?)?,
        package_id: chunk.id().get_chunk_id(),
    })
}

pub fn mount_path_to_game_path(mount_path: &str) -> Option<String> {
    let relative = mount_path.strip_prefix("../../../").unwrap_or(mount_path);
    let game_path = pak_path_to_game_path(UEPath::new(relative))?;
    let stem = match game_path.rsplit_once('.') {
        Some((stem, ext)) if !ext.contains('/') => stem.to_string(),
        _ => game_path,
    };
    Some(stem)
}

#[derive(Default)]
pub struct LegacyFiles {
    pub uasset: Vec<u8>,
    pub uexp: Vec<u8>,
    pub ubulk: Option<Vec<u8>>,
    pub uptnl: Option<Vec<u8>>,
    pub mubulk: Option<Vec<u8>>,
}

#[derive(Default)]
struct MemoryWriter {
    files: Mutex<HashMap<String, Vec<u8>>>,
}

impl FileWriterTrait for MemoryWriter {
    fn write_file(&self, path: String, _allow_compress: bool, data: Vec<u8>) -> Result<()> {
        self.files
            .lock()
            .map_err(|_| anyhow::anyhow!("memory writer lock poisoned"))?
            .insert(path, data);
        Ok(())
    }
}

self_cell::self_cell!(
    struct ZenCell {
        owner: Box<dyn IoStoreTrait>,
        #[covariant]
        dependent: FZenPackageContext,
    }
);

pub struct ZenReader {
    cell: ZenCell,
}

impl ZenReader {
    pub fn new(
        store: Box<dyn IoStoreTrait>,
        version: EngineVersion,
        previous: Option<&Self>,
    ) -> Self {
        let script_cells = build_verse_cell_store(&vec![]);
        let fallback = version.package_file_version();
        let script_objects = previous
            .map(|p| p.cell.borrow_dependent().script_objects())
            .unwrap_or_default();
        let cell = ZenCell::new(store, |store| {
            FZenPackageContext::create(store.as_ref(), Some(fallback), Some(script_cells))
                .with_script_objects(script_objects)
        });
        Self { cell }
    }

    pub fn store(&self) -> &dyn IoStoreTrait {
        self.cell.borrow_owner().as_ref()
    }

    pub fn has_package(&self, package_id: u64) -> bool {
        self.store().has_chunk_id(FIoChunkId::from_package_id(
            FPackageId(package_id),
            0,
            EIoChunkType::ExportBundleData,
        ))
    }

    pub fn read_legacy(&self, package_id: u64, game_path: &str) -> Result<LegacyFiles> {
        let writer = MemoryWriter::default();
        let out_path = format!("{}.uasset", game_path.trim_start_matches('/'));
        asset_conversion::build_legacy(
            self.cell.borrow_dependent(),
            FPackageId(package_id),
            UEPath::new(&out_path),
            &writer,
        )
        .with_context(|| format!("failed to convert zen package {game_path}"))?;
        let mut files = writer
            .files
            .into_inner()
            .map_err(|_| anyhow::anyhow!("memory writer lock poisoned"))?;
        let stem = out_path.trim_end_matches(".uasset");
        let mut take = |ext: &str| files.remove(&format!("{stem}.{ext}"));
        Ok(LegacyFiles {
            uasset: take("uasset").context("converter produced no .uasset")?,
            uexp: take("uexp").context("converter produced no .uexp")?,
            ubulk: take("ubulk"),
            uptnl: take("uptnl"),
            mubulk: take("m.ubulk"),
        })
    }
}

#[derive(Debug, Clone)]
pub struct LegacyImport {
    pub class_package: String,
    pub class_name: String,
    pub outer_index: i32,
    pub object_name: String,
}

#[derive(Debug, Clone)]
pub struct LegacyExport {
    pub class_index: i32,
    pub super_index: i32,
    pub template_index: i32,
    pub outer_index: i32,
    pub object_name: String,
    pub object_flags: u32,
    pub serial_size: i64,
    pub serial_offset: i64,
}

#[derive(Debug, Clone)]
pub struct LegacyHeader {
    pub package_name: String,
    pub package_flags: u32,
    pub file_version_ue4: i32,
    pub file_version_ue5: i32,
    pub is_unversioned: bool,
    pub custom_versions: Vec<([u8; 16], i32)>,
    pub names: Vec<String>,
    pub imports: Vec<LegacyImport>,
    pub exports: Vec<LegacyExport>,
    pub total_header_size: i64,
    pub bulk_data_start_offset: i64,
    pub data_resources: Vec<LegacyDataResource>,
}

#[derive(Debug, Clone, Copy)]
pub struct LegacyDataResource {
    pub legacy_bulk_data_flags: u32,
    pub serial_offset: i64,
    pub serial_size: i64,
    pub raw_size: i64,
}

pub fn parse_legacy_header(uasset: &[u8], version: EngineVersion) -> Result<LegacyHeader> {
    let fallback = version.package_file_version();
    let header = FLegacyPackageHeader::deserialize(&mut Cursor::new(uasset), Some(fallback))
        .context("failed to parse legacy package header")?;
    let name = |n| -> Result<String> { Ok(header.name_map.get(n)?.into_owned()) };
    let imports = header
        .imports
        .iter()
        .map(|i| {
            Ok(LegacyImport {
                class_package: name(i.class_package)?,
                class_name: name(i.class_name)?,
                outer_index: i.outer_index.index,
                object_name: name(i.object_name)?,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let exports = header
        .exports
        .iter()
        .map(|e| {
            Ok(LegacyExport {
                class_index: e.class_index.index,
                super_index: e.super_index.index,
                template_index: e.template_index.index,
                outer_index: e.outer_index.index,
                object_name: name(e.object_name)?,
                object_flags: e.object_flags,
                serial_size: e.serial_size,
                serial_offset: e.serial_offset,
            })
        })
        .collect::<Result<Vec<_>>>()?;
    let versioning = &header.summary.versioning_info;
    let custom_versions = versioning
        .custom_versions
        .iter()
        .map(|cv| {
            let mut key = Vec::with_capacity(16);
            key.ser(&cv.key)?;
            let key: [u8; 16] = key
                .try_into()
                .map_err(|_| anyhow::anyhow!("custom version key is not 16 bytes"))?;
            Ok((key, cv.version))
        })
        .collect::<Result<Vec<_>>>()?;
    Ok(LegacyHeader {
        package_name: header.summary.package_name.clone(),
        package_flags: header.summary.package_flags,
        file_version_ue4: versioning.package_file_version.file_version_ue4,
        file_version_ue5: versioning.package_file_version.file_version_ue5,
        is_unversioned: versioning.is_unversioned,
        custom_versions,
        names: header.name_map.copy_raw_names(),
        imports,
        exports,
        total_header_size: i64::from(versioning.total_header_size),
        bulk_data_start_offset: header.summary.bulk_data_start_offset,
        data_resources: header
            .data_resources
            .iter()
            .map(|d| LegacyDataResource {
                legacy_bulk_data_flags: d.legacy_bulk_data_flags,
                serial_offset: d.serial_offset,
                serial_size: d.serial_size,
                raw_size: d.raw_size,
            })
            .collect(),
    })
}

pub fn decompress_oodle(input: &[u8], output: &mut [u8]) -> Result<()> {
    retoc::compression::decompress(retoc::compression::CompressionMethod::Oodle, input, output)
}

pub fn decompress_zstd(input: &[u8], output: &mut [u8]) -> Result<()> {
    retoc::compression::decompress(retoc::compression::CompressionMethod::Zstd, input, output)
}

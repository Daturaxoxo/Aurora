use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Seek;
use std::sync::{Arc, Mutex};
use std::{
    collections::BTreeMap,
    io::{Cursor, Read, SeekFrom, Write},
    marker::PhantomData,
};
use strum::FromRepr;

use crate::name_map::{EMappedNameType, read_name_batch_parts, write_name_batch_parts};
use crate::{
    FIoContainerId, FPackageId, FSHAHash, ReadExt,
    name_map::{FMappedName, FNameMap},
    ser::*,
};

#[derive(Debug, PartialEq, Serialize, Deserialize)]
pub struct FIoContainerHeader {
    pub version: EIoContainerHeaderVersion,
    pub container_id: FIoContainerId,
    packages: StoreEntries,
    optional_segment_package_ids: Vec<FPackageId>,
    optional_segment_store_entries: Vec<u8>,
    redirect_name_map: FNameMap,
    localized_packages: Vec<FIoContainerHeaderLocalizedPackage>,
    package_redirects: Vec<FIoContainerHeaderPackageRedirect>,
    soft_package_references: Option<FIoContainerHeaderSoftPackageReferences>,
    // Legacy UE4 culture map (also known as localized package map) and package redirects (without source package name information)
    legacy_culture_package_map: FCulturePackageMap,
    legacy_package_redirects: Vec<LegacyContainerHeaderPackageRedirect>,
    // HashSet for IDs of the localized packages, since they only need to be added once
    localized_source_package_ids: HashSet<FPackageId>,
    // Package redirect lookup table, from source package ID to the redirected package ID
    package_redirect_lookup: HashMap<FPackageId, FPackageId>,
}
impl Readable for FIoContainerHeader {
    fn de<S: Read>(s: &mut S) -> Result<Self> {
        Self::deserialize(s, None, &StoreEntryPool::default())
    }
}
impl FIoContainerHeader {
    pub fn deserialize<S: Read>(
        s: &mut S,
        version_override: Option<EIoContainerHeaderVersion>,
        pool: &StoreEntryPool,
    ) -> Result<Self> {
        let signature: u32 = s.de()?;
        let version: EIoContainerHeaderVersion;

        // if first 4 bytes are not MAGIC then header version must be Initial or earlier
        // if version override >= Initial, then first 4 bytes must be MAGIC, and version must be known
        let container_id = if version_override
            .is_some_and(|v| v <= EIoContainerHeaderVersion::Initial)
            || signature != Self::MAGIC
        {
            version = version_override.unwrap_or(EIoContainerHeaderVersion::Initial);
            let mut id = [0; 8];
            id[0..4].copy_from_slice(&signature.to_le_bytes());
            id[4..8].copy_from_slice(&s.de::<[u8; 4]>()?);
            FIoContainerId(u64::from_le_bytes(id))
        } else {
            version = s.de()?;
            version_override.inspect(|v| assert_eq!(*v, version));
            s.de()?
        };

        if version < EIoContainerHeaderVersion::OptionalSegmentPackages {
            let _package_count: u32 = s.de()?;
        }

        let mut new = Self::new(version, container_id);

        if version <= EIoContainerHeaderVersion::Initial {
            let names_buffer: Vec<u8> = s.de()?;
            let _name_hashes_buffer: Vec<u8> = s.de()?;
            let names = read_name_batch_parts(&names_buffer)?;

            // Create local name map for this container. This map should always be empty in legacy UE4 containers
            new.redirect_name_map = FNameMap::create_from_names(EMappedNameType::Container, names);
        }

        new.packages = StoreEntries::deserialize(s, version, pool)?;

        if version > EIoContainerHeaderVersion::Initial {
            if version >= EIoContainerHeaderVersion::OptionalSegmentPackages {
                new.optional_segment_package_ids = s.de()?;
                new.optional_segment_store_entries = s.de()?;
            }

            new.redirect_name_map = FNameMap::deserialize(s, EMappedNameType::Container)?;
            new.localized_packages = s.de()?;
            new.package_redirects = s.de()?;

            // Populate Source Package IDs of localized packages from the list we just read
            new.localized_source_package_ids = new
                .package_redirects
                .iter()
                .map(|x| x.source_package_id)
                .collect();

            // Populate package redirects lookup from the package redirect list
            new.package_redirect_lookup
                .reserve(new.package_redirects.len());
            for redirect_entry in &new.package_redirects {
                new.package_redirect_lookup.insert(
                    redirect_entry.source_package_id,
                    redirect_entry.target_package_id,
                );
            }
        } else {
            new.legacy_culture_package_map = s.de()?;
            new.legacy_package_redirects = s.de()?;

            // Populate package redirects lookup from the legacy package redirect list
            new.package_redirect_lookup
                .reserve(new.legacy_package_redirects.len());
            for redirect_entry in &new.legacy_package_redirects {
                new.package_redirect_lookup.insert(
                    redirect_entry.source_package_id,
                    redirect_entry.target_package_id,
                );
            }
        }

        if version >= EIoContainerHeaderVersion::SoftPackageReferences {
            if version >= EIoContainerHeaderVersion::SoftPackageReferencesOffset {
                let soft_package_references_serial_info: FIoContainerHeaderSerialInfo = s.de()?;
                if soft_package_references_serial_info.size > 0 {
                    let has_soft_package_references: bool = s.de()?;
                    if has_soft_package_references {
                        new.soft_package_references = Some(s.de()?);
                    }
                }
            } else {
                let has_soft_package_references: bool = s.de()?;
                if has_soft_package_references {
                    new.soft_package_references = Some(s.de()?);
                }
            }
        }

        Ok(new)
    }
    pub fn serialize<S: Write + Seek>(&self, s: &mut S) -> Result<()> {
        if self.version > EIoContainerHeaderVersion::Initial {
            s.ser(&Self::MAGIC)?;
            s.ser(&self.version)?;
        }
        s.ser(&self.container_id)?;

        if self.version < EIoContainerHeaderVersion::OptionalSegmentPackages {
            s.ser(&(self.packages.len() as u32))?;
        }

        if self.version <= EIoContainerHeaderVersion::Initial {
            // Serialize container local name map. This map is generally empty in legacy UE4 containers because there are no fields that write to it
            let (names_buffer, name_hashes_buffer) =
                write_name_batch_parts(&self.redirect_name_map.copy_raw_names())?;
            s.ser(&names_buffer)?;
            s.ser(&name_hashes_buffer)?;
        }

        self.packages.serialize(s, self.version)?;

        if self.version > EIoContainerHeaderVersion::Initial {
            if self.version >= EIoContainerHeaderVersion::OptionalSegmentPackages {
                s.ser(&self.optional_segment_package_ids)?;
                s.ser(&self.optional_segment_store_entries)?;
            }

            self.redirect_name_map.serialize(s)?;
            s.ser(&self.localized_packages)?;
            s.ser(&self.package_redirects)?;
        } else {
            s.ser(&self.legacy_culture_package_map)?;
            s.ser(&self.legacy_package_redirects)?;
        }

        if self.version >= EIoContainerHeaderVersion::SoftPackageReferences {
            if self.version >= EIoContainerHeaderVersion::SoftPackageReferencesOffset {
                let serial_info_offset = s.stream_position()?;
                let mut soft_package_references_serial_info =
                    FIoContainerHeaderSerialInfo::default();
                s.ser(&soft_package_references_serial_info)?;

                soft_package_references_serial_info.offset = s.stream_position()? as i64;
                s.ser(&self.soft_package_references.is_some())?;
                if let Some(soft_package_references) = &self.soft_package_references {
                    s.ser(soft_package_references)?;
                }
                soft_package_references_serial_info.size =
                    s.stream_position()? as i64 - soft_package_references_serial_info.offset;

                let soft_package_references_end_offset = s.stream_position()?;
                s.seek(SeekFrom::Start(serial_info_offset))?;
                s.ser(&soft_package_references_serial_info)?;
                s.seek(SeekFrom::Start(soft_package_references_end_offset))?;
            } else {
                s.ser(&self.soft_package_references.is_some())?;
                if let Some(soft_package_references) = &self.soft_package_references {
                    s.ser(soft_package_references)?;
                }
            }
        }

        Ok(())
    }
}
impl FIoContainerHeader {
    const MAGIC: u32 = 0x496f436e;

    pub fn new(version: EIoContainerHeaderVersion, container_id: FIoContainerId) -> Self {
        Self {
            version,
            container_id,
            packages: StoreEntries::default(),
            optional_segment_package_ids: vec![],
            optional_segment_store_entries: vec![],
            redirect_name_map: FNameMap::default(),
            localized_packages: vec![],
            package_redirects: vec![],
            soft_package_references: None,
            legacy_culture_package_map: FCulturePackageMap::default(),
            legacy_package_redirects: vec![],
            localized_source_package_ids: HashSet::new(),
            package_redirect_lookup: HashMap::new(),
        }
    }

    pub fn add_package(&mut self, package_id: FPackageId, store_entry: StoreEntry) {
        self.packages.insert(package_id, store_entry);
    }

    pub fn add_localized_package(
        &mut self,
        package_culture: &str,
        source_package_name: &str,
        localized_package_id: FPackageId,
    ) -> Result<()> {
        let source_package_id = FPackageId::from_name(source_package_name);

        // New style localized packages do not track the localized package IDs, they only track the list of packages that are localized. Actual Package IDs for localized packages
        // are derived in runtime from package names. So we only need to create a single entry in the localized packages for each package
        if self.version > EIoContainerHeaderVersion::Initial {
            if !self
                .localized_source_package_ids
                .contains(&source_package_id)
            {
                let source_package_mapped_name = self.redirect_name_map.store(source_package_name);

                self.localized_source_package_ids.insert(source_package_id);
                self.localized_packages
                    .push(FIoContainerHeaderLocalizedPackage {
                        source_package_id,
                        source_package_name: source_package_mapped_name,
                    });
            }
        } else {
            // Old style localized packages. They track individual packages and their localized variants for each culture
            // Key in the culture package map is the culture name, values are mappings of source package ID to localized package ID
            let culture_localized_packages = self
                .legacy_culture_package_map
                .0
                .entry(package_culture.to_string())
                .or_default();
            culture_localized_packages.push((source_package_id, localized_package_id));
        }
        Ok(())
    }

    pub fn add_package_redirect(
        &mut self,
        source_package_name: &str,
        redirect_package_id: FPackageId,
    ) -> Result<()> {
        let source_package_id = FPackageId::from_name(source_package_name);

        // New style redirects track the package name as well as it's package ID
        if self.version > EIoContainerHeaderVersion::Initial {
            let source_package_name = self.redirect_name_map.store(source_package_name);

            self.package_redirects
                .push(FIoContainerHeaderPackageRedirect {
                    source_package_id,
                    source_package_name,
                    target_package_id: redirect_package_id,
                });
            self.package_redirect_lookup
                .insert(source_package_id, redirect_package_id);
        } else {
            // Old style redirects only track bare source package ID and redirect package ID
            self.legacy_package_redirects
                .push(LegacyContainerHeaderPackageRedirect {
                    source_package_id,
                    target_package_id: redirect_package_id,
                });
            self.package_redirect_lookup
                .insert(source_package_id, redirect_package_id);
        }
        Ok(())
    }

    pub fn lookup_package_redirect(&self, source_package_id: FPackageId) -> Option<FPackageId> {
        self.package_redirect_lookup
            .get(&source_package_id)
            .cloned()
    }

    pub fn get_store_entry(&self, package_id: FPackageId) -> Option<StoreEntry> {
        self.packages.get(package_id)
    }
    pub fn package_ids(&self) -> impl Iterator<Item = FPackageId> + Send + '_ {
        self.packages.ids()
    }
}

#[derive(
    Default,
    Debug,
    Copy,
    Clone,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    FromRepr,
    clap::ValueEnum,
    Serialize,
    Deserialize,
)]
#[repr(i32)]
#[clap(rename_all = "verbatim")]
pub enum EIoContainerHeaderVersion {
    PreInitial = -1,
    Initial = 0,
    LocalizedPackages = 1,
    OptionalSegmentPackages = 2,
    NoExportInfo = 3,
    SoftPackageReferences = 4,
    #[default]
    SoftPackageReferencesOffset = 5,
}
impl Readable for EIoContainerHeaderVersion {
    fn de<S: Read>(s: &mut S) -> Result<Self> {
        let value = s.de()?;
        Self::from_repr(value)
            .with_context(|| format!("invalid EIoContainerHeaderVersion value: {value}"))
    }
}
impl Writeable for EIoContainerHeaderVersion {
    fn ser<S: Write>(&self, s: &mut S) -> Result<()> {
        s.ser(&(*self as u32))
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct FIoContainerHeaderLocalizedPackage {
    source_package_id: FPackageId,
    source_package_name: FMappedName,
}
impl Readable for FIoContainerHeaderLocalizedPackage {
    fn de<S: Read>(s: &mut S) -> Result<Self> {
        Ok(Self {
            source_package_id: s.de()?,
            source_package_name: s.de()?,
        })
    }
}
impl Writeable for FIoContainerHeaderLocalizedPackage {
    fn ser<S: Write>(&self, s: &mut S) -> Result<()> {
        s.ser(&self.source_package_id)?;
        s.ser(&self.source_package_name)?;
        Ok(())
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct FIoContainerHeaderPackageRedirect {
    source_package_id: FPackageId,
    target_package_id: FPackageId,
    source_package_name: FMappedName,
}
impl Readable for FIoContainerHeaderPackageRedirect {
    fn de<S: Read>(s: &mut S) -> Result<Self> {
        Ok(Self {
            source_package_id: s.de()?,
            target_package_id: s.de()?,
            source_package_name: s.de()?,
        })
    }
}
impl Writeable for FIoContainerHeaderPackageRedirect {
    fn ser<S: Write>(&self, s: &mut S) -> Result<()> {
        s.ser(&self.source_package_id)?;
        s.ser(&self.target_package_id)?;
        s.ser(&self.source_package_name)?;
        Ok(())
    }
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct FIoContainerHeaderSoftPackageReferences {
    package_ids: Vec<FPackageId>,
    package_indices: Vec<u8>,
}
impl Readable for FIoContainerHeaderSoftPackageReferences {
    fn de<S: Read>(s: &mut S) -> Result<Self> {
        Ok(Self {
            package_ids: s.de()?,
            package_indices: s.de()?,
        })
    }
}
impl Writeable for FIoContainerHeaderSoftPackageReferences {
    fn ser<S: Write>(&self, s: &mut S) -> Result<()> {
        s.ser(&self.package_ids)?;
        s.ser(&self.package_indices)?;
        Ok(())
    }
}

#[derive(Debug, PartialEq, Default, Serialize, Deserialize)]
struct FIoContainerHeaderSerialInfo {
    offset: i64,
    size: i64,
}
impl Readable for FIoContainerHeaderSerialInfo {
    fn de<S: Read>(s: &mut S) -> Result<Self> {
        Ok(Self {
            offset: s.de()?,
            size: s.de()?,
        })
    }
}
impl Writeable for FIoContainerHeaderSerialInfo {
    fn ser<S: Write>(&self, s: &mut S) -> Result<()> {
        s.ser(&self.offset)?;
        s.ser(&self.size)?;
        Ok(())
    }
}

// Used for UE4.27 package redirects that do not provide a source package name
#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct LegacyContainerHeaderPackageRedirect {
    source_package_id: FPackageId,
    target_package_id: FPackageId,
}
impl Readable for LegacyContainerHeaderPackageRedirect {
    fn de<S: Read>(s: &mut S) -> Result<Self> {
        Ok(Self {
            source_package_id: s.de()?,
            target_package_id: s.de()?,
        })
    }
}
impl Writeable for LegacyContainerHeaderPackageRedirect {
    fn ser<S: Write>(&self, s: &mut S) -> Result<()> {
        s.ser(&self.source_package_id)?;
        s.ser(&self.target_package_id)?;
        Ok(())
    }
}

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoreEntry {
    // version == EIoContainerHeaderVersion::NoExportInfo
    pub export_bundles_size: u64,
    pub load_order: u32,

    // version < EIoContainerHeaderVersion::NoExportInfo
    pub export_count: i32,
    pub export_bundle_count: i32,

    pub imported_packages: Vec<FPackageId>,
    pub shader_map_hashes: Vec<FSHAHash>,
}

fn store_entry_layout(version: EIoContainerHeaderVersion) -> (usize, usize) {
    match version {
        EIoContainerHeaderVersion::PreInitial => (8, 16),
        EIoContainerHeaderVersion::Initial => (24, 32),
        EIoContainerHeaderVersion::LocalizedPackages => (8, 24),
        EIoContainerHeaderVersion::OptionalSegmentPackages => (8, 24),
        EIoContainerHeaderVersion::NoExportInfo => (0, 16),
        EIoContainerHeaderVersion::SoftPackageReferences => (0, 16),
        EIoContainerHeaderVersion::SoftPackageReferencesOffset => (0, 16),
    }
}

#[derive(Default)]
pub struct StoreEntryPool(Mutex<HashMap<(usize, usize), Vec<Arc<RawStoreEntries>>>>);
impl StoreEntryPool {
    fn share(&self, raw: RawStoreEntries) -> Arc<RawStoreEntries> {
        let mut pool = self.0.lock().unwrap();
        let same_size = pool.entry((raw.ids.len(), raw.buffer.len())).or_default();
        if let Some(shared) = same_size.iter().find(|other| ***other == raw) {
            return shared.clone();
        }
        let shared = Arc::new(raw);
        same_size.push(shared.clone());
        shared
    }
}

#[derive(Debug, PartialEq)]
struct RawStoreEntries {
    version: EIoContainerHeaderVersion,
    ids: Vec<FPackageId>,
    sorted: Vec<u32>,
    buffer: Vec<u8>,
}
impl RawStoreEntries {
    fn decode(&self, index: usize) -> Result<StoreEntry> {
        let (member_offset, entry_size) = store_entry_layout(self.version);
        let offset = index * entry_size;
        let mut cur = Cursor::new(self.buffer.as_slice());
        cur.seek(SeekFrom::Start(offset as u64))?;
        let entry = FFilePackageStoreEntry::deserialize(&mut cur, self.version)?;
        let mut new = StoreEntry {
            export_bundles_size: entry.export_bundles_size,
            load_order: entry.load_order,
            export_count: entry.export_count,
            export_bundle_count: entry.export_bundle_count,
            ..Default::default()
        };
        let num = entry.imported_packages.array_num as usize;
        if num != 0 {
            let at =
                offset + member_offset + entry.imported_packages.offset_to_data_from_this as usize;
            cur.seek(SeekFrom::Start(at as u64))?;
            new.imported_packages = cur.de_ctx(num)?;
        }
        if self.version > EIoContainerHeaderVersion::Initial {
            let num = entry.shader_map_hashes.array_num as usize;
            if num != 0 {
                let at = offset
                    + member_offset
                    + entry.shader_map_hashes.offset_to_data_from_this as usize
                    + 8;
                cur.seek(SeekFrom::Start(at as u64))?;
                new.shader_map_hashes = cur.de_ctx(num)?;
            }
        }
        Ok(new)
    }
    fn find(&self, package_id: FPackageId) -> Option<usize> {
        self.sorted
            .binary_search_by(|&i| self.ids[i as usize].cmp(&package_id))
            .ok()
            .map(|pos| self.sorted[pos] as usize)
    }
}

#[derive(Debug, Default)]
struct StoreEntries {
    decoded: BTreeMap<FPackageId, StoreEntry>,
    raw: Option<Arc<RawStoreEntries>>,
}
impl PartialEq for StoreEntries {
    fn eq(&self, other: &Self) -> bool {
        self.all() == other.all()
    }
}
impl Serialize for StoreEntries {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        self.all().serialize(serializer)
    }
}
impl<'de> Deserialize<'de> for StoreEntries {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        Ok(Self {
            decoded: BTreeMap::deserialize(deserializer)?,
            raw: None,
        })
    }
}
impl StoreEntries {
    fn len(&self) -> usize {
        self.decoded.len() + self.raw.as_ref().map_or(0, |r| r.ids.len())
    }
    fn get(&self, package_id: FPackageId) -> Option<StoreEntry> {
        if let Some(entry) = self.decoded.get(&package_id) {
            return Some(entry.clone());
        }
        let raw = self.raw.as_ref()?;
        raw.decode(raw.find(package_id)?).ok()
    }
    fn ids(&self) -> impl Iterator<Item = FPackageId> + Send + '_ {
        self.decoded
            .keys()
            .copied()
            .chain(self.raw.iter().flat_map(|r| r.ids.iter().copied()))
    }
    fn all(&self) -> BTreeMap<FPackageId, StoreEntry> {
        let mut all = self.decoded.clone();
        if let Some(raw) = &self.raw {
            for (i, &id) in raw.ids.iter().enumerate() {
                if let Ok(entry) = raw.decode(i) {
                    all.entry(id).or_insert(entry);
                }
            }
        }
        all
    }
    fn insert(&mut self, package_id: FPackageId, entry: StoreEntry) {
        if self.raw.is_some() {
            self.decoded = self.all();
            self.raw = None;
        }
        self.decoded.insert(package_id, entry);
    }
    fn deserialize<S: Read>(
        s: &mut S,
        version: EIoContainerHeaderVersion,
        pool: &StoreEntryPool,
    ) -> Result<Self> {
        let ids: Vec<FPackageId> = s.de()?;
        let buffer: Vec<u8> = s.de()?;
        let (_, entry_size) = store_entry_layout(version);
        if ids.len().saturating_mul(entry_size) > buffer.len() {
            bail!("package store entries are truncated");
        }
        let mut sorted: Vec<u32> = (0..ids.len() as u32).collect();
        sorted.sort_by_key(|&i| ids[i as usize]);
        Ok(Self {
            decoded: BTreeMap::new(),
            raw: Some(pool.share(RawStoreEntries {
                version,
                ids,
                sorted,
                buffer,
            })),
        })
    }
    fn serialize<S: Write>(&self, s: &mut S, version: EIoContainerHeaderVersion) -> Result<()> {
        let all = self.all();
        s.ser(&(all.len() as u32))?;
        for package_id in all.keys() {
            s.ser(package_id)?;
        }

        let mut buffer: Vec<u8> = vec![];
        let mut cur = Cursor::new(&mut buffer);

        let (member_offset, entry_size) = match version {
            EIoContainerHeaderVersion::PreInitial => (8, 16),
            EIoContainerHeaderVersion::Initial => (24, 32),
            EIoContainerHeaderVersion::LocalizedPackages => (8, 24),
            EIoContainerHeaderVersion::OptionalSegmentPackages => (8, 24),
            EIoContainerHeaderVersion::NoExportInfo => (0, 16),
            EIoContainerHeaderVersion::SoftPackageReferences => (0, 16),
            EIoContainerHeaderVersion::SoftPackageReferencesOffset => (0, 16),
        };

        // calculate end of entries to start writing arrays
        let mut array_offset = all.len() * entry_size;

        for entry in all.values() {
            let mut ser_entry = FFilePackageStoreEntry {
                export_bundles_size: entry.export_bundles_size,
                load_order: entry.load_order,

                export_count: entry.export_count,
                export_bundle_count: entry.export_bundle_count,

                ..Default::default()
            };

            // save entry to calculate offsets and restore later
            let entry_offset = cur.position() as usize;

            // start writing arrays
            cur.set_position(array_offset as u64);

            if !entry.imported_packages.is_empty() {
                let offset = cur.position() as usize - entry_offset - member_offset;
                ser_entry.imported_packages.offset_to_data_from_this = offset as u32;
                ser_entry.imported_packages.array_num = entry.imported_packages.len() as u32;
                cur.ser_no_length(&entry.imported_packages)?;
            }
            if version > EIoContainerHeaderVersion::Initial && !entry.shader_map_hashes.is_empty() {
                let offset = cur.position() as usize - entry_offset - member_offset - 8;
                ser_entry.shader_map_hashes.offset_to_data_from_this = offset as u32;
                ser_entry.shader_map_hashes.array_num = entry.shader_map_hashes.len() as u32;
                cur.ser_no_length(&entry.shader_map_hashes)?;
            }

            // advance array_offset
            array_offset = cur.position() as usize;

            // reset cursor and write entry
            cur.set_position(entry_offset as u64);
            ser_entry.serialize(&mut cur, version)?;
        }

        s.ser::<Vec<u8>>(&buffer)?;
        Ok(())
    }
}

#[derive(Debug, Default)]
#[repr(C)]
struct TFilePackageStoreEntryCArrayView<T> {
    array_num: u32,
    offset_to_data_from_this: u32,
    _phantom: PhantomData<T>,
}
impl<T> Readable for TFilePackageStoreEntryCArrayView<T> {
    fn de<S: Read>(s: &mut S) -> Result<Self> {
        Ok(Self {
            array_num: s.de()?,
            offset_to_data_from_this: s.de()?,
            _phantom: Default::default(),
        })
    }
}
impl<T> Writeable for TFilePackageStoreEntryCArrayView<T> {
    fn ser<S: Write>(&self, s: &mut S) -> Result<()> {
        s.ser(&self.array_num)?;
        s.ser(&self.offset_to_data_from_this)?;
        Ok(())
    }
}

#[derive(Debug, Default)]
struct FFilePackageStoreEntry {
    // version == EIoContainerHeaderVersion::NoExportInfo
    export_bundles_size: u64,
    load_order: u32,

    // version < EIoContainerHeaderVersion::NoExportInfo
    export_count: i32,
    export_bundle_count: i32,

    imported_packages: TFilePackageStoreEntryCArrayView<FPackageId>,
    shader_map_hashes: TFilePackageStoreEntryCArrayView<FSHAHash>,
}
impl FFilePackageStoreEntry {
    fn deserialize<S: Read>(s: &mut S, version: EIoContainerHeaderVersion) -> Result<Self> {
        let mut entry = Self::default();

        if version == EIoContainerHeaderVersion::Initial {
            entry.export_bundles_size = s.de()?;
        }
        if version < EIoContainerHeaderVersion::NoExportInfo {
            entry.export_count = s.de()?;
            entry.export_bundle_count = s.de()?;
        }
        if version == EIoContainerHeaderVersion::Initial {
            entry.load_order = s.de()?;
            let _pad: u32 = s.de()?;
        }
        entry.imported_packages = s.de()?;
        if version > EIoContainerHeaderVersion::Initial {
            entry.shader_map_hashes = s.de()?;
        };
        Ok(entry)
    }
    fn serialize<S: Write>(&self, s: &mut S, version: EIoContainerHeaderVersion) -> Result<()> {
        if version == EIoContainerHeaderVersion::Initial {
            s.ser(&self.export_bundles_size)?;
        }
        if version < EIoContainerHeaderVersion::NoExportInfo {
            s.ser(&self.export_count)?;
            s.ser(&self.export_bundle_count)?;
        }
        if version == EIoContainerHeaderVersion::Initial {
            s.ser(&self.load_order)?;
            s.ser(&0u32)?;
        }
        s.ser(&self.imported_packages)?;
        if version > EIoContainerHeaderVersion::Initial {
            s.ser(&self.shader_map_hashes)?;
        }
        Ok(())
    }
}

#[derive(Debug, Default, PartialEq, Serialize, Deserialize)]
struct FCulturePackageMap(BTreeMap<String, Vec<(FPackageId, FPackageId)>>);
impl Readable for FCulturePackageMap {
    fn de<S: Read>(s: &mut S) -> Result<Self> {
        let culture_package_map_len: u32 = s.de()?;
        let mut culture_package_map = BTreeMap::new();
        for _ in 0..culture_package_map_len {
            let key: String = s.de()?;
            let value: Vec<(FPackageId, FPackageId)> =
                read_array(s.de::<u32>()? as usize, s, |s| Ok((s.de()?, s.de()?)))?;
            culture_package_map.insert(key, value);
        }
        Ok(Self(culture_package_map))
    }
}
impl Writeable for FCulturePackageMap {
    fn ser<S: Write>(&self, s: &mut S) -> Result<()> {
        s.ser(&(self.0.len() as u32))?;
        for (key, value) in &self.0 {
            s.ser(key)?;
            s.ser(&(value.len() as u32))?;
            for (a, b) in value {
                s.ser(a)?;
                s.ser(b)?;
            }
        }
        Ok(())
    }
}

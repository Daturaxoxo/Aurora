use anyhow::{Context, Result, bail, ensure};
use backend::retoc::LegacyHeader;

use crate::RawPackage;
use crate::archive::Reader;
use crate::version::Versions;

const PKG_UNVERSIONED_PROPERTIES: u32 = 0x0000_2000;
const PKG_FILTER_EDITOR_ONLY: u32 = 0x8000_0000;
pub const RF_CLASS_DEFAULT_OBJECT: u32 = 0x0000_0010;

pub struct Package {
    pub path: String,
    pub header: LegacyHeader,
    pub data: Vec<u8>,
    pub ubulk: Option<Vec<u8>>,
    pub uptnl: Option<Vec<u8>>,
    pub versions: Versions,
}

#[derive(Debug, Clone)]
pub struct ObjectRef {
    pub name: String,
    pub class: String,
    pub package: Option<String>,
}

impl Package {
    pub fn parse(raw: RawPackage) -> Result<Self> {
        let header = backend::retoc::parse_legacy_header(&raw.uasset, raw.game.engine_version())
            .with_context(|| format!("{}: invalid package header", raw.path))?;
        let versions = Versions::from_package(
            raw.game,
            header.file_version_ue5,
            header.is_unversioned,
            &header.custom_versions,
        );
        let mut data = raw.uasset;
        data.extend_from_slice(&raw.uexp);
        Ok(Self {
            path: raw.path,
            header,
            data,
            ubulk: raw.ubulk,
            uptnl: raw.uptnl,
            versions,
        })
    }

    pub fn unversioned_properties(&self) -> bool {
        self.header.package_flags & PKG_UNVERSIONED_PROPERTIES != 0
    }

    pub fn filter_editor_only(&self) -> bool {
        self.header.package_flags & PKG_FILTER_EDITOR_ONLY != 0
    }

    pub fn name_at(&self, index: i32, number: i32) -> Result<String> {
        let base = usize::try_from(index)
            .ok()
            .and_then(|i| self.header.names.get(i))
            .with_context(|| {
                format!(
                    "FName index {index} out of range ({} names)",
                    self.header.names.len()
                )
            })?;
        Ok(if number > 0 {
            format!("{base}_{}", number - 1)
        } else {
            base.clone()
        })
    }

    pub fn read_name(&self, r: &mut Reader) -> Result<String> {
        let index = r.i32()?;
        let number = r.i32()?;
        self.name_at(index, number)
    }

    pub fn export_data(&self, export_index: usize) -> Result<&[u8]> {
        let e = self
            .header
            .exports
            .get(export_index)
            .with_context(|| format!("export {export_index} out of range"))?;
        ensure!(
            e.serial_offset >= 0 && e.serial_size >= 0,
            "export {} has negative serial range",
            e.object_name
        );
        let start = e.serial_offset as usize;
        let end = start
            .checked_add(e.serial_size as usize)
            .filter(|&end| end <= self.data.len())
            .with_context(|| {
                format!(
                    "export {} range {}+{} exceeds package size {}",
                    e.object_name,
                    e.serial_offset,
                    e.serial_size,
                    self.data.len()
                )
            })?;
        Ok(&self.data[start..end])
    }

    pub fn resolve(&self, index: i32) -> Option<ObjectRef> {
        if index == 0 {
            return None;
        }
        if index < 0 {
            let imp = self.header.imports.get((-(index as i64) - 1) as usize)?;
            Some(ObjectRef {
                name: imp.object_name.clone(),
                class: imp.class_name.clone(),
                package: self.import_package(index),
            })
        } else {
            let exp = self.header.exports.get(index as usize - 1)?;
            Some(ObjectRef {
                name: exp.object_name.clone(),
                class: self.export_class(index as usize - 1),
                package: Some(self.path.clone()),
            })
        }
    }

    fn import_package(&self, mut index: i32) -> Option<String> {
        for _ in 0..64 {
            let imp = self.header.imports.get((-(index as i64) - 1) as usize)?;
            if imp.outer_index == 0 {
                return Some(imp.object_name.clone());
            }
            if imp.outer_index > 0 {
                return Some(self.path.clone());
            }
            index = imp.outer_index;
        }
        None
    }

    pub fn object_path(&self, index: i32) -> Option<String> {
        let obj = self.resolve(index)?;
        let pkg = obj.package?;
        Some(format!("{pkg}.{}", obj.name))
    }

    pub fn export_class(&self, export_index: usize) -> String {
        self.class_name(export_index).to_string()
    }

    fn class_name(&self, export_index: usize) -> &str {
        self.header
            .exports
            .get(export_index)
            .and_then(|e| self.object_name(e.class_index))
            .unwrap_or("Class")
    }

    fn object_name(&self, index: i32) -> Option<&str> {
        if index < 0 {
            let imp = self.header.imports.get((-(index as i64) - 1) as usize)?;
            Some(&imp.object_name)
        } else {
            let exp = self.header.exports.get((index as usize).checked_sub(1)?)?;
            Some(&exp.object_name)
        }
    }

    pub(crate) fn export_of_class(&self, classes: &[&str]) -> Option<usize> {
        let main_name = self.path.rsplit('/').next().unwrap_or_default();
        let candidates: Vec<usize> = (0..self.header.exports.len())
            .filter(|&i| {
                classes
                    .iter()
                    .any(|c| self.class_name(i).eq_ignore_ascii_case(c))
            })
            .collect();
        candidates
            .iter()
            .find(|&&i| {
                self.header.exports[i]
                    .object_name
                    .eq_ignore_ascii_case(main_name)
            })
            .or(candidates.first())
            .copied()
    }

    pub fn find_export(&self, classes: &[&str]) -> Result<usize> {
        if let Some(i) = self.export_of_class(classes) {
            return Ok(i);
        }
        let found: Vec<String> = (0..self.header.exports.len())
            .map(|i| {
                format!(
                    "{} ({})",
                    self.header.exports[i].object_name,
                    self.export_class(i)
                )
            })
            .collect();
        bail!(
            "{}: no export of class {:?}; exports are [{}]",
            self.path,
            classes,
            found.join(", ")
        )
    }
}

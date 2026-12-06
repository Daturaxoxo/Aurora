use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use aes::cipher::KeyInit;
use anyhow::{Context, Result, anyhow};

pub struct PakFile {
    pub path: PathBuf,
    reader: repak::PakReader,
    file: Mutex<BufReader<File>>,
    entries: HashMap<String, (String, String)>,
}

impl PakFile {
    pub fn open(path: &Path, aes_key: Option<&str>) -> Result<Self> {
        let mut file = BufReader::new(
            File::open(path).with_context(|| format!("failed to open {}", path.display()))?,
        );
        let mut builder = repak::PakBuilder::new();
        if let Some(key) = aes_key {
            let bytes = parse_hex_key(key)?;
            let cipher = aes::Aes256::new_from_slice(&bytes)
                .map_err(|_| anyhow!("AES key must be 32 bytes"))?;
            builder = builder.key(cipher);
        }
        let reader = builder
            .reader(&mut file)
            .with_context(|| format!("failed to read pak index of {}", path.display()))?;
        let mount = reader
            .mount_point()
            .trim_start_matches("../../../")
            .to_string();
        let entries = reader
            .files()
            .into_iter()
            .map(|f| {
                let full = format!("{mount}{f}");
                (full.to_ascii_lowercase(), (full, f))
            })
            .collect();
        Ok(Self {
            path: path.to_path_buf(),
            reader,
            file: Mutex::new(file),
            entries,
        })
    }

    pub fn mounted_files(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries
            .iter()
            .map(|(k, (full, _))| (k.as_str(), full.as_str()))
    }

    pub fn read_mounted(&self, mounted_lower: &str) -> Result<Option<Vec<u8>>> {
        let Some((_, entry)) = self.entries.get(mounted_lower) else {
            return Ok(None);
        };
        let mut file = self
            .file
            .lock()
            .map_err(|_| anyhow!("pak file lock poisoned"))?;
        let data = self
            .reader
            .get(entry, &mut *file)
            .with_context(|| format!("failed to read {entry} from {}", self.path.display()))?;
        Ok(Some(data))
    }
}

pub fn footer_version(path: &Path) -> Result<Option<u32>> {
    let mut file =
        File::open(path).with_context(|| format!("failed to open {}", path.display()))?;
    let len = file.seek(SeekFrom::End(0))?;
    let Some(start) = len.checked_sub(FOOTER_TAIL) else {
        return Ok(None);
    };
    file.seek(SeekFrom::Start(start))?;
    let mut tail = [0u8; 8];
    file.read_exact(&mut tail)?;
    let magic = u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]);
    let version = u32::from_le_bytes([tail[4], tail[5], tail[6], tail[7]]);
    Ok((magic == crate::version::pak::MAGIC).then_some(version))
}

const FOOTER_TAIL: u64 = 4 + 4 + 8 + 8 + 20 + 5 * 32;

pub fn parse_hex_key(key: &str) -> Result<Vec<u8>> {
    let hex = key.trim().trim_start_matches("0x").trim_start_matches("0X");
    anyhow::ensure!(
        hex.len() == 64 && hex.is_ascii(),
        "AES key must be 64 hex characters"
    );
    (0..32)
        .map(|i| {
            u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16)
                .map_err(|_| anyhow!("AES key is not valid hex"))
        })
        .collect()
}

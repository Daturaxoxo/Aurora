use log::*;
use shared::config::{File, key};
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{Duration, Instant};

const CHUNK: usize = 64 * 1024;
const REPORT_EVERY: Duration = Duration::from_millis(100);

pub fn online() -> bool {
    shared::config::get_or(&File::Settings, key::ONLINE, true)
}

pub fn fetch(url: &str, dest: &Path, mut progress: impl FnMut(u64, Option<u64>)) -> io::Result<()> {
    let retries: u32 = if shared::config::get_or(&File::Settings, key::RETRY_ON_FAILURE, true) {
        shared::config::get_or::<f64>(&File::Settings, key::RETRY_COUNT, 3.0).max(0.0) as u32
    } else {
        0
    };
    let mut attempt = 0;
    loop {
        match fetch_once(url, dest, &mut progress) {
            Ok(()) => return Ok(()),
            Err(e) if attempt < retries => {
                attempt += 1;
                warn!("download of {url} failed ({e}), retrying ({attempt}/{retries})");
            }
            Err(e) => {
                let _ = fs::remove_file(dest);
                return Err(e);
            }
        }
    }
}

pub fn size(url: &str) -> io::Result<u64> {
    let response = agent().head(url).call().map_err(io::Error::other)?;
    response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok()?.parse().ok())
        .ok_or_else(|| io::Error::other("no content length"))
}

pub fn extract(archive: &Path, dir: &Path) -> io::Result<()> {
    let file = fs::File::open(archive)?;
    let mut zip = zip::ZipArchive::new(file).map_err(io::Error::other)?;
    zip.extract(dir).map_err(io::Error::other)
}

fn fetch_once(url: &str, dest: &Path, progress: &mut impl FnMut(u64, Option<u64>)) -> io::Result<()> {
    let response = agent().get(url).call().map_err(io::Error::other)?;
    let total = response.body().content_length();
    let mut reader = response.into_body().into_reader();

    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut out = fs::File::create(dest)?;
    let mut buffer = vec![0; CHUNK];
    let mut received = 0u64;
    let mut reported = Instant::now();
    progress(0, total);
    loop {
        let read = reader.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        out.write_all(&buffer[..read])?;
        received += read as u64;
        if reported.elapsed() >= REPORT_EVERY {
            reported = Instant::now();
            progress(received, total);
        }
    }
    out.flush()?;
    progress(received, total);
    Ok(())
}

fn agent() -> ureq::Agent {
    let timeout = Duration::from_secs_f64(shared::config::get_or::<f64>(&File::Settings, key::CONNECTION_TIMEOUT, 5.0).max(1.0));
    ureq::Agent::config_builder().timeout_connect(Some(timeout)).build().into()
}

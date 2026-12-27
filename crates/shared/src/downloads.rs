use crate::config::{File, key};
use archive::{ArchiveExtractor, ArchiveFormat};
use log::*;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use ureq::ResponseExt;
use ureq::http::{Response, StatusCode};

const CHUNK: usize = 64 * 1024;
const REPORT_EVERY: Duration = Duration::from_millis(100);
const MEGABYTE: u64 = 1024 * 1024;
const MAX_READ: u64 = 32 * MEGABYTE;
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const BACKOFF: Duration = Duration::from_millis(500);
const MAX_BACKOFF: Duration = Duration::from_secs(10);
const MAX_EXTRACTED: usize = 30 * 1024 * MEGABYTE as usize;

pub fn online() -> bool {
    crate::config::get_or(&File::Settings, key::ONLINE, true)
}

#[derive(Default)]
pub struct Control {
    paused: AtomicBool,
    cancelled: AtomicBool,
}

impl Control {
    pub fn pause(&self, paused: bool) {
        self.paused.store(paused, Ordering::Relaxed);
    }

    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }

    pub fn is_paused(&self) -> bool {
        self.paused.load(Ordering::Relaxed)
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn hold(&self) -> io::Result<()> {
        while self.is_paused() && !self.is_cancelled() {
            std::thread::sleep(REPORT_EVERY);
        }
        if self.is_cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "the download was cancelled",
            ));
        }
        Ok(())
    }
}

pub fn fetch(url: &str, dest: &Path, progress: impl FnMut(u64, Option<u64>)) -> io::Result<()> {
    fetch_controlled(url, dest, &Control::default(), progress)
}

pub fn fetch_controlled(
    url: &str,
    dest: &Path,
    control: &Control,
    mut progress: impl FnMut(u64, Option<u64>),
) -> io::Result<()> {
    let retries = retries();
    let split = Split::configured();
    let mut attempt = 0;
    loop {
        let split = split.as_ref().filter(|_| retries == 0 || attempt < retries);
        match fetch_once(url, dest, split, retries, control, &mut progress) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                let _ = fs::remove_file(dest);
                return Err(e);
            }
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

pub fn read(url: &str) -> io::Result<Vec<u8>> {
    static AGENT: LazyLock<ureq::Agent> = LazyLock::new(agent);
    if !online() {
        return Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "online connections are turned off",
        ));
    }
    let retries = retries();
    let mut attempt = 0;
    loop {
        let (error, wait) = match read_once(&AGENT, url) {
            Ok(body) => return Ok(body),
            Err((error, wait)) => (error, wait),
        };
        if attempt >= retries || is_rejection(&error) {
            return Err(error);
        }
        let wait = wait.unwrap_or(BACKOFF * (1 << attempt.min(4)));
        attempt += 1;
        warn!("reading {url} failed ({error}), retrying ({attempt}/{retries})");
        std::thread::sleep(wait.min(MAX_BACKOFF));
    }
}

pub fn is_rejection(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::InvalidInput
    )
}

pub fn size(url: &str) -> io::Result<u64> {
    let response = agent().head(url).call().map_err(io::Error::other)?;
    response
        .headers()
        .get("content-length")
        .and_then(|value| value.to_str().ok()?.parse().ok())
        .ok_or_else(|| io::Error::other("no content length"))
}

pub fn etag(url: &str) -> io::Result<String> {
    let response = agent().head(url).call().map_err(io::Error::other)?;
    response
        .headers()
        .get("etag")
        .and_then(|value| value.to_str().ok())
        .map(|value| {
            value
                .trim_start_matches("W/")
                .trim_matches('"')
                .to_ascii_lowercase()
        })
        .ok_or_else(|| io::Error::other("no etag"))
}

fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_lowercase()
}

pub fn is_archive(path: &Path) -> bool {
    matches!(extension(path).as_str(), "zip" | "rar" | "7z")
}

pub fn extract(archive: &Path, dir: &Path) -> io::Result<()> {
    match extension(archive).as_str() {
        "rar" => unrar::Archive::new(archive)
            .open_for_processing()
            .and_then(|rar| rar.extract_all(dir))
            .map_err(io::Error::other),
        "7z" => extract_7z(archive, dir),
        _ => {
            let file = fs::File::open(archive)?;
            let mut zip = zip::ZipArchive::new(file).map_err(io::Error::other)?;
            zip.extract(dir).map_err(io::Error::other)
        }
    }
}

pub fn read_zipped(archive: &Path, name: &str) -> io::Result<String> {
    let mut zip = zip::ZipArchive::new(fs::File::open(archive)?).map_err(io::Error::other)?;
    io::read_to_string(zip.by_name(name).map_err(io::Error::other)?)
}

pub fn compress(
    archive: &Path,
    root: &Path,
    files: &[PathBuf],
    (name, text): (&str, &str),
) -> io::Result<()> {
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(true);
    let mut zip = zip::ZipWriter::new(fs::File::create(archive)?);
    zip.start_file(name, options).map_err(io::Error::other)?;
    zip.write_all(text.as_bytes())?;
    for file in files {
        let name = file.strip_prefix(root).map_err(io::Error::other)?;
        let name = name.to_string_lossy().replace('\\', "/");
        zip.start_file(name, options).map_err(io::Error::other)?;
        io::copy(&mut fs::File::open(file)?, &mut zip)?;
    }
    zip.finish().map_err(io::Error::other)?;
    Ok(())
}

fn extract_7z(archive: &Path, dir: &Path) -> io::Result<()> {
    let files = ArchiveExtractor::new()
        .with_max_file_size(MAX_EXTRACTED)
        .with_max_total_size(MAX_EXTRACTED)
        .extract(&fs::read(archive)?, ArchiveFormat::SevenZ)
        .map_err(io::Error::other)?;
    for file in files {
        let target = dir.join(file.path());
        if let Some(data) = file.data() {
            fs::create_dir_all(target.parent().unwrap_or(dir))?;
            fs::write(&target, data)?;
        } else if file.is_directory() {
            fs::create_dir_all(&target)?;
        }
    }
    Ok(())
}

fn retries() -> u32 {
    if crate::config::get_or(&File::Settings, key::RETRY_ON_FAILURE, true) {
        crate::config::get_or::<f64>(&File::Settings, key::RETRY_COUNT, 3.0).max(0.0) as u32
    } else {
        0
    }
}

fn read_once(agent: &ureq::Agent, url: &str) -> Result<Vec<u8>, (io::Error, Option<Duration>)> {
    let mut response = agent
        .get(url)
        .config()
        .http_status_as_error(false)
        .timeout_connect(Some(connect_timeout()))
        .timeout_global(Some(READ_TIMEOUT))
        .build()
        .call()
        .map_err(|e| (io::Error::other(e), None))?;

    let status = response.status();
    if !status.is_success() {
        let wait = response
            .headers()
            .get("retry-after")
            .and_then(|value| value.to_str().ok()?.trim().parse().ok())
            .map(Duration::from_secs);
        let kind = match status {
            StatusCode::NOT_FOUND | StatusCode::GONE => io::ErrorKind::NotFound,
            StatusCode::TOO_MANY_REQUESTS | StatusCode::REQUEST_TIMEOUT => io::ErrorKind::Other,
            _ if status.is_client_error() => io::ErrorKind::InvalidInput,
            _ => io::ErrorKind::Other,
        };
        return Err((
            io::Error::new(kind, format!("the server answered with {status}")),
            wait,
        ));
    }

    let body = response
        .body_mut()
        .with_config()
        .limit(MAX_READ)
        .read_to_vec()
        .map_err(|e| (io::Error::other(e), None))?;
    if body.is_empty() {
        return Err((io::Error::other("the server sent an empty answer"), None));
    }
    Ok(body)
}

struct Split {
    chunks: u64,
    trigger: u64,
}

impl Split {
    fn configured() -> Option<Self> {
        if !crate::config::get_or(&File::Settings, key::SPLIT_CONNECTION, true) {
            return None;
        }
        let manual = crate::config::get_or(&File::Settings, key::SPLIT_OVERRIDE, false);
        let value = |key: &str, fallback: f64| -> f64 {
            if manual {
                crate::config::get_or(&File::Settings, key, fallback)
            } else {
                crate::config::default(&File::Settings, key).unwrap_or(fallback)
            }
        };
        Some(Self {
            chunks: value(key::SPLIT_CHUNKS, 4.0).clamp(2.0, 16.0) as u64,
            trigger: value(key::SPLIT_TRIGGER, 8.0).clamp(4.0, 128.0) as u64 * MEGABYTE,
        })
    }
}

struct Source {
    url: String,
    etag: String,
    total: u64,
}

impl Source {
    fn of(response: &Response<ureq::Body>) -> io::Result<Option<Self>> {
        let Some((start, _, total)) = content_range(response) else {
            return Ok(None);
        };
        if start != 0 {
            return Err(io::Error::other(
                "the server sent the file from the wrong offset",
            ));
        }
        let etag = response
            .headers()
            .get("etag")
            .and_then(|value| value.to_str().ok())
            .filter(|etag| !etag.starts_with("W/"));
        Ok(etag.map(|etag| Self {
            url: response.get_uri().to_string(),
            etag: etag.to_string(),
            total,
        }))
    }

    fn request(
        &self,
        agent: &ureq::Agent,
        start: u64,
        end: u64,
    ) -> io::Result<Response<ureq::Body>> {
        let response = agent
            .get(&self.url)
            .header("Accept-Encoding", "identity")
            .header("Range", format!("bytes={start}-{}", end - 1))
            .header("If-Range", &self.etag)
            .call()
            .map_err(io::Error::other)?;
        if response.status() != StatusCode::PARTIAL_CONTENT {
            return Err(io::Error::other(
                "the file changed on the server or it stopped serving ranges",
            ));
        }
        match content_range(&response) {
            Some((first, _, total)) if first == start && total == self.total => Ok(response),
            _ => Err(io::Error::other(
                "the server sent a different range than requested",
            )),
        }
    }
}

fn content_range(response: &Response<ureq::Body>) -> Option<(u64, u64, u64)> {
    let value = response.headers().get("content-range")?.to_str().ok()?;
    let (span, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = span.split_once('-')?;
    Some((start.parse().ok()?, end.parse().ok()?, total.parse().ok()?))
}

fn fetch_once(
    url: &str,
    dest: &Path,
    split: Option<&Split>,
    retries: u32,
    control: &Control,
    progress: &mut impl FnMut(u64, Option<u64>),
) -> io::Result<()> {
    control.hold()?;
    let agent = agent();
    let mut request = agent.get(url).header("Accept-Encoding", "identity");
    if split.is_some() {
        request = request.header("Range", "bytes=0-");
    }
    let response = request.call().map_err(io::Error::other)?;

    if let Some(split) = split
        && response.status() == StatusCode::PARTIAL_CONTENT
        && let Some(source) = Source::of(&response)?
        && source.total >= split.trigger
    {
        info!(
            "downloading {url} in {} chunks ({} bytes)",
            split.chunks, source.total
        );
        return fetch_split(
            &agent,
            response,
            &source,
            split.chunks,
            dest,
            retries,
            control,
            progress,
        );
    }
    stream(response, dest, control, progress)
}

fn stream(
    response: Response<ureq::Body>,
    dest: &Path,
    control: &Control,
    progress: &mut impl FnMut(u64, Option<u64>),
) -> io::Result<()> {
    if response.body().mime_type() == Some("text/html") {
        return Err(io::Error::other(
            "the server sent a web page instead of the file which is a sign of ratelimiting",
        ));
    }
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
        control.hold()?;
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
    if received == 0 {
        return Err(io::Error::other("the server sent an empty file"));
    }
    if total.is_some_and(|total| received != total) {
        return Err(io::Error::other(
            "the connection closed before the download finished",
        ));
    }
    Ok(())
}

fn fetch_split(
    agent: &ureq::Agent,
    first: Response<ureq::Body>,
    source: &Source,
    chunks: u64,
    dest: &Path,
    retries: u32,
    control: &Control,
    progress: &mut impl FnMut(u64, Option<u64>),
) -> io::Result<()> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::File::create(dest)?.set_len(source.total)?;

    let total = source.total;
    let size = total.div_ceil(chunks);
    let received = AtomicU64::new(0);
    let failed = AtomicBool::new(false);
    let mut first = Some(first);
    progress(0, Some(total));

    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..chunks)
            .map(|index| (index * size, ((index + 1) * size).min(total)))
            .filter(|(start, end)| start < end)
            .map(|(start, end)| {
                let opened = first.take();
                let (received, failed) = (&received, &failed);
                scope.spawn(move || {
                    let result = chunk(
                        agent, source, start, end, opened, dest, retries, control, received, failed,
                    );
                    if result.is_err() {
                        failed.store(true, Ordering::Relaxed);
                    }
                    result
                })
            })
            .collect();

        while !workers.iter().all(|worker| worker.is_finished()) {
            std::thread::sleep(REPORT_EVERY);
            progress(received.load(Ordering::Relaxed), Some(total));
        }

        workers.into_iter().try_for_each(|worker| {
            worker
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("a download thread panicked")))
        })
    })?;
    control.hold()?;

    if failed.load(Ordering::Relaxed) || received.load(Ordering::Relaxed) != total {
        return Err(io::Error::other("a chunk of the download went missing")); // better catch it before you lose it LOL mb i'm tweaking -datura
    }
    progress(total, Some(total));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn chunk(
    agent: &ureq::Agent,
    source: &Source,
    start: u64,
    end: u64,
    mut opened: Option<Response<ureq::Body>>,
    dest: &Path,
    retries: u32,
    control: &Control,
    received: &AtomicU64,
    failed: &AtomicBool,
) -> io::Result<()> {
    let mut out = fs::OpenOptions::new().write(true).open(dest)?;
    let mut buffer = vec![0; CHUNK];
    let mut position = start;
    let mut attempt = 0;

    while position < end {
        if failed.load(Ordering::Relaxed) {
            return Ok(());
        }
        let response = match opened.take() {
            Some(response) => Ok(response),
            None => source.request(agent, position, end),
        };
        let transfer = || -> io::Result<()> {
            let mut reader = response?.into_body().into_reader().take(end - position);
            out.seek(SeekFrom::Start(position))?;
            loop {
                if failed.load(Ordering::Relaxed) {
                    return Ok(());
                }
                control.hold()?;
                let read = reader.read(&mut buffer)?;
                if read == 0 {
                    break;
                }
                out.write_all(&buffer[..read])?;
                position += read as u64;
                received.fetch_add(read as u64, Ordering::Relaxed);
            }
            if position < end && !failed.load(Ordering::Relaxed) {
                return Err(io::Error::other("the connection closed early"));
            }
            Ok(())
        };
        match transfer() {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
            Err(e) if attempt < retries => {
                attempt += 1;
                warn!(
                    "chunk {start}-{end} of {} failed at {position} ({e}) and we will now resume ({attempt}/{retries})",
                    source.url
                );
            }
            Err(e) => return Err(e),
        }
    }
    out.flush()
}

fn connect_timeout() -> Duration {
    Duration::from_secs_f64(
        crate::config::get_or::<f64>(&File::Settings, key::CONNECTION_TIMEOUT, 5.0).max(1.0),
    )
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_connect(Some(connect_timeout()))
        .timeout_per_read(Some(IDLE_TIMEOUT))
        .user_agent(user_agent())
        .build()
        .into()
}

pub fn user_agent() -> &'static str {
    static AGENT: LazyLock<String> = LazyLock::new(|| {
        let version = include_str!("../../METADATA.toml")
            .parse::<toml::Table>()
            .ok()
            .and_then(|metadata| {
                metadata
                    .get("app")?
                    .get("version")?
                    .as_str()
                    .map(String::from)
            })
            .unwrap_or_else(|| "unknown".into());
        format!("AuroraLauncher/{version}")
    });
    &AGENT
}

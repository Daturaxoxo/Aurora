use crate::config::{File, key};
use archive::{ArchiveExtractor, ArchiveFormat};
use log::*;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use ureq::ResponseExt;
use ureq::http::{Response, StatusCode};

const CHUNK: usize = 64 * 1024;
const REPORT_EVERY: Duration = Duration::from_millis(100);
const MEGABYTE: u64 = 1024 * 1024;
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const BACKOFF: Duration = Duration::from_millis(500);
const SLOW_SPEED: u64 = 100 * 1024;
const SLOW_RETRIES: u32 = 3;
const SERVERS: [&str; 30] = [
    "filecache20",
    "filecache31",
    "filecache35",
    "filecache36",
    "filecache37",
    "filecache38",
    "filecache39",
    "filecache40",
    "filecache41",
    "filecache42",
    "filecache43",
    "filecache44",
    "filecache45",
    "filecache47",
    "filecache52",
    "filecache53",
    "filecache54",
    "hfc1",
    "hfc2",
    "hfc3",
    "hfc4",
    "hfc5",
    "hfc6",
    "hfc7",
    "hfc9",
    "hfc10",
    "hfc-eu1",
    "hfc-eu2",
    "hfc-eu3",
    "hfc-eu4",
];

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
        std::thread::sleep(wait.min(Duration::from_secs(10)));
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

pub fn get_etag(url: &str) -> io::Result<String> {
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
    let limit = 30 * 1024 * MEGABYTE as usize;
    let files = ArchiveExtractor::new()
        .with_max_file_size(limit)
        .with_max_total_size(limit)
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
        .timeout_global(Some(Duration::from_secs(30)))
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
        .limit(32 * MEGABYTE)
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
    fastest: bool,
    multiserver: bool,
}

impl Split {
    fn configured() -> Option<Self> {
        let on = |key: &str| crate::config::get_or(&File::Settings, key, true);
        let split = on(key::SPLIT_CONNECTION);
        let fastest = crate::config::get::<String>(&File::Settings, key::DOWNLOAD_ROUTING)
            .is_none_or(|routing| routing != "standard");
        if !split && !fastest {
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
            chunks: if split {
                value(key::SPLIT_CHUNKS, 4.0).clamp(2.0, 8.0) as u64
            } else {
                1
            },
            trigger: value(key::SPLIT_TRIGGER, 8.0).clamp(4.0, 128.0) as u64 * MEGABYTE,
            fastest,
            multiserver: on(key::SPLIT_MULTISERVER),
        })
    }
}

struct Source {
    urls: Vec<String>,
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
            urls: vec![response.get_uri().to_string()],
            etag: etag.to_string(),
            total,
        }))
    }

    fn request(
        &self,
        agent: &ureq::Agent,
        url: &str,
        start: u64,
        end: u64,
        timeout: Duration,
    ) -> io::Result<Response<ureq::Body>> {
        let response = agent
            .get(url)
            .header("Accept-Encoding", "identity")
            .header("Range", format!("bytes={start}-{}", end - 1))
            .header("If-Range", &self.etag)
            .config()
            .timeout_recv_response(Some(timeout))
            .timeout_per_read(Some(timeout))
            .build()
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

    fn use_fastest(&mut self, agent: &ureq::Agent) {
        static TESTING: Mutex<()> = Mutex::new(());

        let Some((assigned, path)) = server(&self.urls[0]) else {
            return;
        };
        let url = |server: &str| format!("https://{server}.gamebanana.com/{path}");
        let mut servers = {
            let _testing = TESTING.lock().unwrap_or_else(PoisonError::into_inner);
            let mut servers = cached_servers();
            if servers.is_empty() {
                servers = self.test_servers(agent, &url);
                info!("fastest GameBanana servers: {servers:?}");
                if !servers.is_empty() {
                    crate::config::set(&File::State, key::DOWNLOAD_SERVERS, &servers);
                    crate::config::set(&File::State, key::DOWNLOAD_SERVERS_TESTED, now());
                }
            }
            servers
        };
        if !servers.contains(&assigned) {
            servers.push(assigned);
        }
        self.urls = servers.iter().map(|server| url(server)).collect();
    }

    fn test_servers(
        &self,
        agent: &ureq::Agent,
        url: &(impl Fn(&str) -> String + Sync),
    ) -> Vec<String> {
        let limit = Duration::from_secs(3);
        let answered = AtomicUsize::new(0);
        let speeds = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for server in SERVERS {
                let (answered, speeds) = (&answered, &speeds);
                scope.spawn(move || {
                    let end = self.total.min(2 * MEGABYTE);
                    let Ok(response) = self.request(agent, &url(server), 0, end, limit) else {
                        return;
                    };
                    if answered.fetch_add(1, Ordering::Relaxed) >= 6 {
                        return;
                    }
                    let mut reader = response.into_body().into_reader();
                    let mut buffer = vec![0; CHUNK];
                    let mut received = 0;
                    let started = Instant::now();
                    while started.elapsed() < limit {
                        match reader.read(&mut buffer) {
                            Ok(read) if read > 0 => received += read,
                            _ => break,
                        }
                    }
                    let speed = received as f64 / started.elapsed().as_secs_f64();
                    speeds.lock().unwrap().push((speed as u64, server));
                });
            }
        });
        let mut speeds = speeds.into_inner().unwrap();
        speeds.sort_unstable_by(|a, b| b.cmp(a));
        speeds
            .into_iter()
            .map(|(_, server)| server.to_string())
            .collect()
    }
}

fn server(url: &str) -> Option<(String, String)> {
    let (server, path) = url
        .strip_prefix("https://")?
        .split_once(".gamebanana.com/")?;
    (server.starts_with("filecache") || server.starts_with("hfc"))
        .then(|| (server.to_string(), path.to_string()))
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |time| time.as_secs())
}

fn demote(url: &str) {
    static MOVING: Mutex<()> = Mutex::new(());
    let _moving = MOVING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut servers = cached_servers();
    if let Some((slow, _)) = server(url)
        && let Some(index) = servers.iter().position(|server| *server == slow)
    {
        servers[index..].rotate_left(1);
        crate::config::set(&File::State, key::DOWNLOAD_SERVERS, &servers);
    }
}

fn cached_servers() -> Vec<String> {
    let tested: u64 = crate::config::get_or(&File::State, key::DOWNLOAD_SERVERS_TESTED, 0);
    if now().abs_diff(tested) >= 6 * 60 * 60 {
        return Vec::new();
    }
    crate::config::get_or(&File::State, key::DOWNLOAD_SERVERS, Vec::new())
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
        && let Some(mut source) = Source::of(&response)?
        && source.total >= split.trigger
        && let fastest = (split.fastest && server(&source.urls[0]).is_some())
        && (fastest || split.chunks > 1)
    {
        let mut first = Some(response);
        if fastest {
            first = None;
            progress(0, Some(source.total));
            source.use_fastest(&agent);
            control.hold()?;
        }
        info!(
            "downloading {url} in {} chunks ({} bytes) from {:?}",
            split.chunks, source.total, source.urls
        );
        return fetch_split(
            &agent, first, &source, split, dest, retries, control, progress,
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
            "the server sent a web page instead of the file (rate limited?)",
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
    mut first: Option<Response<ureq::Body>>,
    source: &Source,
    split: &Split,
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
    let size = total.div_ceil(split.chunks);
    let parts: Vec<_> = (0..split.chunks)
        .map(|index| (index * size, ((index + 1) * size).min(total)))
        .filter(|(start, end)| start < end)
        .collect();
    let count = parts.len();
    let parts = Mutex::new(parts);
    let received = AtomicU64::new(0);
    let failed = AtomicBool::new(false);
    progress(0, Some(total));

    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..count)
            .map(|index| {
                let opened = first.take();
                let (parts, received, failed) = (&parts, &received, &failed);
                let server = if split.multiserver { index % 4 } else { 0 };
                scope.spawn(move || {
                    let result = chunk(
                        agent, source, server, parts, index, opened, dest, retries, control,
                        received, failed,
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
    server: usize,
    parts: &Mutex<Vec<(u64, u64)>>,
    mut index: usize,
    mut opened: Option<Response<ureq::Body>>,
    dest: &Path,
    retries: u32,
    control: &Control,
    received: &AtomicU64,
    failed: &AtomicBool,
) -> io::Result<()> {
    let mut out = fs::OpenOptions::new().write(true).open(dest)?;
    let mut buffer = vec![0; CHUNK];
    let mut attempt = 0;

    while !failed.load(Ordering::Relaxed) {
        let (start, end) = {
            let mut parts = parts.lock().unwrap();
            if parts[index].0 == parts[index].1 {
                let Some(next) = share(&mut parts) else {
                    break;
                };
                index = next;
            }
            parts[index]
        };
        let url = &source.urls[(server + attempt as usize) % source.urls.len()];
        let last = attempt >= SLOW_RETRIES;
        let mut transfer = || -> io::Result<bool> {
            let response = match opened.take() {
                Some(response) => response,
                None => {
                    let timeout = if last {
                        IDLE_TIMEOUT
                    } else {
                        Duration::from_secs(10)
                    };
                    source.request(agent, url, start, end, timeout)?
                }
            };
            let mut reader = response.into_body().into_reader();
            out.seek(SeekFrom::Start(start))?;
            let mut measured = (Instant::now(), 0);
            loop {
                if failed.load(Ordering::Relaxed) {
                    return Ok(true);
                }
                let paused = control.is_paused();
                control.hold()?;
                if paused {
                    measured = (Instant::now(), 0);
                }
                let read = reader.read(&mut buffer)? as u64;
                if read == 0 {
                    return Err(io::Error::other("the connection closed early"));
                }
                let (position, end) = parts.lock().unwrap()[index];
                let read = read.min(end - position);
                out.write_all(&buffer[..read as usize])?;
                parts.lock().unwrap()[index].0 += read;
                received.fetch_add(read, Ordering::Relaxed);
                if position + read == end {
                    return Ok(true);
                }
                measured.1 += read;
                let seconds = measured.0.elapsed().as_secs();
                if !last && seconds >= 5 {
                    if measured.1 / seconds < SLOW_SPEED {
                        return Ok(false);
                    }
                    measured = (Instant::now(), 0);
                }
            }
        };
        match transfer() {
            Ok(true) => {}
            Ok(false) => {
                attempt += 1;
                demote(url);
                warn!("{url} is too slow, reconnecting ({attempt}/{SLOW_RETRIES})");
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => return Err(e),
            Err(e) if attempt < SLOW_RETRIES + retries => {
                attempt += 1;
                warn!(
                    "a chunk from {url} failed ({e}) and we will now resume ({attempt}/{})",
                    SLOW_RETRIES + retries
                );
                std::thread::sleep(BACKOFF);
            }
            Err(e) => return Err(e),
        }
    }
    out.flush()
}

fn share(parts: &mut Vec<(u64, u64)>) -> Option<usize> {
    let largest = parts.iter_mut().max_by_key(|(start, end)| end - start)?;
    let (start, end) = *largest;
    if end - start < MEGABYTE {
        return None;
    }
    let middle = start + (end - start) / 2;
    largest.1 = middle;
    parts.push((middle, end));
    Some(parts.len() - 1)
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

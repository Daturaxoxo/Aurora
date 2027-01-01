#![cfg(windows)]
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::{
    ffi::OsStringExt,
    fs::OpenOptionsExt,
    io::{AsRawHandle, FromRawHandle, OwnedHandle},
};
use std::path::PathBuf;
use std::ptr::{null, null_mut};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows_sys::Win32::{
    Foundation::*,
    Storage::FileSystem::*,
    System::{Pipes::*, Threading::*},
};

static CHANNEL: Mutex<Option<File>> = Mutex::new(None);

#[derive(Serialize, Deserialize)]
pub enum Action {
    Launch {
        direct: bool,
        launcher: Option<PathBuf>,
    },
    Write(PathBuf),
    Directory(PathBuf),
    RemoveFile(PathBuf),
    RemoveFolder(PathBuf),
    Rename { from: PathBuf, to: PathBuf },
    Link { from: PathBuf, to: PathBuf },
    Stop {
        pids: Vec<u32>,
        launcher: Option<PathBuf>,
    },
}

#[derive(Serialize, Deserialize)]
pub struct Request {
    pub game: String,
    pub root: PathBuf,
    pub action: Action,
}

pub fn image(process: &OwnedHandle) -> io::Result<PathBuf> {
    let mut buffer = vec![0; 32768];
    let mut length = buffer.len() as u32;
    if unsafe {
        QueryFullProcessImageNameW(process.as_raw_handle(), 0, buffer.as_mut_ptr(), &mut length)
    } == 0
    {
        return Err(io::Error::last_os_error());
    }

    Ok(OsString::from_wide(&buffer[..length as usize]).into())
}

fn name(pid: u32) -> String {
    format!(r"\\.\pipe\Aurora-{pid}")
}

pub fn listen() -> io::Result<File> {
    let wide: Vec<_> = name(std::process::id()).encode_utf16().chain([0]).collect();
    let pipe = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS | PIPE_NOWAIT,
            1,
            65536,
            65536,
            0,
            null(),
        )
    };
    if pipe == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }

    Ok(unsafe { File::from_raw_handle(pipe) })
}

pub fn supervise(pipe: File, child: OwnedHandle) -> Result<()> {
    let handle = pipe.as_raw_handle();
    let process = child.as_raw_handle();
    let start = Instant::now();
    loop {
        if unsafe { ConnectNamedPipe(handle, null_mut()) } != 0 {
            break;
        }
        let error = io::Error::last_os_error();
        match error.raw_os_error().map(|n| n as u32) {
            Some(ERROR_PIPE_CONNECTED) => break,
            Some(ERROR_PIPE_LISTENING)
                if start.elapsed() < Duration::from_secs(10)
                    && unsafe { WaitForSingleObject(process, 30) } == WAIT_TIMEOUT => {}
            _ => return Err(error.into()),
        }
    }

    let mut pid = 0;
    unsafe {
        ensure!(
            GetNamedPipeClientProcessId(handle, &mut pid) != 0
                && pid != 0
                && pid == GetProcessId(process)
                && WaitForSingleObject(process, 0) == WAIT_TIMEOUT,
            "Unexpected helper"
        );
        if SetNamedPipeHandleState(handle, &PIPE_WAIT, null(), null()) == 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    *CHANNEL.lock().unwrap() = Some(pipe);
    unsafe {
        WaitForSingleObject(process, INFINITE);
    }
    CHANNEL.lock().unwrap().take();

    Ok(())
}

pub fn connect(pid: u32) -> Result<File> {
    let raw = unsafe {
        OpenProcess(
            PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
            0,
            pid,
        )
    };
    if raw.is_null() {
        return Err(io::Error::last_os_error().into());
    }

    let parent = unsafe { OwnedHandle::from_raw_handle(raw) };
    #[cfg(test)]
    let expected = std::env::current_exe()?;
    #[cfg(not(test))]
    let expected = std::env::current_exe()?.with_file_name("aurora.exe");
    ensure!(
        image(&parent)?.canonicalize()? == expected.canonicalize()?,
        "Unexpected parent"
    );

    let pipe = OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(name(pid))?;
    let mut server = 0;
    unsafe {
        ensure!(
            GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut server) != 0
                && server == pid
                && WaitForSingleObject(raw, 0) == WAIT_TIMEOUT,
            "Unexpected server"
        );
    }
    std::thread::spawn(move || {
        unsafe {
            WaitForSingleObject(parent.as_raw_handle(), INFINITE);
        }
        std::process::exit(0);
    });

    Ok(pipe)
}

fn send(pipe: &mut File, data: &[u8]) -> Result<()> {
    pipe.write_all(&u32::try_from(data.len())?.to_le_bytes())?;
    pipe.write_all(data)?;

    Ok(())
}
fn receive(pipe: &mut File, limit: u32) -> Result<Vec<u8>> {
    let mut size = [0; 4];
    pipe.read_exact(&mut size)?;

    let len = u32::from_le_bytes(size);
    ensure!(len <= limit, "Oversized message");

    let mut bytes = vec![0; len as usize];
    pipe.read_exact(&mut bytes)?;

    Ok(bytes)
}

pub fn ready() -> Result<()> {
    ensure!(
        CHANNEL.lock().unwrap().is_some(),
        "AuroraEngine is unavailable"
    );

    Ok(())
}

pub fn call(request: Request, bytes: &[u8]) -> Result<()> {
    stream(request, bytes, bytes.len() as u64)
}

pub fn stream(request: Request, source: impl Read, size: u64) -> Result<()> {
    let mut channel = CHANNEL.lock().unwrap();
    let pipe = channel.as_mut().context("AuroraEngine is unavailable")?;

    let header = serde_json::to_vec(&request)?;
    ensure!(header.len() <= 1024 * 1024, "Request too large");

    let reply = (|| {
        send(pipe, &header)?;
        pipe.write_all(&size.to_le_bytes())?;
        ensure!(
            io::copy(&mut source.take(size), pipe)? == size,
            "Incomplete source file"
        );
        receive(pipe, 1024 * 1024)
    })()
    .inspect_err(|_| {
        channel.take();
    })?;
    ensure!(reply.is_empty(), "{}", String::from_utf8_lossy(&reply));

    Ok(())
}

pub fn serve(mut pipe: File, apply: fn(Request, &mut dyn Read) -> Result<()>) -> Result<()> {
    loop {
        let request = serde_json::from_slice(&receive(&mut pipe, 1024 * 1024)?)?;

        let mut size = [0; 8];
        pipe.read_exact(&mut size)?;
        let mut data = (&mut pipe).take(u64::from_le_bytes(size));

        let error = apply(request, &mut data)
            .err()
            .map(|e| format!("{e:#}"))
            .unwrap_or_default();

        io::copy(&mut data, &mut io::sink())?;
        ensure!(data.limit() == 0, "Interrupted transfer");

        send(&mut pipe, error.as_bytes())?;
    }
}

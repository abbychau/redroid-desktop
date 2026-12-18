use super::EXIT_APP;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::path::PathBuf;
use std::sync::mpsc::{self, Sender};
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{
    ERROR_NO_DATA, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, HWND, LocalFree,
};
use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FlushFileBuffers, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_REJECT_REMOTE_CLIENTS,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_APP};
use windows::core::{Error, HRESULT, PCWSTR, PWSTR};

pub const DEVICE_COMMAND: u32 = WM_APP + 3;

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum Request {
    Status,
    Refresh,
    Start,
    Stop,
    Restart,
    Show,
    Hide,
    Close,
    Resolution {
        size: String,
    },
    DisplayScale {
        percent: u32,
    },
    Rotate {
        mode: String,
    },
    Install {
        path: PathBuf,
    },
    Key {
        key: String,
    },
    Tap {
        x: u32,
        y: u32,
    },
    Swipe {
        x: u32,
        y: u32,
        to_x: u32,
        to_y: u32,
        millis: u32,
    },
    Text {
        text: String,
    },
    Screenshot,
    WindowScreenshot,
    ClipboardToAndroid,
    ClipboardToWindows,
}

pub struct Reply {
    pub state: Value,
    pub image: Vec<u8>,
    pub close: bool,
}

pub struct Envelope {
    pub request: Request,
    pub reply: Sender<Result<Reply>>,
}

pub fn listen(window: HWND, sender: Sender<Envelope>) -> Result<()> {
    let pipe = create_pipe()?;
    let window = window.0 as isize;
    thread::Builder::new()
        .name("redroid-desktop-remote".into())
        .spawn(move || {
            let mut pipe = File::from(pipe);
            let handle = HANDLE(std::os::windows::io::AsRawHandle::as_raw_handle(&pipe));
            loop {
                if let Err(error) = unsafe { ConnectNamedPipe(handle, None) } {
                    if error.code() == HRESULT::from_win32(ERROR_NO_DATA.0) {
                        let _ = unsafe { DisconnectNamedPipe(handle) };
                        continue;
                    }
                    if error.code() != HRESULT::from_win32(ERROR_PIPE_CONNECTED.0) {
                        break;
                    }
                }
                let outcome = dispatch(&mut pipe, HWND(window as _), &sender);
                let close = outcome.as_ref().is_ok_and(|reply| reply.close);
                let sent = respond(&mut pipe, outcome).is_ok();
                unsafe {
                    let _ = FlushFileBuffers(handle);
                    let _ = DisconnectNamedPipe(handle);
                    if close && sent {
                        let _ =
                            PostMessageW(Some(HWND(window as _)), EXIT_APP, WPARAM(0), LPARAM(0));
                    }
                }
            }
        })?;
    Ok(())
}

fn dispatch(pipe: &mut File, window: HWND, sender: &Sender<Envelope>) -> Result<Reply> {
    let mut line = String::new();
    BufReader::new(pipe).take(32_768).read_line(&mut line)?;
    ensure!(
        line.ends_with('\n'),
        "Remote request is missing or too large."
    );
    let request = serde_json::from_str(&line).context("Invalid remote request.")?;
    let (reply, response) = mpsc::channel();
    sender.send(Envelope { request, reply })?;
    unsafe { PostMessageW(Some(window), DEVICE_COMMAND, WPARAM(0), LPARAM(0))? };
    response
        .recv_timeout(Duration::from_secs(300))
        .context("The desktop did not reply.")?
}

fn respond(pipe: &mut File, outcome: Result<Reply>) -> Result<()> {
    match outcome {
        Ok(reply) => {
            serde_json::to_writer(
                &mut *pipe,
                &json!({
                    "ok": true,
                    "state": reply.state,
                    "bytes": reply.image.len(),
                }),
            )?;
            pipe.write_all(b"\n")?;
            pipe.write_all(&reply.image)?;
        }
        Err(error) => {
            serde_json::to_writer(
                &mut *pipe,
                &json!({
                    "ok": false,
                    "error": format!("{error:#}"),
                    "bytes": 0,
                }),
            )?;
            pipe.write_all(b"\n")?;
        }
    }
    Ok(())
}

fn create_pipe() -> Result<OwnedHandle> {
    let name = format!(r"\\.\pipe\redroid-desktop-{}", std::process::id());
    let name = super::wide(&name);
    let sddl = super::wide(&format!("D:P(A;;GA;;;{})", user_sid()?));
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(sddl.as_ptr()),
            1,
            &mut descriptor,
            None,
        )?;
        let attrs = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            ..Default::default()
        };
        let pipe = CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS,
            1,
            65_536,
            32_768,
            0,
            Some(&attrs),
        );
        let result = if pipe.is_invalid() {
            Err(Error::from_win32().into())
        } else {
            Ok(OwnedHandle::from_raw_handle(pipe.0))
        };
        LocalFree(Some(HLOCAL(descriptor.0)));
        result
    }
}

fn user_sid() -> Result<String> {
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        let _token = OwnedHandle::from_raw_handle(token.0);
        let mut size = 0;
        let _ = GetTokenInformation(token, TokenUser, None, 0, &mut size);
        ensure!(
            size >= size_of::<TOKEN_USER>() as u32,
            "Could not read Windows user SID."
        );
        let mut buffer = vec![0usize; (size as usize).div_ceil(size_of::<usize>())];
        GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            size,
            &mut size,
        )?;
        let user = &*buffer.as_ptr().cast::<TOKEN_USER>();
        let mut sid = PWSTR::null();
        ConvertSidToStringSidW(user.User.Sid, &mut sid)?;
        let result = sid.to_string();
        LocalFree(Some(HLOCAL(sid.0.cast())));
        Ok(result?)
    }
}

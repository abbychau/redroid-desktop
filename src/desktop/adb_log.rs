use super::form::{Controls, run_dialog, size_dialog};
use crate::backend::{Backend, Config};
use anyhow::{Context, Result, ensure};
use std::cell::RefCell;
use std::sync::{Arc, mpsc};
use std::thread;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{ANSI_FIXED_FONT, GetStockObject};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{EM_SCROLLCARET, EM_SETSEL};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

const DETAIL: i32 = 201;
const LOG: i32 = 202;
const REFRESH: i32 = 203;
const CLOSE: i32 = IDCANCEL.0;
const LOAD_TIMER: usize = 1;

struct LogDialog {
    instance: HINSTANCE,
    backend: Arc<Backend>,
    config: Config,
    endpoint: String,
    controls: Option<Controls>,
    reading: Option<mpsc::Receiver<Result<String>>>,
    error: Option<anyhow::Error>,
}

pub(super) fn show(
    owner: HWND,
    backend: Arc<Backend>,
    config: Config,
    endpoint: String,
) -> Result<()> {
    let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
    let state = RefCell::new(LogDialog {
        instance,
        backend,
        config,
        endpoint,
        controls: None,
        reading: None,
        error: None,
    });
    run_dialog(
        owner,
        instance,
        true,
        Some(dialog_proc),
        LPARAM(&state as *const RefCell<LogDialog> as isize),
    )?;
    state.into_inner().error.map_or(Ok(()), Err)
}

impl LogDialog {
    fn start_read(&mut self) -> Result<()> {
        let Some(c) = &self.controls else {
            return Ok(());
        };
        if self.reading.is_some() {
            return Ok(());
        }
        let backend = self.backend.clone();
        let config = self.config.clone();
        let endpoint = self.endpoint.clone();
        let (send, reading) = mpsc::channel();
        thread::Builder::new()
            .spawn(move || {
                let result = backend.adb_log(&config, &endpoint);
                let _ = send.send(result);
            })
            .context("無法開始讀取日誌。")?;
        self.reading = Some(reading);
        c.set(DETAIL, &format!("{}  ·  正在讀取…", self.target()));
        let _ = unsafe { EnableWindow(c.get(REFRESH), false) };
        Ok(())
    }

    fn target(&self) -> &str {
        &self.endpoint
    }

    fn poll(&mut self) {
        let Some(reading) = &self.reading else { return };
        let result = match reading.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => return,
            Err(mpsc::TryRecvError::Disconnected) => Err(anyhow::anyhow!("日誌讀取已中斷。")),
        };
        self.reading = None;
        if let Some(c) = &self.controls {
            let _ = unsafe { EnableWindow(c.get(REFRESH), true) };
            match result {
                Ok(text) => {
                    c.set(DETAIL, self.target());
                    c.set(LOG, &text.lines().collect::<Vec<_>>().join("\r\n"));
                    c.send(LOG, EM_SETSEL, i32::MAX as usize, i32::MAX as isize);
                    c.send(LOG, EM_SCROLLCARET, 0, 0);
                }
                Err(error) => {
                    c.set(DETAIL, &format!("{}  ·  讀取失敗", self.target()));
                    c.set(LOG, &format!("{error:#}"));
                }
            }
        }
    }
}

unsafe extern "system" fn dialog_proc(
    window: HWND,
    kind: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> isize {
    if kind == WM_INITDIALOG {
        unsafe { SetWindowLongPtrW(window, GWLP_USERDATA, lparam.0) };
    }
    let data = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const RefCell<LogDialog>;
    let Some(data) = (unsafe { data.as_ref() }) else {
        return 0;
    };
    let Ok(mut state) = data.try_borrow_mut() else {
        return 0;
    };
    match kind {
        WM_INITDIALOG => match create(window, state.instance) {
            Ok(c) => {
                state.controls = Some(c);
                if let Err(error) = state.start_read() {
                    state.error = Some(error);
                    let _ = unsafe { EndDialog(window, 0) };
                }
            }
            Err(error) => {
                state.error = Some(error);
                let _ = unsafe { EndDialog(window, 0) };
            }
        },
        WM_SIZE => {
            if let Some(c) = &state.controls {
                layout(c);
            }
        }
        WM_GETMINMAXINFO => {
            if let Some(c) = &state.controls {
                let info = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
                info.ptMinTrackSize.x = c.scale(370);
                info.ptMinTrackSize.y = c.scale(220);
            }
        }
        WM_TIMER if wparam.0 == LOAD_TIMER => state.poll(),
        WM_COMMAND if (wparam.0 >> 16) as u32 == BN_CLICKED => match (wparam.0 & 0xffff) as i32 {
            REFRESH => {
                if let Err(error) = state.start_read()
                    && let Some(c) = &state.controls
                {
                    c.set(DETAIL, &format!("{error:#}"));
                }
            }
            CLOSE => {
                let _ = unsafe { EndDialog(window, 0) };
            }
            _ => return 0,
        },
        WM_CLOSE => {
            let _ = unsafe { EndDialog(window, 0) };
        }
        _ => return 0,
    }
    1
}

fn create(window: HWND, instance: HINSTANCE) -> Result<Controls> {
    let c = Controls::new(window, instance);
    unsafe {
        SetWindowTextW(window, w!("ADB 日誌"))?;
    }
    c.create(
        DETAIL,
        w!("STATIC"),
        "",
        WINDOW_STYLE(0),
        WINDOW_EX_STYLE(0),
    )?;
    c.create(
        LOG,
        w!("EDIT"),
        "",
        WS_TABSTOP
            | WS_VSCROLL
            | WS_HSCROLL
            | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOHSCROLL) as u32),
        WS_EX_CLIENTEDGE,
    )?;
    c.send(
        LOG,
        WM_SETFONT,
        unsafe { GetStockObject(ANSI_FIXED_FONT) }.0 as usize,
        0,
    );
    c.button(REFRESH, "重新整理(&R)")?;
    c.button(CLOSE, "關閉")?;
    size_dialog(&c, 680, 380)?;
    layout(&c);
    ensure!(
        unsafe { SetTimer(Some(window), LOAD_TIMER, 140, None) } != 0,
        "無法啟動日誌更新計時器。"
    );
    Ok(c)
}

fn layout(c: &Controls) {
    let mut area = RECT::default();
    if unsafe { GetClientRect(c.window, &mut area) }.is_err() {
        return;
    }
    let margin = c.scale(10);
    let top = c.scale(34);
    let bottom = area.bottom - c.scale(34);
    c.place_pixels(DETAIL, margin, margin, area.right - 2 * margin, c.scale(22));
    c.place_pixels(
        LOG,
        margin,
        top,
        area.right - 2 * margin,
        bottom - top - c.scale(6),
    );
    c.place_pixels(
        REFRESH,
        (area.right - c.scale(180)).max(margin),
        bottom,
        c.scale(86),
        c.scale(24),
    );
    c.place_pixels(
        CLOSE,
        (area.right - c.scale(84)).max(margin + c.scale(92)),
        bottom,
        c.scale(74),
        c.scale(24),
    );
}

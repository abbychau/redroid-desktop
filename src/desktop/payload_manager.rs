use super::form::{Controls, run_dialog, size_dialog};
use crate::payload;
use anyhow::{Context, Result};
use std::cell::RefCell;
use std::fs;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::SS_LEFT;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

const INFO: i32 = 100;
const HINT: i32 = 101;
const REPAIR: i32 = 102;
const CLOSE: i32 = IDCANCEL.0;

struct Manager {
    instance: HINSTANCE,
    controls: Option<Controls>,
    message: Option<String>,
}

pub fn show(owner: HWND) -> Result<()> {
    let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
    let state = RefCell::new(Manager {
        instance,
        controls: None,
        message: None,
    });
    run_dialog(
        owner,
        instance,
        false,
        Some(dialog_proc),
        LPARAM(&state as *const RefCell<Manager> as isize),
    )
    .context("無法開啟執行期資源資訊。")?;
    Ok(())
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
    let data = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const RefCell<Manager>;
    let Some(data) = (unsafe { data.as_ref() }) else {
        return 0;
    };
    let Ok(mut state) = data.try_borrow_mut() else {
        return 0;
    };
    match kind {
        WM_INITDIALOG => {
            let text = state.info_text();
            match create(window, state.instance, &text) {
                Ok(c) => state.controls = Some(c),
                Err(_) => {
                    let _ = unsafe { EndDialog(window, 0) };
                }
            }
            1
        }
        WM_COMMAND if (wparam.0 >> 16) as u32 == BN_CLICKED => {
            let id = (wparam.0 & 0xffff) as i32;
            if state.controls.is_none() {
                return 0;
            }
            match id {
                REPAIR => {
                    state.message = Some(match payload::repair() {
                        Ok(path) => format!("已重新解壓執行期資源：\n{}", path.display()),
                        Err(error) => format!("重新解壓失敗：\n{error:#}"),
                    });
                    let text = state.info_text();
                    if let Some(c) = &state.controls {
                        c.set(INFO, &text);
                    }
                }
                CLOSE => {
                    let _ = unsafe { EndDialog(window, 0) };
                }
                _ => return 0,
            }
            1
        }
        WM_CLOSE => {
            let _ = unsafe { EndDialog(window, 0) };
            1
        }
        _ => 0,
    }
}

impl Manager {
    fn info_text(&self) -> String {
        let base = payload::base_dir()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|error| format!("無法取得目錄：{error:#}"));
        let target = payload::base_dir()
            .map(|path| path.join(payload::VERSION))
            .ok();
        let ready = target
            .as_ref()
            .is_some_and(|path| fs::read_to_string(path.join(".ready")).is_ok());
        let status = if ready {
            "已解壓，可供 WHPX 使用"
        } else if target.as_ref().is_some_and(|path| path.exists()) {
            "資源目錄存在但未完成，請按重新解壓"
        } else {
            "尚未解壓，下次使用時會自動解壓"
        };
        let mut text = format!(
            "內嵌資源版本：{}\n資源目錄：{}\n狀態：{}\n\n內含 Windows host gfxstream DLL 與 Android guest gfxstream 驅動。",
            payload::VERSION,
            base,
            status
        );
        if let Some(message) = &self.message {
            text.push_str("\n\n");
            text.push_str(message);
        }
        text
    }
}

fn create(window: HWND, instance: HINSTANCE, text: &str) -> Result<Controls> {
    let c = Controls::new(window, instance);
    unsafe { SetWindowTextW(window, w!("執行期資源"))? };
    c.create(
        INFO,
        w!("STATIC"),
        text,
        WINDOW_STYLE(SS_LEFT.0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(INFO, 16, 14, 448, 150);
    c.create(
        HINT,
        w!("STATIC"),
        "「重新解壓／修復」會刪除目前版本的解壓目錄，重新從執行檔內嵌封存還原；不影響設定或 VM 磁碟。",
        WINDOW_STYLE(SS_LEFT.0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(HINT, 16, 170, 448, 36);
    c.button(REPAIR, "重新解壓／修復(&R)")?;
    c.place(REPAIR, 250, 214, 122, 26);
    c.button(CLOSE, "關閉")?;
    c.place(CLOSE, 380, 214, 84, 26);
    size_dialog(&c, 480, 254)?;
    Ok(c)
}

use super::form::{Controls, run_dialog, size_dialog};
use crate::backend::{Backend, Config, WhpxProfile};
use crate::payload;
use crate::sidecar::{self, InstallMode, Progress};
use anyhow::{Context, Result, anyhow};
use std::cell::RefCell;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use windows::Win32::Foundation::{FreeLibrary, HINSTANCE, HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::SystemServices::SS_LEFT;
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{s, w};

const INFO: i32 = 100;
const CHECKS: i32 = 101;
const STATUS: i32 = 102;
const RECHECK: i32 = 110;
const REPAIR: i32 = 111;
const OPEN_SIDECAR: i32 = 112;
const OPEN_WHPX: i32 = 113;
const CANCEL_OP: i32 = 114;
const CLOSE: i32 = IDCANCEL.0;
const TIMER: usize = 1;

pub(super) enum Action {
    OpenSidecarManager,
    OpenWhpxManager,
}

enum WorkerMessage {
    Progress(Progress),
    Done(std::result::Result<String, String>),
}

struct Manager {
    instance: HINSTANCE,
    config: Config,
    backend: Arc<Backend>,
    controls: Option<Controls>,
    task: Option<mpsc::Receiver<WorkerMessage>>,
    cancel: Option<Arc<AtomicBool>>,
    outcome: Option<Action>,
    status: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CheckLevel {
    Ok,
    Warn,
    Fail,
}

impl CheckLevel {
    fn label(self) -> &'static str {
        match self {
            Self::Ok => "通過",
            Self::Warn => "注意",
            Self::Fail => "需處理",
        }
    }
}

struct Check {
    level: CheckLevel,
    title: &'static str,
    detail: String,
}

pub(super) fn show(owner: HWND, config: &Config, backend: Arc<Backend>) -> Result<Option<Action>> {
    let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
    let state = RefCell::new(Manager {
        instance,
        config: config.clone(),
        backend,
        controls: None,
        task: None,
        cancel: None,
        outcome: None,
        status: "按「一鍵修復」會重新解壓內嵌圖形成品，並依已記錄的 manifest 驗證／修復 sidecar。"
            .into(),
    });
    run_dialog(
        owner,
        instance,
        false,
        Some(dialog_proc),
        LPARAM(&state as *const RefCell<Manager> as isize),
    )
    .context("無法開啟系統檢查與修復。")?;
    Ok(state.into_inner().outcome)
}

impl Manager {
    fn update_checks(&self) {
        let Some(c) = &self.controls else {
            return;
        };
        let checks = gather_checks(&self.config, &self.backend);
        let ok = checks
            .iter()
            .filter(|check| check.level == CheckLevel::Ok)
            .count();
        let warn = checks
            .iter()
            .filter(|check| check.level == CheckLevel::Warn)
            .count();
        let fail = checks
            .iter()
            .filter(|check| check.level == CheckLevel::Fail)
            .count();
        let mut text = format!("檢查結果：{ok} 項通過，{warn} 項注意，{fail} 項需處理。");
        for check in checks {
            let detail = check
                .detail
                .lines()
                .map(|line| format!("  {line}"))
                .collect::<Vec<_>>()
                .join("\r\n");
            text.push_str(&format!(
                "\r\n\r\n[{}] {}\r\n{}",
                check.level.label(),
                check.title,
                detail
            ));
        }
        c.set(CHECKS, &text);
    }

    fn set_status(&self, text: &str) {
        if let Some(c) = &self.controls {
            c.set(STATUS, text);
        }
    }

    fn set_busy(&self, busy: bool) {
        if let Some(c) = &self.controls {
            unsafe {
                let _ = EnableWindow(c.get(RECHECK), !busy);
                let _ = EnableWindow(c.get(REPAIR), !busy);
                let _ = EnableWindow(c.get(OPEN_SIDECAR), !busy);
                let _ = EnableWindow(c.get(OPEN_WHPX), !busy);
                let _ = EnableWindow(c.get(CANCEL_OP), busy);
                let _ = EnableWindow(c.get(CLOSE), !busy);
            }
        }
    }

    fn begin_repair(&mut self) {
        if self.task.is_some() {
            return;
        }
        self.set_busy(true);
        self.set_status("準備執行一鍵修復…");
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        let (sender, receiver) = mpsc::channel();
        self.task = Some(receiver);
        let _ = thread::Builder::new()
            .name("system-repair".into())
            .spawn(move || {
                let mut progress = |event: Progress| {
                    let _ = sender.send(WorkerMessage::Progress(event));
                };
                let result =
                    repair_all(&cancel, &mut progress).map_err(|error| format!("{error:#}"));
                let _ = sender.send(WorkerMessage::Done(result));
            });
    }

    fn poll(&mut self) {
        loop {
            let message = match self.task.as_ref() {
                Some(receiver) => match receiver.try_recv() {
                    Ok(message) => message,
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        WorkerMessage::Done(Err("背景工作意外結束。".into()))
                    }
                },
                None => break,
            };
            match message {
                WorkerMessage::Progress(event) => {
                    let text = if event.total > 0 {
                        format!(
                            "{}　{} / {}（{}%）",
                            event.phase,
                            sidecar::format_bytes(event.current.min(event.total)),
                            sidecar::format_bytes(event.total),
                            ((event.current.min(event.total) as u128 * 100) / event.total as u128)
                        )
                    } else {
                        event.phase
                    };
                    self.set_status(&text);
                }
                WorkerMessage::Done(result) => {
                    self.task = None;
                    self.cancel = None;
                    self.set_busy(false);
                    self.update_checks();
                    match result {
                        Ok(message) => self.set_status(&message),
                        Err(error) if error.contains("已取消") => self.set_status("已取消。"),
                        Err(error) => self.set_status(&format!("操作失敗：{error}")),
                    }
                }
            }
        }
    }
}

fn repair_all(cancel: &AtomicBool, progress: &mut dyn FnMut(Progress)) -> Result<String> {
    progress(Progress {
        phase: "重新解壓內嵌執行期資源".into(),
        current: 0,
        total: 0,
    });
    payload::repair().context("修復執行期資源失敗")?;
    let mut notes = vec!["已重新解壓內嵌執行期資源。".to_owned()];
    match repair_sidecar(cancel, progress) {
        Ok(note) => notes.push(note),
        Err(error) => {
            return Err(anyhow!(
                "已重新解壓內嵌執行期資源，但 sidecar 修復失敗：{error:#}"
            ));
        }
    }
    Ok(notes.join("\n"))
}

fn repair_sidecar(cancel: &AtomicBool, progress: &mut dyn FnMut(Progress)) -> Result<String> {
    let state = sidecar::load_state().context("無法讀取 sidecar 狀態")?;
    if state.root.trim().is_empty() || state.components.is_empty() {
        return Ok("沒有 sidecar 安裝紀錄，已略過 sidecar 修復。".into());
    }
    if state.manifest_source.trim().is_empty() {
        return Ok(
            "sidecar 安裝紀錄沒有 manifest 來源，已略過 sidecar 修復；請用「WHPX 執行環境下載」重新載入 manifest。"
                .into(),
        );
    }
    let root = PathBuf::from(state.root.trim());
    if !root.is_absolute() {
        return Err(anyhow!("sidecar 安裝目錄不是完整路徑：{}", root.display()));
    }
    let source = state.manifest_source.clone();
    progress(Progress {
        phase: "載入 sidecar manifest".into(),
        current: 0,
        total: 0,
    });
    let (manifest, _) = sidecar::load_manifest(&source, cancel, progress)
        .context("重新載入 sidecar manifest 失敗")?;
    progress(Progress {
        phase: "驗證並修復 WHPX sidecar".into(),
        current: 0,
        total: 0,
    });
    let repaired = sidecar::install_manifest(
        &manifest,
        &source,
        &root,
        InstallMode::Repair,
        cancel,
        progress,
    )?;
    Ok(format!(
        "已驗證並修復 WHPX sidecar（版本 {}）。",
        repaired.manifest_version
    ))
}

fn gather_checks(config: &Config, backend: &Backend) -> Vec<Check> {
    let mut checks = Vec::new();
    checks.push(match whpx_availability() {
        Ok(()) => Check {
            level: CheckLevel::Ok,
            title: "Windows WHPX／虛擬化",
            detail: "WinHvPlatform.dll 可用，Windows Hypervisor Platform 已啟用。".into(),
        },
        Err(error) => Check {
            level: CheckLevel::Fail,
            title: "Windows WHPX／虛擬化",
            detail: error,
        },
    });
    checks.push(check_profile(config));
    checks.push(check_vm_settings(config));
    checks.push(check_tools(config, backend));
    checks.push(check_payload());
    checks.push(check_sidecar(config));
    checks.push(check_disk_space(config));
    checks
}

fn whpx_availability() -> std::result::Result<(), String> {
    unsafe {
        let module = LoadLibraryW(w!("WinHvPlatform.dll"))
            .map_err(|error| format!("找不到或無法載入 WinHvPlatform.dll：{error}"))?;
        let result = (|| {
            let symbol = GetProcAddress(module, s!("WHvGetCapability"))
                .ok_or_else(|| "WinHvPlatform.dll 中找不到 WHvGetCapability。".to_owned())?;
            let function: unsafe extern "system" fn(u32, *mut c_void, u32, *mut u32) -> i32 =
                std::mem::transmute(symbol);
            let mut present: i32 = 0;
            let mut written: u32 = 0;
            let status = function(
                0,
                (&mut present as *mut i32).cast(),
                std::mem::size_of::<i32>() as u32,
                &mut written,
            );
            if status >= 0 && present != 0 {
                Ok(())
            } else {
                Err(
                    "Windows Hypervisor Platform 目前不可用；請確認已啟用 WHPX 與硬體虛擬化。"
                        .into(),
                )
            }
        })();
        let _ = FreeLibrary(module);
        result
    }
}

fn check_profile(config: &Config) -> Check {
    let path_text = config.gfxstream_profile.trim();
    if path_text.is_empty() {
        return Check {
            level: CheckLevel::Fail,
            title: "WHPX 設定檔",
            detail: "尚未設定 WHPX 設定檔。請從「WHPX 執行環境下載」下載／匯入，或於「WHPX 設定管理」建立設定檔。".into(),
        };
    }
    let path = Path::new(path_text);
    if !path.is_absolute() {
        return Check {
            level: CheckLevel::Fail,
            title: "WHPX 設定檔",
            detail: format!("WHPX 設定檔路徑需為完整路徑：{path_text}"),
        };
    }
    match WhpxProfile::read(path).and_then(|profile| {
        profile.validate(path)?;
        Ok(profile)
    }) {
        Ok(profile) => Check {
            level: CheckLevel::Ok,
            title: "WHPX 設定檔",
            detail: format!(
                "設定檔：{}\n磁碟：{}\n核心：{}\n容器：{}",
                path.display(),
                profile.disk.display(),
                profile.kernel.display(),
                if profile.guest_container.trim().is_empty() {
                    "redroid（預設）"
                } else {
                    &profile.guest_container
                }
            ),
        },
        Err(error) => Check {
            level: CheckLevel::Fail,
            title: "WHPX 設定檔",
            detail: format!("{error:#}"),
        },
    }
}

fn check_vm_settings(config: &Config) -> Check {
    let mut problems = Vec::new();
    if !(2048..=65536).contains(&config.memory_mib) {
        problems.push("記憶體需為 2048–65536 MiB".to_owned());
    }
    if config.cpus.is_some_and(|cpus| !(1..=64).contains(&cpus)) {
        problems.push("vCPU 數需為 1–64，或留空使用預設值".to_owned());
    }
    if !matches!(config.refresh_rate_hz, None | Some(30 | 60)) {
        problems.push("WHPX 更新率需為 30 或 60 Hz".to_owned());
    }
    if config
        .whpx_storage_gib
        .is_some_and(|size| !(12..=1024).contains(&size))
    {
        problems.push("儲存容量需為 12–1024 GiB".to_owned());
    }
    if !matches!(config.preview_max_fps, None | Some(30 | 60)) {
        problems.push("預覽上限需為 30 或 60 FPS".to_owned());
    }
    if config
        .preview_max_size
        .is_some_and(|size| size != 0 && !(200..=3840).contains(&size))
    {
        problems.push("預覽長邊需為 200–3840 像素，或 0 使用原始解析度".to_owned());
    }
    if config.ssh_port < 1024 || config.adb_port < 1024 || config.ssh_port == config.adb_port {
        problems.push("SSH 與 ADB 連接埠需不同且介於 1024–65535".to_owned());
    }
    if problems.is_empty() {
        Check {
            level: CheckLevel::Ok,
            title: "VM 參數與連接埠",
            detail: format!(
                "SSH {}／ADB {}；{} MiB RAM、{} vCPU；更新率：{}",
                config.ssh_port,
                config.adb_port,
                config.memory_mib,
                config.effective_cpus(),
                config
                    .refresh_rate_hz
                    .map(|hz| format!("{hz} Hz"))
                    .unwrap_or_else(|| "沿用客體".into())
            ),
        }
    } else {
        Check {
            level: CheckLevel::Fail,
            title: "VM 參數與連接埠",
            detail: problems.join("\n"),
        }
    }
}

fn check_tools(config: &Config, backend: &Backend) -> Check {
    let adb = backend.adb_tool(config);
    let scrcpy = backend.scrcpy_tool(config);
    match (adb, scrcpy) {
        (Ok(adb), Ok(scrcpy)) => Check {
            level: CheckLevel::Ok,
            title: "ADB／scrcpy 工具",
            detail: format!("ADB：{}\nscrcpy：{}", adb.display(), scrcpy.display()),
        },
        (adb, scrcpy) => {
            let mut lines = Vec::new();
            match adb {
                Ok(path) => lines.push(format!("ADB：{}", path.display())),
                Err(error) => lines.push(format!("ADB：{error:#}")),
            }
            match scrcpy {
                Ok(path) => lines.push(format!("scrcpy：{}", path.display())),
                Err(error) => lines.push(format!("scrcpy：{error:#}")),
            }
            Check {
                level: CheckLevel::Fail,
                title: "ADB／scrcpy 工具",
                detail: lines.join("\n"),
            }
        }
    }
}

fn check_payload() -> Check {
    match payload::check() {
        Ok(check) if check.ready && check.missing.is_empty() => Check {
            level: CheckLevel::Ok,
            title: "內嵌執行期資源",
            detail: format!(
                "版本 {}，已解壓至 {}。",
                check.version,
                check.target.display()
            ),
        },
        Ok(check) => Check {
            level: CheckLevel::Fail,
            title: "內嵌執行期資源",
            detail: format!(
                "版本 {} 尚未完整解壓（缺 {} 個檔案）；請執行一鍵修復。\n目標目錄：{}",
                check.version,
                check.missing.len(),
                check.target.display()
            ),
        },
        Err(error) => Check {
            level: CheckLevel::Fail,
            title: "內嵌執行期資源",
            detail: format!("無法檢查執行期資源：{error:#}"),
        },
    }
}

fn check_sidecar(_config: &Config) -> Check {
    let state = match sidecar::load_state() {
        Ok(state) => state,
        Err(error) => {
            return Check {
                level: CheckLevel::Fail,
                title: "WHPX sidecar 執行環境",
                detail: format!("無法讀取 sidecar 狀態：{error:#}"),
            };
        }
    };
    if state.root.trim().is_empty() && state.components.is_empty() {
        return Check {
            level: CheckLevel::Warn,
            title: "WHPX sidecar 執行環境",
            detail: "尚未透過 sidecar 下載器安裝；若使用既有 WHPX 資料夾或自製設定檔可略過。"
                .into(),
        };
    }
    let root = Path::new(state.root.trim());
    let mut total = 0usize;
    let mut missing = 0usize;
    let mut wrong_size = 0usize;
    for component in state.components.values() {
        for file in &component.files {
            total += 1;
            let valid_path = sidecar::safe_relative_path(&file.path).ok();
            match valid_path.map(|relative| root.join(relative)) {
                Some(path) => match std::fs::metadata(&path) {
                    Ok(metadata) if metadata.is_file() => {
                        if file.size > 0 && metadata.len() != file.size {
                            wrong_size += 1;
                        }
                    }
                    _ => missing += 1,
                },
                None => missing += 1,
            }
        }
    }
    if missing > 0 || wrong_size > 0 {
        let hint = if state.manifest_source.trim().is_empty() {
            "沒有 manifest 來源，無法自動修復。"
        } else {
            "可執行一鍵修復。"
        };
        return Check {
            level: CheckLevel::Fail,
            title: "WHPX sidecar 執行環境",
            detail: format!(
                "安裝目錄 {}：共 {} 個檔案，{} 個缺失、{} 個大小不符。{}",
                root.display(),
                total,
                missing,
                wrong_size,
                hint
            ),
        };
    }
    if !sidecar::profile_path(root).is_file() {
        return Check {
            level: CheckLevel::Warn,
            title: "WHPX sidecar 執行環境",
            detail: format!(
                "{} 個 sidecar 檔案完整（版本 {}），但 {} 中沒有 profile.json。",
                total,
                if state.manifest_version.is_empty() {
                    "未知"
                } else {
                    &state.manifest_version
                },
                root.display()
            ),
        };
    }
    Check {
        level: CheckLevel::Ok,
        title: "WHPX sidecar 執行環境",
        detail: format!(
            "{} 個檔案完整（版本 {}）；目錄：{}",
            total,
            state.manifest_version,
            root.display()
        ),
    }
}

fn check_disk_space(config: &Config) -> Check {
    let probe = sidecar::load_state()
        .ok()
        .map(|state| PathBuf::from(state.root.trim()))
        .filter(|path| !path.as_os_str().is_empty() && path.is_absolute())
        .or_else(|| {
            Path::new(config.gfxstream_profile.trim())
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .map(Path::to_path_buf)
        })
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."));
    match sidecar::available_space(&probe) {
        Some(bytes) if bytes >= 5 * 1024 * 1024 * 1024 => Check {
            level: CheckLevel::Ok,
            title: "磁碟空間",
            detail: format!(
                "{} 可用空間約 {}。",
                probe.display(),
                sidecar::format_bytes(bytes)
            ),
        },
        Some(bytes) if bytes >= 1024 * 1024 * 1024 => Check {
            level: CheckLevel::Warn,
            title: "磁碟空間",
            detail: format!(
                "{} 可用空間約 {}，可能不足以更新大型 sidecar。",
                probe.display(),
                sidecar::format_bytes(bytes)
            ),
        },
        Some(bytes) => Check {
            level: CheckLevel::Fail,
            title: "磁碟空間",
            detail: format!(
                "{} 可用空間僅 {}。",
                probe.display(),
                sidecar::format_bytes(bytes)
            ),
        },
        None => Check {
            level: CheckLevel::Warn,
            title: "磁碟空間",
            detail: format!("無法查詢 {} 的可用空間。", probe.display()),
        },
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
    let data = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const RefCell<Manager>;
    let Some(data) = (unsafe { data.as_ref() }) else {
        return 0;
    };
    let Ok(mut state) = data.try_borrow_mut() else {
        return 0;
    };
    match kind {
        WM_INITDIALOG => {
            match create(window, state.instance) {
                Ok(c) => {
                    c.set(STATUS, &state.status);
                    state.controls = Some(c);
                    state.update_checks();
                    state.set_busy(false);
                    unsafe {
                        let _ = SetTimer(Some(window), TIMER, 100, None);
                    }
                }
                Err(_) => {
                    let _ = unsafe { EndDialog(window, 0) };
                }
            }
            1
        }
        WM_TIMER if wparam.0 == TIMER => {
            state.poll();
            1
        }
        WM_DESTROY => {
            unsafe {
                let _ = KillTimer(Some(window), TIMER);
            }
            return 0;
        }
        WM_COMMAND if (wparam.0 >> 16) as u32 == BN_CLICKED => {
            let id = (wparam.0 & 0xffff) as i32;
            match id {
                RECHECK => {
                    state.update_checks();
                    state.set_status("已重新檢查。");
                }
                REPAIR => state.begin_repair(),
                OPEN_SIDECAR => {
                    if state.task.is_none() {
                        state.outcome = Some(Action::OpenSidecarManager);
                        let _ = unsafe { EndDialog(window, 1) };
                    }
                }
                OPEN_WHPX => {
                    if state.task.is_none() {
                        state.outcome = Some(Action::OpenWhpxManager);
                        let _ = unsafe { EndDialog(window, 1) };
                    }
                }
                CANCEL_OP => {
                    if let Some(cancel) = &state.cancel {
                        cancel.store(true, Ordering::Relaxed);
                        state.set_status("正在取消…");
                    }
                }
                CLOSE => {
                    if state.task.is_none() {
                        let _ = unsafe { EndDialog(window, 0) };
                    } else {
                        state.set_status("請先取消目前的修復作業。");
                    }
                }
                _ => return 0,
            }
            1
        }
        WM_CLOSE => {
            if state.task.is_none() {
                let _ = unsafe { EndDialog(window, 0) };
            } else {
                state.set_status("請先取消目前的修復作業。");
            }
            1
        }
        _ => 0,
    }
}

fn create(window: HWND, instance: HINSTANCE) -> Result<Controls> {
    let c = Controls::new(window, instance);
    unsafe { SetWindowTextW(window, w!("系統檢查與修復"))? };
    c.create(
        INFO,
        w!("STATIC"),
        "檢查 Windows WHPX、WHPX 設定檔、VM 參數、ADB／scrcpy 工具、內嵌圖形成品、sidecar 與磁碟空間。按「一鍵修復」會重新解壓內嵌圖形成品，並依已記錄的 manifest 驗證／修復缺失或損壞的 sidecar 檔案。",
        WINDOW_STYLE(SS_LEFT.0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(INFO, 14, 10, 672, 42);
    c.create(
        CHECKS,
        w!("EDIT"),
        "",
        WS_TABSTOP
            | WS_VSCROLL
            | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32),
        WS_EX_CLIENTEDGE,
    )?;
    c.place(CHECKS, 14, 58, 672, 272);
    c.create(
        STATUS,
        w!("STATIC"),
        "",
        WINDOW_STYLE(SS_LEFT.0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(STATUS, 14, 338, 672, 38);
    c.button(RECHECK, "重新檢查(&R)")?;
    c.place(RECHECK, 14, 386, 92, 26);
    c.button(REPAIR, "一鍵修復(&F)")?;
    c.place(REPAIR, 112, 386, 92, 26);
    c.button(OPEN_SIDECAR, "下載／匯入 WHPX(&D)…")?;
    c.place(OPEN_SIDECAR, 210, 386, 146, 26);
    c.button(OPEN_WHPX, "WHPX 設定管理(&X)…")?;
    c.place(OPEN_WHPX, 362, 386, 122, 26);
    c.button(CANCEL_OP, "取消")?;
    c.place(CANCEL_OP, 496, 386, 56, 26);
    c.button(CLOSE, "關閉")?;
    c.place(CLOSE, 604, 386, 82, 26);
    size_dialog(&c, 700, 430)?;
    Ok(c)
}

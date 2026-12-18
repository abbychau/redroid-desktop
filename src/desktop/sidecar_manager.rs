use super::form::{Controls, run_dialog, size_dialog};
use super::{FilePicker, pick_file};
use crate::backend::Config;
use crate::sidecar::{self, InstallMode, Progress, SidecarManifest, SidecarState};
use anyhow::{Context, Result};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::SS_LEFT;
use windows::Win32::UI::Controls::{PBM_SETPOS, PBM_SETRANGE32, PROGRESS_CLASSW};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

const INFO: i32 = 100;
const SOURCE_LABEL: i32 = 101;
const SOURCE: i32 = 102;
const BROWSE_SOURCE: i32 = 103;
const ROOT_LABEL: i32 = 104;
const ROOT: i32 = 105;
const BROWSE_ROOT: i32 = 106;
const COMPONENTS: i32 = 107;
const PROGRESS: i32 = 108;
const STATUS: i32 = 109;
const LOAD: i32 = 110;
const INSTALL: i32 = 111;
const REPAIR: i32 = 112;
const IMPORT: i32 = 113;
const CANCEL_OP: i32 = 114;
const ROLLBACK: i32 = 115;
const CLOSE: i32 = IDCANCEL.0;
const TIMER: usize = 1;

enum WorkerDone {
    Manifest(SidecarManifest),
    Installed {
        state: SidecarState,
        profile: Option<PathBuf>,
        first_boot_storage_gib: Option<u32>,
    },
    RolledBack {
        state: SidecarState,
        profile: Option<PathBuf>,
    },
    Imported(PathBuf),
}

pub struct InstalledSidecar {
    pub profile: PathBuf,
    pub first_boot_storage_gib: Option<u32>,
}

enum WorkerMessage {
    Progress(Progress),
    Done(std::result::Result<WorkerDone, String>),
}

struct Manager {
    instance: HINSTANCE,
    controls: Option<Controls>,
    source: String,
    root: String,
    manifest: Option<SidecarManifest>,
    state: SidecarState,
    task: Option<mpsc::Receiver<WorkerMessage>>,
    cancel: Option<Arc<AtomicBool>>,
    pending_install: bool,
    completed_profile: Option<PathBuf>,
    completed_storage_gib: Option<u32>,
    status: String,
}

pub fn show(owner: HWND, _initial: &Config) -> Result<Option<InstalledSidecar>> {
    let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
    let state = sidecar::load_state().unwrap_or_default();
    let source = if !state.manifest_source.trim().is_empty() {
        state.manifest_source.clone()
    } else {
        sidecar::DEFAULT_MANIFEST_URL.to_owned()
    };
    let root = if state.root.trim().is_empty() {
        sidecar::default_root()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_default()
    } else {
        state.root.clone()
    };
    let manager = RefCell::new(Manager {
        instance,
        controls: None,
        source,
        root,
        manifest: None,
        state,
        task: None,
        cancel: None,
        pending_install: false,
        completed_profile: None,
        completed_storage_gib: None,
        status: "請載入 manifest，或直接按「一鍵下載並設定」；若已有現成 WHPX 資料夾可按「從既有資料夾匯入」。".into(),
    });
    run_dialog(
        owner,
        instance,
        false,
        Some(dialog_proc),
        LPARAM(&manager as *const RefCell<Manager> as isize),
    )
    .context("無法開啟 WHPX 執行環境管理。")?;
    let manager = manager.into_inner();
    Ok(manager.completed_profile.map(|profile| InstalledSidecar {
        profile,
        first_boot_storage_gib: manager.completed_storage_gib,
    }))
}

impl Manager {
    fn update_components(&self) {
        let Some(c) = &self.controls else {
            return;
        };
        let root_text = c.value(ROOT);
        let root = Path::new(&root_text);
        let text = if let Some(manifest) = &self.manifest {
            let statuses = sidecar::inspect(manifest, root, &self.state);
            let mut lines = Vec::new();
            for status in statuses {
                let mark = if status.up_to_date {
                    "已安裝"
                } else if status.installed {
                    "已安裝／需更新"
                } else {
                    "未完成"
                };
                lines.push(format!(
                    "[{mark}] {} ({})  下載 {}  安裝後 {}\n  {}\n  {}",
                    status.id,
                    status.version,
                    sidecar::format_bytes(status.download_bytes),
                    sidecar::format_bytes(status.install_bytes),
                    if status.description.is_empty() {
                        "(無說明)"
                    } else {
                        &status.description
                    },
                    status.status
                ));
            }
            lines.push(format!("簽章：{}", sidecar::signature_summary(manifest)));
            if let Some(diff) = sidecar::version_diff_summary(manifest, &self.state) {
                lines.push(diff);
            }
            if let Some(previous) = &self.state.previous {
                lines.push(format!(
                    "可回復上一版：{}（按「回復上一版」）。",
                    if previous.manifest_version.is_empty() {
                        "(未知)"
                    } else {
                        &previous.manifest_version
                    }
                ));
            }
            if let Some(notes) = manifest
                .notes
                .as_deref()
                .map(str::trim)
                .filter(|notes| !notes.is_empty())
            {
                lines.push(format!("變更說明：{notes}"));
            }
            if let Some(storage_gib) = manifest
                .provisioning
                .as_ref()
                .and_then(|provisioning| provisioning.first_boot_storage_gib)
            {
                lines.push(format!(
                    "首次開機 provisioning：磁碟將擴容並配置為 {storage_gib} GiB。"
                ));
            }
            lines.join("\n")
        } else if !self.state.components.is_empty() {
            let mut lines = vec![format!(
                "已記錄的安裝版本：{}",
                if self.state.manifest_version.is_empty() {
                    "(未知)"
                } else {
                    &self.state.manifest_version
                }
            )];
            for (id, component) in &self.state.components {
                lines.push(format!(
                    "  {} ({})，{} 個檔案",
                    id,
                    component.version,
                    component.files.len()
                ));
            }
            if let Some(previous) = &self.state.previous {
                lines.push(format!(
                    "可回復上一版：{}",
                    if previous.manifest_version.is_empty() {
                        "(未知)"
                    } else {
                        &previous.manifest_version
                    }
                ));
            }
            lines.join("\n")
        } else {
            "尚未載入 manifest，也尚無安裝紀錄。".into()
        };
        c.set(COMPONENTS, &text);
    }

    fn update_info(&self) {
        let Some(c) = &self.controls else {
            return;
        };
        let profile = sidecar::profile_path(Path::new(&c.value(ROOT)));
        let text = format!(
            "從 manifest 下載並校驗 WHPX 大型 sidecar（crosvm、核心、initrd、ANGLE、磁碟），完成後會自動產生 profile.json 並在關閉視窗後套用 WHPX 設定。\n目前 profile.json 位置：{}",
            profile.display()
        );
        c.set(INFO, &text);
    }

    fn set_status(&self, text: &str) {
        if let Some(c) = &self.controls {
            c.set(STATUS, text);
        }
    }

    fn set_busy(&self, busy: bool) {
        if let Some(c) = &self.controls {
            let can_rollback = self.state.previous.is_some();
            unsafe {
                let _ = EnableWindow(c.get(LOAD), !busy);
                let _ = EnableWindow(c.get(INSTALL), !busy);
                let _ = EnableWindow(c.get(REPAIR), !busy);
                let _ = EnableWindow(c.get(IMPORT), !busy);
                let _ = EnableWindow(c.get(ROLLBACK), !busy && can_rollback);
                let _ = EnableWindow(c.get(CANCEL_OP), busy);
            }
        }
    }

    fn begin_load(&mut self, pending_install: bool) {
        if self.task.is_some() {
            return;
        }
        let Some(c) = &self.controls else {
            return;
        };
        let source = c.value(SOURCE);
        if source.trim().is_empty() {
            self.set_status("請輸入 manifest URL 或本機 sidecar JSON 路徑。");
            return;
        }
        self.source = source.clone();
        self.pending_install = pending_install;
        self.set_busy(true);
        self.set_status("正在載入 sidecar manifest…");
        if let Some(c) = &self.controls {
            c.send(PROGRESS, PBM_SETPOS, 0, 0);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        let (sender, receiver) = mpsc::channel();
        self.task = Some(receiver);
        let _ = thread::Builder::new()
            .name("sidecar-manifest".into())
            .spawn(move || {
                let mut progress = |event: Progress| {
                    let _ = sender.send(WorkerMessage::Progress(event));
                };
                let result = sidecar::load_manifest(&source, &cancel, &mut progress)
                    .map(|(manifest, _)| WorkerDone::Manifest(manifest))
                    .map_err(|error| format!("{error:#}"));
                let _ = sender.send(WorkerMessage::Done(result));
            });
    }

    fn begin_install(&mut self, mode: InstallMode) {
        if self.task.is_some() {
            return;
        }
        let Some(c) = &self.controls else {
            return;
        };
        let root_text = c.value(ROOT);
        let root = PathBuf::from(root_text.trim());
        if root_text.trim().is_empty() || !root.is_absolute() {
            self.set_status("安裝目錄需為完整路徑。");
            return;
        }
        if !root.is_dir() {
            if let Err(error) = std::fs::create_dir_all(&root) {
                self.set_status(&format!("無法建立安裝目錄：{error:#}"));
                return;
            }
        }
        let Some(manifest) = self.manifest.clone() else {
            self.set_status("請先載入 manifest。");
            return;
        };
        self.root = root_text.trim().to_owned();
        self.set_busy(true);
        self.set_status(if mode == InstallMode::Install {
            "準備下載 sidecar…"
        } else {
            "準備驗證並修復 sidecar…"
        });
        if let Some(c) = &self.controls {
            c.send(PROGRESS, PBM_SETRANGE32, 0, 1000);
            c.send(PROGRESS, PBM_SETPOS, 0, 0);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        let (sender, receiver) = mpsc::channel();
        self.task = Some(receiver);
        let source = self.source.clone();
        let first_boot_storage_gib = manifest
            .provisioning
            .as_ref()
            .and_then(|provisioning| provisioning.first_boot_storage_gib);
        let _ = thread::Builder::new()
            .name("sidecar-install".into())
            .spawn(move || {
                let mut progress = |event: Progress| {
                    let _ = sender.send(WorkerMessage::Progress(event));
                };
                let result = sidecar::install_manifest(
                    &manifest,
                    &source,
                    &root,
                    mode,
                    &cancel,
                    &mut progress,
                )
                .map(|state| {
                    let profile_path = sidecar::profile_path(&root);
                    let profile = profile_path.is_file().then_some(profile_path);
                    WorkerDone::Installed {
                        state,
                        profile,
                        first_boot_storage_gib,
                    }
                })
                .map_err(|error| format!("{error:#}"));
                let _ = sender.send(WorkerMessage::Done(result));
            });
    }

    fn begin_rollback(&mut self) {
        if self.task.is_some() {
            return;
        }
        if self.state.previous.is_none() {
            self.set_status("目前沒有可回復的上一版 sidecar 備份。");
            self.set_busy(false);
            return;
        }
        self.set_busy(true);
        self.set_status("正在回復上一版 WHPX sidecar…");
        self.cancel = None;
        let (sender, receiver) = mpsc::channel();
        self.task = Some(receiver);
        let root = self.state.root.clone();
        let _ = thread::Builder::new()
            .name("sidecar-rollback".into())
            .spawn(move || {
                let result = sidecar::rollback_previous()
                    .map(|state| {
                        let profile_path = sidecar::profile_path(&PathBuf::from(root));
                        let profile = profile_path.is_file().then_some(profile_path);
                        WorkerDone::RolledBack { state, profile }
                    })
                    .map_err(|error| format!("{error:#}"));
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
                WorkerMessage::Progress(event) => self.show_progress(&event),
                WorkerMessage::Done(result) => {
                    self.task = None;
                    self.cancel = None;
                    self.set_busy(false);
                    self.handle_done(result);
                }
            }
        }
    }

    fn show_progress(&self, event: &Progress) {
        if let Some(c) = &self.controls {
            let position = if event.total > 0 {
                ((event.current.min(event.total) as u128 * 1000) / event.total as u128) as usize
            } else {
                0
            };
            c.send(PROGRESS, PBM_SETPOS, position, 0);
            let text = if event.total > 0 {
                format!(
                    "{}　{} / {}（{}%）",
                    event.phase,
                    sidecar::format_bytes(event.current.min(event.total)),
                    sidecar::format_bytes(event.total),
                    position / 10
                )
            } else {
                format!("{}　{}", event.phase, sidecar::format_bytes(event.current))
            };
            c.set(STATUS, &text);
        }
    }

    fn handle_done(&mut self, result: std::result::Result<WorkerDone, String>) {
        match result {
            Ok(WorkerDone::Manifest(manifest)) => {
                self.manifest = Some(manifest);
                self.state = sidecar::load_state().unwrap_or_default();
                self.update_info();
                self.update_components();
                if self.pending_install {
                    self.pending_install = false;
                    self.begin_install(InstallMode::Install);
                } else {
                    let manifest = self.manifest.as_ref().unwrap();
                    self.set_status(&format!(
                        "已載入 manifest：{} {}，共 {} 個元件，下載約 {}，安裝後約 {}。",
                        manifest.bundle,
                        manifest.version,
                        manifest.components.len(),
                        sidecar::format_bytes(manifest.download_bytes()),
                        sidecar::format_bytes(manifest.install_bytes())
                    ));
                }
            }
            Ok(WorkerDone::Installed {
                state,
                profile,
                first_boot_storage_gib,
            }) => {
                self.state = state;
                self.update_components();
                if let Some(profile) = &profile {
                    self.completed_profile = Some(profile.clone());
                    self.completed_storage_gib = first_boot_storage_gib;
                    let provisioning = first_boot_storage_gib
                        .map(|size| format!(" 首次開機將自動擴容至 {size} GiB。"))
                        .unwrap_or_default();
                    self.set_status(&format!(
                        "下載與安裝完成，已產生 {}。{provisioning}關閉視窗後會儲存設定並套用 WHPX。",
                        profile.display()
                    ));
                } else {
                    self.set_status(
                        "下載與安裝完成，但 manifest 未提供 profile_template；請用 WHPX 設定管理設定執行檔路徑。",
                    );
                }
                if let Some(c) = &self.controls {
                    c.send(PROGRESS, PBM_SETPOS, 1000, 0);
                }
                self.set_busy(false);
            }
            Ok(WorkerDone::RolledBack { state, profile }) => {
                self.state = state;
                self.update_components();
                if let Some(profile) = &profile {
                    self.completed_profile = Some(profile.clone());
                    self.set_status(&format!(
                        "已回復上一版 WHPX sidecar，profile：{}。關閉視窗後會儲存設定並套用 WHPX。",
                        profile.display()
                    ));
                } else {
                    self.set_status(
                        "已回復上一版 sidecar 檔案，但找不到 profile.json；請用 WHPX 設定管理設定執行檔路徑。",
                    );
                }
                if let Some(c) = &self.controls {
                    c.send(PROGRESS, PBM_SETPOS, 0, 0);
                }
                self.set_busy(false);
            }
            Ok(WorkerDone::Imported(profile)) => {
                self.completed_profile = Some(profile.clone());
                self.set_status(&format!(
                    "已匯入既有 WHPX 設定：{}。關閉視窗後會儲存設定並套用 WHPX。",
                    profile.display()
                ));
                self.set_busy(false);
            }
            Err(error) => {
                self.update_components();
                if error.contains("已取消") {
                    self.set_status("已取消。");
                } else {
                    self.set_status(&format!("操作失敗：{error}"));
                }
                self.set_busy(false);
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
                    c.set(SOURCE, &state.source);
                    c.set(ROOT, &state.root);
                    c.set(STATUS, &state.status);
                    state.controls = Some(c);
                    state.update_info();
                    state.update_components();
                    state.set_busy(false);
                    unsafe { SetTimer(Some(window), TIMER, 100, None) };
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
            let Some(c) = &state.controls else {
                return 0;
            };
            match id {
                LOAD => state.begin_load(false),
                INSTALL => {
                    let has_manifest = state.manifest.is_some();
                    if has_manifest {
                        state.begin_install(InstallMode::Install);
                    } else {
                        state.begin_load(true);
                    }
                }
                REPAIR => {
                    if state.manifest.is_none() {
                        state.set_status("請先載入 manifest，再執行驗證／修復。");
                    } else {
                        state.begin_install(InstallMode::Repair);
                    }
                }
                ROLLBACK => state.begin_rollback(),
                BROWSE_SOURCE => match pick_file(window, FilePicker::WhpxProfile) {
                    Ok(Some(path)) => {
                        c.set(SOURCE, &path.to_string_lossy());
                        state.source = path.to_string_lossy().into_owned();
                    }
                    Ok(None) => {}
                    Err(error) => state.set_status(&format!("無法開啟檔案選擇器：{error:#}")),
                },
                BROWSE_ROOT => match pick_file(window, FilePicker::Directory) {
                    Ok(Some(path)) => {
                        c.set(ROOT, &path.to_string_lossy());
                        state.root = path.to_string_lossy().into_owned();
                        state.update_info();
                        state.update_components();
                    }
                    Ok(None) => {}
                    Err(error) => state.set_status(&format!("無法開啟目錄選擇器：{error:#}")),
                },
                IMPORT => match pick_file(window, FilePicker::Directory) {
                    Ok(Some(path)) => match sidecar::import_existing(&path) {
                        Ok(profile) => {
                            state.state = sidecar::load_state().unwrap_or_default();
                            state.handle_done(Ok(WorkerDone::Imported(profile)));
                        }
                        Err(error) => state.set_status(&format!("匯入失敗：{error:#}")),
                    },
                    Ok(None) => {}
                    Err(error) => state.set_status(&format!("無法開啟目錄選擇器：{error:#}")),
                },
                CANCEL_OP => {
                    if let Some(cancel) = &state.cancel {
                        cancel.store(true, Ordering::Relaxed);
                        state.set_status("正在取消…");
                    }
                }
                CLOSE => {
                    if state.task.is_some() {
                        state.set_status("請先取消目前的下載或載入作業。");
                    } else {
                        let _ = unsafe { EndDialog(window, 0) };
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
                state.set_status("請先取消目前的下載或載入作業。");
            }
            1
        }
        _ => 0,
    }
}

fn create(window: HWND, instance: HINSTANCE) -> Result<Controls> {
    let c = Controls::new(window, instance);
    unsafe { SetWindowTextW(window, w!("WHPX 執行環境下載與匯入"))? };
    c.create(
        INFO,
        w!("STATIC"),
        "",
        WINDOW_STYLE(SS_LEFT.0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(INFO, 14, 10, 812, 40);
    c.create(
        SOURCE_LABEL,
        w!("STATIC"),
        "Manifest URL 或本機 JSON",
        WINDOW_STYLE(0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(SOURCE_LABEL, 14, 56, 156, 21);
    c.create(
        SOURCE,
        w!("EDIT"),
        "",
        WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        WS_EX_CLIENTEDGE,
    )?;
    c.place(SOURCE, 174, 56, 578, 21);
    c.button(BROWSE_SOURCE, "選檔…")?;
    c.place(BROWSE_SOURCE, 758, 56, 68, 21);
    c.create(
        ROOT_LABEL,
        w!("STATIC"),
        "安裝目錄",
        WINDOW_STYLE(0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(ROOT_LABEL, 14, 84, 156, 21);
    c.create(
        ROOT,
        w!("EDIT"),
        "",
        WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        WS_EX_CLIENTEDGE,
    )?;
    c.place(ROOT, 174, 84, 578, 21);
    c.button(BROWSE_ROOT, "選目錄…")?;
    c.place(BROWSE_ROOT, 758, 84, 68, 21);
    c.create(
        COMPONENTS,
        w!("EDIT"),
        "",
        WS_TABSTOP
            | WS_VSCROLL
            | WINDOW_STYLE((ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32),
        WS_EX_CLIENTEDGE,
    )?;
    c.place(COMPONENTS, 14, 114, 812, 182);
    c.create(
        PROGRESS,
        PROGRESS_CLASSW,
        "",
        WINDOW_STYLE(0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(PROGRESS, 14, 304, 812, 18);
    c.send(PROGRESS, PBM_SETRANGE32, 0, 1000);
    c.create(
        STATUS,
        w!("STATIC"),
        "",
        WINDOW_STYLE(SS_LEFT.0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(STATUS, 14, 328, 812, 44);
    c.button(LOAD, "載入 Manifest")?;
    c.place(LOAD, 14, 382, 100, 26);
    c.button(INSTALL, "一鍵下載並設定(&D)")?;
    c.place(INSTALL, 120, 382, 144, 26);
    c.button(REPAIR, "驗證／修復(&V)")?;
    c.place(REPAIR, 270, 382, 112, 26);
    c.button(IMPORT, "從既有資料夾匯入(&I)…")?;
    c.place(IMPORT, 388, 382, 164, 26);
    c.button(ROLLBACK, "回復上一版(&B)")?;
    c.place(ROLLBACK, 558, 382, 116, 26);
    c.button(CANCEL_OP, "取消")?;
    c.place(CANCEL_OP, 680, 382, 56, 26);
    c.button(CLOSE, "關閉")?;
    c.place(CLOSE, 742, 382, 80, 26);
    size_dialog(&c, 840, 422)?;
    Ok(c)
}

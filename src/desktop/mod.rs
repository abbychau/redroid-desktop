mod adb_log;
mod form;
mod instance_manager;
mod payload_manager;
mod remote;
mod screenshot;
mod settings;
mod sidecar_manager;
mod system_check;
mod whpx_manager;

use crate::backend::{self, Backend, Config, Device, Rotation, Session, VmState};
use crate::clipboard;
use crate::diagnostics;
use crate::mirror::MirrorWindow;
use crate::package;
use anyhow::{Context, Result, anyhow, bail, ensure};
use form::*;
use remote::{Envelope, Reply, Request};
use std::cell::RefCell;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    ERROR_CLASS_ALREADY_EXISTS, HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{COLOR_BTNFACE, GetSysColorBrush};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoCreateInstance,
    CoInitializeEx, CoTaskMemFree, CoUninitialize,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_SYSTEM_AWARE, GetDpiForSystem, SetProcessDpiAwarenessContext,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, RegisterHotKey, UnregisterHotKey, VK_DOWN, VK_UP,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    DragAcceptFiles, FOS_FILEMUSTEXIST, FOS_FORCEFILESYSTEM, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
    FileOpenDialog, IFileOpenDialog, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NOTIFYICONDATAW, SIGDN_FILESYSPATH, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HRESULT, PCWSTR, w};

const WORK_COMPLETE: u32 = WM_APP + 1;
const FOCUS_PREVIEW: u32 = WM_APP + 2;
const OPEN_FIRST_RUN: u32 = WM_APP + 3;
const TRAY_CALLBACK: u32 = WM_APP + 4;
const EXIT_APP: u32 = WM_APP + 5;
const TRAY_ICON_ID: u32 = 1;
const PREVIEW_TIMER: usize = 1;
const VOLUME_DOWN: i32 = 105;
const VOLUME_UP: i32 = 106;
const ACCELERATOR_COMMAND: u32 = 1;
const MENU_HOTKEYS: [(i32, u8); 9] = [
    (START, b'U'),
    (STOP, b'Q'),
    (RESTART, b'B'),
    (REFRESH, b'R'),
    (INSTALL, b'I'),
    (SETTINGS, b'S'),
    (CUSTOM_RESOLUTION, b'D'),
    (CLIPBOARD_TO_ANDROID, b'V'),
    (CLIPBOARD_TO_WINDOWS, b'C'),
];

enum Update {
    Session {
        session: Session,
        mirror: Option<Result<MirrorWindow>>,
    },
    Saved {
        config: Config,
        session: Result<Session>,
        display_applied: bool,
        restart_required: bool,
        mirror: Option<Result<MirrorWindow>>,
    },
    RestartFailed {
        session: Option<Session>,
        error: anyhow::Error,
    },
    Rotation(Rotation),
    Opened(MirrorWindow),
    Closed(Session),
    Note(String),
    Screenshot(Vec<u8>),
    ClipboardToWindows(String),
}

impl Update {
    fn session(
        backend: &Backend,
        config: &Config,
        session: Session,
        open: bool,
        progress: &mut dyn FnMut(&'static str),
    ) -> Self {
        let mirror = (open && session.vm.ready()).then(|| {
            progress("啟動 scrcpy 並連接預覽畫面");
            backend.open_session_mirror(config, &session)
        });
        Self::Session { session, mirror }
    }
}

type Completion = (&'static str, Result<Update>);

struct TrayIcon {
    window: HWND,
    icon: HICON,
    taskbar_created: u32,
    added: bool,
}

impl TrayIcon {
    fn new(window: HWND) -> Self {
        let taskbar_created = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
        let module = unsafe { GetModuleHandleW(None) }
            .map(|module| HINSTANCE(module.0))
            .unwrap_or_default();
        let icon = unsafe { LoadIconW(Some(module), w!("REDROID_APP_ICON")) }
            .or_else(|_| unsafe { LoadIconW(None, IDI_APPLICATION) })
            .unwrap_or_default();
        let mut tray = Self {
            window,
            icon,
            taskbar_created,
            added: false,
        };
        tray.add();
        tray
    }

    fn add(&mut self) -> bool {
        if self.added {
            return true;
        }
        if self.icon.0.is_null() {
            return false;
        }
        let mut data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: TRAY_ICON_ID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: TRAY_CALLBACK,
            hIcon: self.icon,
            ..Default::default()
        };
        for (slot, unit) in data.szTip.iter_mut().zip("reDroid Desktop".encode_utf16()) {
            *slot = unit;
        }
        self.added = unsafe { Shell_NotifyIconW(NIM_ADD, &data) }.as_bool();
        self.added
    }

    fn ensure_added(&mut self) -> bool {
        self.added || self.add()
    }

    fn on_taskbar_created(&mut self) {
        self.added = false;
        self.add();
    }

    fn remove(&mut self) {
        if !self.added {
            return;
        }
        let data = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.window,
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        let _ = unsafe { Shell_NotifyIconW(NIM_DELETE, &data) };
        self.added = false;
    }

    fn is_taskbar_created(&self, kind: u32) -> bool {
        self.taskbar_created != 0 && kind == self.taskbar_created
    }

    fn popup_menu(&self) -> i32 {
        unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return 0;
            };
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                TRAY_SHOW as usize,
                w!("開啟 reDroid Desktop(&O)"),
            );
            let _ = SetMenuDefaultItem(menu, TRAY_SHOW as u32, 0);
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                EXIT as usize,
                w!("結束桌面程式（VM 保留）(&X)"),
            );
            let mut point = POINT::default();
            let _ = GetCursorPos(&mut point);
            let _ = SetForegroundWindow(self.window);
            let command = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY | TPM_BOTTOMALIGN,
                point.x,
                point.y,
                Some(0),
                self.window,
                None,
            );
            let _ = PostMessageW(Some(self.window), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(menu);
            command.0
        }
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        self.remove();
    }
}

struct Activity {
    phase: &'static str,
    steps: mpsc::Receiver<&'static str>,
}

struct Desktop {
    tray: TrayIcon,
    form: Form,
    backend: Arc<Backend>,
    config: Config,
    vm: VmState,
    gpu_failure_log: Option<String>,
    rotation: Option<Rotation>,
    mirror: Option<MirrorWindow>,
    last_mirror_retry: Option<Instant>,
    activity: Option<Activity>,
    timer_interval_ms: u32,
    closing: bool,
    sends: mpsc::Sender<Completion>,
    completes: mpsc::Receiver<Completion>,
    remote_reply: Option<mpsc::Sender<Result<Reply>>>,
}

impl Desktop {
    fn new(form: Form, backend: Arc<Backend>, config: Config) -> Self {
        let (sends, completes) = mpsc::channel();
        let tray = TrayIcon::new(form.controls.window);
        Self {
            tray,
            form,
            backend,
            config,
            vm: VmState::Unknown,
            gpu_failure_log: None,
            rotation: None,
            mirror: None,
            last_mirror_retry: None,
            activity: None,
            timer_interval_ms: 0,
            closing: false,
            sends,
            completes,
            remote_reply: None,
        }
    }

    fn controls(&self) {
        self.form.update(
            &self.vm,
            &self.config,
            self.rotation,
            self.mirror.is_some(),
            self.activity.is_some(),
        );
    }

    fn work(
        &mut self,
        title: &'static str,
        operation: impl FnOnce(Arc<Backend>, Config) -> Result<Update> + Send + 'static,
    ) {
        self.work_with_progress(title, title, move |backend, config, _| {
            operation(backend, config)
        });
    }

    fn work_with_progress(
        &mut self,
        title: &'static str,
        phase: &'static str,
        operation: impl FnOnce(Arc<Backend>, Config, &mut dyn FnMut(&'static str)) -> Result<Update>
        + Send
        + 'static,
    ) {
        if self.activity.is_some() {
            return;
        }
        let (report, steps) = mpsc::channel();
        self.activity = Some(Activity { phase, steps });
        self.sync_timer();
        self.controls();
        self.form.show_status(phase, "");
        let window = self.form.controls.window.0 as isize;
        let backend = self.backend.clone();
        let config = self.config.clone();
        let sends = self.sends.clone();
        if let Err(error) = thread::Builder::new().spawn(move || {
            let result = operation(backend, config, &mut |phase| {
                let _ = report.send(phase);
            });
            if sends.send((title, result)).is_ok() {
                let _ = unsafe {
                    PostMessageW(Some(HWND(window as _)), WORK_COMPLETE, WPARAM(0), LPARAM(0))
                };
            }
        }) {
            self.activity = None;
            self.sync_timer();
            self.form.show_status("無法開始操作。", &error.to_string());
            self.controls();
        }
    }

    fn sync_timer(&mut self) {
        let desired = if self.activity.is_some() {
            200
        } else if self.mirror.is_some() {
            250
        } else {
            0
        };
        if desired == self.timer_interval_ms {
            return;
        }
        let window = self.form.controls.window;
        unsafe {
            if desired == 0 {
                let _ = KillTimer(Some(window), PREVIEW_TIMER);
            } else {
                SetTimer(Some(window), PREVIEW_TIMER, desired, None);
            }
        }
        self.timer_interval_ms = desired;
    }

    fn update_progress(&mut self) {
        let Some(activity) = &mut self.activity else {
            return;
        };
        if self.closing {
            return;
        }
        if let Some(phase) = activity
            .steps
            .try_iter()
            .last()
            .filter(|phase| *phase != activity.phase)
        {
            activity.phase = phase;
            self.form.show_status(phase, "");
        }
    }

    fn startup(&mut self) {
        if self.config.gfxstream_profile.trim().is_empty() {
            self.form.show_status(
                "尚未設定 WHPX 執行環境。",
                "請從「設定 → 系統檢查與修復」下載／匯入執行環境或建立設定檔。",
            );
            return;
        }
        self.work_with_progress(
            "準備 Android",
            "檢查實例是否已啟動",
            |backend, config, progress| {
                let session = backend.startup_session(&config, progress)?;
                Ok(Update::session(&backend, &config, session, true, progress))
            },
        );
    }

    fn vm_action(&mut self, action: &'static str, title: &'static str, open: bool) {
        let open = open && self.mirror.is_none_or(|window| !window.is_open());
        self.work_with_progress(
            title,
            "正在與實例通訊",
            move |backend, config, progress| {
                let session = backend.session_with_progress(&config, action, progress)?;
                Ok(Update::session(&backend, &config, session, open, progress))
            },
        );
    }

    fn confirm_restart(&mut self) {
        let prompt = wide(&format!(
            "設定已儲存。要現在重新啟動「{}」並套用新的實例設定嗎？\n\nAndroid 會暫時中斷。",
            self.config.instance
        ));
        let choice = unsafe {
            MessageBoxW(
                Some(self.form.controls.window),
                PCWSTR(prompt.as_ptr()),
                w!("重新啟動 reDroid？"),
                MB_YESNO | MB_DEFBUTTON2 | MB_ICONQUESTION,
            )
        };
        if choice == IDYES {
            self.restart();
        } else {
            self.form
                .show_status("已儲存設定。", "新的實例設定會在下次啟動時生效。");
        }
    }

    fn restart(&mut self) {
        self.work_with_progress(
            "重新啟動 reDroid",
            "關閉預覽畫面",
            |backend, config, progress| {
                backend.close_mirror();
                match backend.session_with_progress(&config, "restart", progress) {
                    Ok(session) => Ok(Update::session(&backend, &config, session, true, progress)),
                    Err(error) => Ok(Update::RestartFailed {
                        session: backend.session(&config, "status").ok(),
                        error,
                    }),
                }
            },
        );
    }

    fn with_device(
        &mut self,
        title: &'static str,
        operation: impl FnOnce(&Backend, &Config, &Device) -> Result<Update> + Send + 'static,
    ) {
        if !self.vm.ready() {
            return;
        }
        self.work_with_progress(
            title,
            "確認 ADB 連線",
            move |backend, config, progress| {
                let device = backend.active_device(&config)?;
                progress(title);
                operation(&backend, &config, &device)
            },
        );
    }

    fn show_session(&mut self, session: Session) {
        let message = match &session.vm {
            VmState::Ready { .. } => "Android 已就緒。",
            VmState::Stopped if session.gpu_failure_log.is_some() => "GPU 裝置中斷，VM 已停止。",
            VmState::Stopped => "reDroid 已關機。",
            VmState::Booting => "VM 已啟動，等待 Android…",
            VmState::Unknown => "無法辨識 reDroid 狀態。",
        };
        self.vm = session.vm;
        self.rotation = session.rotation;
        self.gpu_failure_log = session.gpu_failure_log;
        self.form
            .show_status(message, self.gpu_failure_log.as_deref().unwrap_or(""));
    }

    fn completed(&mut self) {
        let Ok((title, outcome)) = self.completes.try_recv() else {
            return;
        };
        self.activity = None;
        let mut remote_result = Ok(Vec::new());
        let mut offer_restart = false;
        match outcome {
            Ok(Update::Session { session, mirror }) => {
                self.show_session(session);
                if let Some(mirror) = mirror {
                    remote_result = self.attach_mirror(mirror).map(|()| Vec::new());
                }
            }
            Ok(Update::Saved {
                config,
                session,
                display_applied,
                restart_required,
                mirror,
            }) => {
                self.config = config;
                self.vm = VmState::Unknown;
                self.rotation = None;
                self.gpu_failure_log = None;
                match session {
                    Ok(session) => {
                        offer_restart = restart_required
                            && matches!(session.vm, VmState::Ready { .. } | VmState::Booting);
                        self.show_session(session);
                        let status = if display_applied {
                            "已套用 Android 畫面設定。"
                        } else {
                            "已儲存設定。"
                        };
                        self.form.show_status(status, "");
                        if let Some(mirror) = mirror {
                            remote_result = self.attach_mirror(mirror).map(|()| Vec::new());
                        }
                    }
                    Err(error) => {
                        self.form
                            .show_status("已儲存設定，讀取狀態失敗。", &format!("{error:#}"));
                        remote_result = Err(error);
                    }
                }
            }
            Ok(Update::RestartFailed { session, error }) => {
                self.mirror = None;
                if let Some(session) = session {
                    self.show_session(session);
                } else {
                    self.vm = VmState::Unknown;
                    self.rotation = None;
                    self.gpu_failure_log = None;
                }
                self.form
                    .show_status("重新啟動 reDroid 失敗。", &format!("{error:#}"));
                remote_result = Err(error);
            }
            Ok(Update::Rotation(rotation)) => {
                self.rotation = Some(rotation);
                self.form
                    .show_status(&format!("已設為{}。", rotation.label()), "");
            }
            Ok(Update::Opened(window)) => {
                remote_result = self.attach_mirror(Ok(window)).map(|()| Vec::new());
            }
            Ok(Update::Closed(session)) => {
                self.mirror = None;
                self.show_session(session);
                self.form.show_status("Android 畫面已關閉。", "");
            }
            Ok(Update::Note(message)) => self.form.show_status(&message, ""),
            Ok(Update::Screenshot(image)) => {
                self.form.show_status("已擷取 Android 畫面。", "");
                remote_result = Ok(image);
            }
            Ok(Update::ClipboardToWindows(text)) => {
                let chars = text.chars().count();
                match clipboard::write_windows_text(self.form.controls.window, &text) {
                    Ok(()) => self.form.show_status(
                        &format!("已將 Android 剪貼簿（{chars} 字元）複製到 Windows。"),
                        "",
                    ),
                    Err(error) => {
                        self.form.show_status(
                            "無法將 Android 剪貼簿寫入 Windows。",
                            &format!("{error:#}"),
                        );
                    }
                }
            }
            Err(error) => {
                let mut detail = format!("{error:#}");
                if matches!(title, "啟動 reDroid" | "重新啟動 reDroid" | "準備 Android") {
                    detail.push_str("\n\n開機階段診斷：\n");
                    detail.push_str(&diagnostics::boot_stage_report(&self.config));
                    let state = diagnostics::StateInfo {
                        vm: self.vm_label(),
                        viewing: self.mirror.is_some(),
                        phase: self.activity.as_ref().map(|activity| activity.phase),
                        detail: Some(detail.as_str()),
                    };
                    match diagnostics::create_bundle(&self.config, &self.backend.repo, &state) {
                        Ok(bundle) => {
                            detail.push_str(&format!("\n\n已產生診斷包：{}", bundle.path.display()))
                        }
                        Err(diagnostic_error) => {
                            detail.push_str(&format!("\n\n無法產生診斷包：{diagnostic_error:#}"))
                        }
                    }
                }
                self.form.show_status(&format!("{title}失敗。"), &detail);
                remote_result = Err(error);
            }
        }
        self.check_mirror();
        self.controls();
        self.sync_timer();
        if let Some(reply) = self.remote_reply.take() {
            let _ = reply.send(remote_result.map(|image| self.remote_status(image)));
        }
        if self.closing {
            let _ = unsafe {
                PostMessageW(
                    Some(self.form.controls.window),
                    EXIT_APP,
                    WPARAM(0),
                    LPARAM(0),
                )
            };
        } else if offer_restart {
            self.confirm_restart();
        }
    }

    fn mirror_is_background(&self) -> bool {
        if self.mirror.is_none() {
            return false;
        }
        let window = self.form.controls.window;
        unsafe {
            if !IsWindowVisible(window).as_bool() || IsIconic(window).as_bool() {
                return true;
            }
            let mut cloaked = 0u32;
            if DwmGetWindowAttribute(
                window,
                DWMWA_CLOAKED,
                (&mut cloaked as *mut u32).cast(),
                std::mem::size_of::<u32>() as u32,
            )
            .is_ok()
                && cloaked != 0
            {
                return true;
            }
        }
        false
    }

    fn update_mirror_pause(&self) {
        if self.mirror.is_some() {
            let _ = self.backend.set_mirror_paused(self.mirror_is_background());
        }
    }

    fn hide_to_tray(&mut self) {
        if !self.tray.ensure_added() {
            self.request_exit();
            return;
        }
        let window = self.form.controls.window;
        let _ = unsafe { ShowWindow(window, SW_HIDE) };
        self.update_mirror_pause();
    }

    fn restore_from_tray(&mut self) {
        let window = self.form.controls.window;
        unsafe {
            if IsIconic(window).as_bool() {
                let _ = ShowWindow(window, SW_RESTORE);
            } else {
                let _ = ShowWindow(window, SW_SHOW);
            }
            let _ = SetForegroundWindow(window);
        }
        self.update_mirror_pause();
        self.resize();
        self.focus_preview();
    }

    fn request_exit(&mut self) {
        let _ = unsafe {
            PostMessageW(
                Some(self.form.controls.window),
                EXIT_APP,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }

    fn finish_exit(&mut self) {
        if self.activity.is_some() {
            self.closing = true;
            self.form.show_status("操作完成後會結束程式。", "");
            return;
        }
        self.tray.remove();
        let _ = unsafe { DestroyWindow(self.form.controls.window) };
    }

    fn tray_callback(&mut self, lparam: LPARAM) {
        match (lparam.0 as u32) & 0xffff {
            WM_LBUTTONUP | WM_LBUTTONDBLCLK => self.restore_from_tray(),
            WM_RBUTTONUP | WM_CONTEXTMENU => {
                let command = self.tray.popup_menu();
                if command != 0 {
                    let _ = unsafe {
                        PostMessageW(
                            Some(self.form.controls.window),
                            WM_COMMAND,
                            WPARAM(command as usize),
                            LPARAM(0),
                        )
                    };
                }
            }
            _ => {}
        }
    }

    fn check_mirror(&mut self) {
        self.update_mirror_pause();
        if let Some(window) = self.mirror.filter(|window| window.is_open())
            && !self.mirror_is_background()
        {
            // scrcpy also resizes its SDL window when the Android frame rotates.
            let _ = window.resize(self.form.controls.get(PREVIEW), false);
        }
        if self.activity.is_none() && self.mirror.is_some_and(|window| !window.is_open()) {
            self.mirror = None;
            if self.vm.ready() && !self.closing {
                let retry = self
                    .last_mirror_retry
                    .is_none_or(|last| last.elapsed() >= Duration::from_secs(15));
                if retry {
                    self.last_mirror_retry = Some(Instant::now());
                }
                self.vm = VmState::Unknown;
                self.rotation = None;
                self.gpu_failure_log = None;
                self.vm_action("status", "檢查 Android 連線", retry);
            } else {
                self.controls();
            }
        }
    }

    fn attach_mirror(&mut self, mirror: Result<MirrorWindow>) -> Result<()> {
        if self.closing {
            self.backend.close_mirror();
            return Ok(());
        }
        let result = mirror.and_then(|window| {
            window.attach(self.form.controls.get(PREVIEW))?;
            self.mirror = Some(window);
            self.update_mirror_pause();
            if !self.mirror_is_background() {
                self.focus_preview();
            }
            self.form.show_status("Android 畫面已連線。", "");
            Ok(())
        });
        if let Err(error) = &result {
            self.backend.close_mirror();
            self.mirror = None;
            self.form
                .show_status("無法連線到 Android 畫面。", &format!("{error:#}"));
        }
        result
    }

    fn show_mirror(&mut self) {
        self.with_device("開啟 Android 畫面", |backend, config, device| {
            Ok(Update::Opened(backend.open_mirror(config, device)?))
        });
    }

    fn hide_mirror(&mut self) {
        self.work("關閉 Android 畫面", |backend, config| {
            backend.close_mirror();
            Ok(Update::Closed(backend.session(&config, "status")?))
        });
    }

    fn install(&mut self, path: PathBuf) {
        self.with_device("安裝應用程式", move |_, _, device| {
            Ok(Update::Note(package::install(device, &path)?))
        });
    }

    fn press_volume_key(&mut self, up: bool) {
        let VmState::Ready { endpoint, .. } = &self.vm else {
            return;
        };
        let endpoint = endpoint.clone();
        self.work("傳送音量鍵", move |backend, config| {
            backend.press_android_volume_key(&config, &endpoint, up)?;
            Ok(Update::Note("已送出 Android 音量鍵。".into()))
        });
    }

    fn clipboard_to_android(&mut self) {
        if !self.vm.ready() {
            self.form.show_status(
                "Android 尚未就緒。",
                "請等待 Android 開機完成再共用剪貼簿。",
            );
            return;
        }
        let text = match clipboard::read_windows_text(self.form.controls.window) {
            Ok(Some(text)) if !text.is_empty() => text,
            Ok(_) => {
                self.form.show_status("Windows 剪貼簿沒有文字。", "");
                return;
            }
            Err(error) => {
                self.form
                    .show_status("無法讀取 Windows 剪貼簿。", &format!("{error:#}"));
                return;
            }
        };
        self.with_device("傳送 Windows 剪貼簿", move |_, _, device| {
            device.clipboard_set_text(&text)?;
            Ok(Update::Note(format!(
                "已將 Windows 剪貼簿（{} 字元）送到 Android；可在 Android 長按貼上。",
                text.chars().count()
            )))
        });
    }

    fn clipboard_to_windows(&mut self) {
        if !self.vm.ready() {
            self.form.show_status(
                "Android 尚未就緒。",
                "請等待 Android 開機完成再共用剪貼簿。",
            );
            return;
        }
        self.with_device("複製 Android 剪貼簿", |_, _, device| {
            match device.clipboard_get_text()? {
                Some(text) if !text.is_empty() => Ok(Update::ClipboardToWindows(text)),
                _ => Ok(Update::Note("Android 剪貼簿沒有文字。".into())),
            }
        });
    }

    fn save(&mut self, config: Config, apply_display: bool) {
        let viewing = self.mirror.is_some();
        self.work_with_progress(
            "儲存設定",
            "檢查設定與磁碟容量",
            move |backend, previous, progress| {
                let instance_changed = config.gfxstream_profile != previous.gfxstream_profile
                    || config.instance != previous.instance;
                let grows_storage = if let Some(size) =
                    config.requested_storage_gib().filter(|size| {
                        Some(*size) != previous.requested_storage_gib() || instance_changed
                    }) {
                    const GIB: u64 = 1024 * 1024 * 1024;
                    let current = backend.disk_size(&config)?;
                    let requested = u64::from(size) * GIB;
                    ensure!(
                        requested >= current,
                        "請輸入至少 {} GiB，以保留目前的磁碟容量。",
                        current.div_ceil(GIB)
                    );
                    requested > current
                } else {
                    false
                };
                let restart_required = !instance_changed
                    && (config.memory_mib != previous.memory_mib
                        || config.effective_cpus() != previous.effective_cpus()
                        || grows_storage
                        || config.ssh_port != previous.ssh_port
                        || config.adb_port != previous.adb_port
                        || config.refresh_rate_hz != previous.refresh_rate_hz
                        || config.vulkan_compositor != previous.vulkan_compositor);
                let resolution_changed = config.resolution != previous.resolution;
                let display_changed = apply_display
                    || resolution_changed
                    || config.display_scale_percent != previous.display_scale_percent
                    || (instance_changed && config.has_display_settings());
                let session = if instance_changed {
                    Ok(backend.startup_session(&config, progress)?)
                } else {
                    backend.session_with_progress(&config, "status", progress)
                };
                let display_applied =
                    display_changed && session.as_ref().is_ok_and(|session| session.vm.ready());
                if let Ok(session) = &session
                    && display_applied
                {
                    progress("透過 ADB 套用 Android 畫面設定");
                    backend.apply_display_size(&config, session)?;
                }
                backend::save_config(&config)?;
                let reconnect = instance_changed
                    || config.adb != previous.adb
                    || config.scrcpy != previous.scrcpy
                    || config.audio != previous.audio
                    || config.preview_max_size != previous.preview_max_size
                    || config.preview_max_fps != previous.preview_max_fps
                    || (viewing && resolution_changed && display_applied);
                let mirror = if reconnect {
                    progress("重新連接 scrcpy 預覽畫面");
                    backend.close_mirror();
                    session
                        .as_ref()
                        .ok()
                        .filter(|session| session.vm.ready())
                        .map(|session| backend.open_session_mirror(&config, session))
                } else {
                    None
                };
                Ok(Update::Saved {
                    config,
                    session,
                    display_applied,
                    restart_required,
                    mirror,
                })
            },
        );
    }

    fn remote_status(&self, image: Vec<u8>) -> Reply {
        let (vm, adb, renderer, refresh_rate_hz) = match &self.vm {
            VmState::Ready {
                endpoint,
                renderer,
                refresh_rate_hz,
            } => ("ready", Some(endpoint), Some(renderer), *refresh_rate_hz),
            VmState::Stopped => ("stopped", None, None, None),
            VmState::Booting => ("booting", None, None, None),
            VmState::Unknown => ("unknown", None, None, None),
        };
        Reply {
            state: serde_json::json!({
                "window": "reDroid Desktop",
                "instance": self.config.instance,
                "backend": "whpx-gfxstream",
                "vm": vm,
                "busy": self.activity.is_some(),
                "phase": self.activity.as_ref().map(|activity| activity.phase),
                "viewing": self.mirror.is_some(),
                "adb": adb,
                "renderer": renderer,
                "refresh_rate_hz": refresh_rate_hz,
                "gpu_failure_log": self.gpu_failure_log,
                "resolution": self.config.resolution,
                "display_scale_percent": self.config.display_scale_percent.unwrap_or(100),
                "storage_gib": self.config.requested_storage_gib(),
                "rotation": self.rotation.map(Rotation::label),
            }),
            image,
            close: false,
        }
    }

    fn receive_remote(&mut self, Envelope { request, reply }: Envelope) {
        match self.remote_command(request) {
            Ok(None) => self.remote_reply = Some(reply),
            Ok(Some(result)) => {
                let _ = reply.send(Ok(result));
            }
            Err(error) => {
                let _ = reply.send(Err(error));
            }
        }
    }

    fn remote_command(&mut self, request: Request) -> Result<Option<Reply>> {
        if matches!(request, Request::Status) {
            return Ok(Some(self.remote_status(Vec::new())));
        }
        ensure!(self.activity.is_none(), "reDroid Desktop is busy.");
        match request {
            Request::Status => unreachable!(),
            Request::WindowScreenshot => {
                let image = screenshot::capture(self.form.controls.window)?;
                return Ok(Some(self.remote_status(image)));
            }
            Request::Close => {
                return Ok(Some(Reply {
                    close: true,
                    ..self.remote_status(Vec::new())
                }));
            }
            Request::Refresh => self.vm_action("status", "讀取狀態", false),
            Request::Start if !self.vm.ready() => self.vm_action("up", "啟動 reDroid", true),
            Request::Stop if !matches!(self.vm, VmState::Stopped) => {
                self.vm_action("down", "關閉 reDroid", false)
            }
            Request::Restart => {
                ensure!(self.vm.ready(), "Android is not ready.");
                self.restart();
            }
            Request::Show if self.mirror.is_none() => {
                ensure!(self.vm.ready(), "Android is not ready.");
                self.show_mirror();
            }
            Request::Hide if self.mirror.is_some() => self.hide_mirror(),
            Request::Start | Request::Stop | Request::Show | Request::Hide => {
                return Ok(Some(self.remote_status(Vec::new())));
            }
            Request::Resolution { size } => {
                let mut config = self.config.clone();
                config.set_resolution(&size)?;
                self.save(config, true);
            }
            Request::DisplayScale { percent } => {
                let mut config = self.config.clone();
                config.display_scale_percent = Some(percent);
                config.validate()?;
                self.save(config, true);
            }
            Request::Install { path } => {
                ensure!(self.vm.ready(), "Android is not ready.");
                ensure!(
                    path.is_absolute(),
                    "An absolute APK or XAPK path is required."
                );
                self.install(path);
            }
            Request::Rotate { mode } => {
                ensure!(self.vm.ready(), "Android is not ready.");
                let rotation = match mode.as_str() {
                    "auto" => Rotation::Auto,
                    "portrait" => Rotation::Portrait,
                    "landscape" => Rotation::Landscape,
                    "reverse-portrait" => Rotation::ReversePortrait,
                    "reverse-landscape" => Rotation::ReverseLandscape,
                    _ => bail!("Unknown Android rotation."),
                };
                self.with_device("切換旋轉", move |_, _, device| {
                    Ok(Update::Rotation(device.set_rotation(rotation)?))
                });
            }
            Request::Screenshot => {
                ensure!(self.vm.ready(), "Android is not ready.");
                self.with_device("擷取 Android 畫面", |_, _, device| {
                    Ok(Update::Screenshot(device.screenshot()?))
                });
            }
            Request::ClipboardToAndroid => {
                ensure!(self.vm.ready(), "Android is not ready.");
                self.clipboard_to_android();
            }
            Request::ClipboardToWindows => {
                ensure!(self.vm.ready(), "Android is not ready.");
                self.clipboard_to_windows();
            }
            input => {
                ensure!(self.vm.ready(), "Android is not ready.");
                let args = android_input(input)?;
                self.with_device("傳送 Android 輸入", move |_, _, device| {
                    device.adb(
                        ["shell", "input"]
                            .into_iter()
                            .chain(args.iter().map(String::as_str)),
                    )?;
                    Ok(Update::Note("已傳送 Android 輸入。".into()))
                });
            }
        }
        ensure!(
            self.activity.is_some(),
            "Could not start the desktop operation."
        );
        Ok(None)
    }

    fn open_whpx_manager(&mut self) {
        let window = self.form.controls.window;
        match whpx_manager::show(window, &self.config) {
            Ok(Some(profile)) => {
                let mut config = self.config.clone();
                config.gfxstream_profile = profile.to_string_lossy().into_owned();
                self.save(config, false);
            }
            Ok(None) => {}
            Err(error) => self
                .form
                .show_status("無法開啟 WHPX 設定管理。", &format!("{error:#}")),
        }
    }

    fn open_sidecar_manager(&mut self) {
        let window = self.form.controls.window;
        match sidecar_manager::show(window, &self.config) {
            Ok(Some(installed)) => {
                let mut config = self.config.clone();
                config.gfxstream_profile = installed.profile.to_string_lossy().into_owned();
                if let Some(storage_gib) = installed.first_boot_storage_gib {
                    config.whpx_storage_gib = Some(storage_gib);
                }
                self.save(config, false);
            }
            Ok(None) => {}
            Err(error) => self
                .form
                .show_status("無法開啟 WHPX 執行環境管理。", &format!("{error:#}")),
        }
    }

    fn open_system_check(&mut self) {
        let window = self.form.controls.window;
        match system_check::show(window, &self.config, self.backend.clone()) {
            Ok(Some(system_check::Action::OpenSidecarManager)) => self.open_sidecar_manager(),
            Ok(Some(system_check::Action::OpenWhpxManager)) => self.open_whpx_manager(),
            Ok(None) => {}
            Err(error) => self
                .form
                .show_status("無法開啟系統檢查。", &format!("{error:#}")),
        }
    }

    fn open_instance_manager(&mut self) {
        let window = self.form.controls.window;
        match instance_manager::show(window, &self.config) {
            Ok(Some(config)) => self.save(config, false),
            Ok(None) => {}
            Err(error) => self
                .form
                .show_status("無法開啟實例設定檔管理。", &format!("{error:#}")),
        }
    }

    fn vm_label(&self) -> &'static str {
        match &self.vm {
            VmState::Ready { .. } => "ready",
            VmState::Stopped => "stopped",
            VmState::Booting => "booting",
            VmState::Unknown => "unknown",
        }
    }

    fn create_diagnostics(&mut self) {
        let state = diagnostics::StateInfo {
            vm: self.vm_label(),
            viewing: self.mirror.is_some(),
            phase: self.activity.as_ref().map(|activity| activity.phase),
            detail: self.gpu_failure_log.as_deref(),
        };
        match diagnostics::create_bundle(&self.config, &self.backend.repo, &state) {
            Ok(bundle) => {
                let path = bundle.path.display().to_string();
                self.form.show_status("已產生診斷包。", &path);
                let text = format!(
                    "已產生診斷包：\n{path}\n\n包含 {} 個檔案（來源約 {} 位元組）。\n此診斷包只儲存在本機，不會自動上傳；請確認內容後再手動分享。",
                    bundle.files, bundle.source_bytes
                );
                let message = wide(&text);
                unsafe {
                    MessageBoxW(
                        Some(self.form.controls.window),
                        PCWSTR(message.as_ptr()),
                        w!("reDroid Desktop 診斷包"),
                        MB_OK | MB_ICONINFORMATION,
                    );
                }
            }
            Err(error) => self
                .form
                .show_status("無法產生診斷包。", &format!("{error:#}")),
        }
    }

    fn open_first_run(&mut self) {
        if !self.config.gfxstream_profile.trim().is_empty() {
            return;
        }
        let prompt = wide(
            "尚未設定 WHPX 執行環境。\n\n要現在開啟「系統檢查與修復」，下載／匯入 WHPX 執行環境或建立設定檔嗎？",
        );
        let choice = unsafe {
            MessageBoxW(
                Some(self.form.controls.window),
                PCWSTR(prompt.as_ptr()),
                w!("reDroid Desktop 首次設定"),
                MB_YESNO | MB_ICONINFORMATION,
            )
        };
        if choice == IDYES {
            self.open_system_check();
        } else {
            self.form.show_status(
                "尚未設定 WHPX 執行環境。",
                "可從「設定 → 系統檢查與修復」下載／匯入執行環境。",
            );
        }
    }

    fn command(&mut self, id: i32, event: u32) {
        if event == ACCELERATOR_COMMAND {
            match id {
                VOLUME_UP => self.press_volume_key(true),
                VOLUME_DOWN => self.press_volume_key(false),
                _ => {}
            }
            return;
        }
        if event != BN_CLICKED {
            return;
        }
        if id == EXIT {
            self.request_exit();
            return;
        }
        if id == TRAY_SHOW {
            self.restore_from_tray();
            return;
        }
        if self.activity.is_some() {
            return;
        }
        let window = self.form.controls.window;
        if let Some(percent) = Form::display_scale_for_command(id) {
            let mut config = self.config.clone();
            config.display_scale_percent = Some(percent);
            self.save(config, true);
            return;
        }
        if let Some(size) = Form::resolution_for_command(id) {
            let mut config = self.config.clone();
            if let Err(error) = config.set_resolution(size) {
                self.form
                    .show_status("無法設定 Android 解析度。", &format!("{error:#}"));
            } else {
                self.save(config, true);
            }
            return;
        }
        if let Some(rotation) = Form::rotation_for_command(id) {
            self.with_device("切換旋轉", move |_, _, device| {
                Ok(Update::Rotation(device.set_rotation(rotation)?))
            });
            return;
        }
        match id {
            START if !self.vm.ready() => self.vm_action("up", "啟動 reDroid", true),
            STOP if !matches!(self.vm, VmState::Stopped) => {
                self.vm_action("down", "關閉 reDroid", false)
            }
            RESTART if self.vm.ready() => self.restart(),
            REFRESH => self.vm_action("status", "重新整理", true),
            CUSTOM_RESOLUTION => match settings::edit_resolution(window, &self.config) {
                Ok(Some(config)) => self.save(config, true),
                Ok(None) => {}
                Err(error) => self
                    .form
                    .show_status("無法開啟解析度設定。", &format!("{error:#}")),
            },
            SETTINGS => match settings::edit(window, &self.config) {
                Ok(Some(config)) => self.save(config, false),
                Ok(None) => {}
                Err(error) => self
                    .form
                    .show_status("無法開啟設定。", &format!("{error:#}")),
            },
            SYSTEM_CHECK => self.open_system_check(),
            ADB_LOG => {
                if let VmState::Ready { endpoint, .. } = &self.vm
                    && let Err(error) = adb_log::show(
                        window,
                        self.backend.clone(),
                        self.config.clone(),
                        endpoint.clone(),
                    )
                {
                    self.form
                        .show_status("無法開啟 ADB 日誌。", &format!("{error:#}"));
                }
            }
            PAYLOAD_MANAGER => {
                if let Err(error) = payload_manager::show(window) {
                    self.form
                        .show_status("無法開啟執行期資源資訊。", &format!("{error:#}"));
                }
            }
            WHPX_MANAGER => self.open_whpx_manager(),
            INSTANCE_MANAGER => self.open_instance_manager(),
            SIDECAR_MANAGER => self.open_sidecar_manager(),
            DIAGNOSTICS => self.create_diagnostics(),
            CLIPBOARD_TO_ANDROID => self.clipboard_to_android(),
            CLIPBOARD_TO_WINDOWS => self.clipboard_to_windows(),
            INSTALL if self.vm.ready() => match pick_file(window, FilePicker::Package) {
                Ok(Some(path)) => self.install(path),
                Ok(None) => {}
                Err(error) => self
                    .form
                    .show_status("無法開啟檔案選擇器。", &format!("{error:#}")),
            },
            _ => {}
        }
    }

    fn resize(&self) {
        self.form.layout();
        if !self.mirror_is_background()
            && let Some(window) = self.mirror
        {
            let _ = window.resize(self.form.controls.get(PREVIEW), false);
        }
    }

    fn focus_preview(&self) {
        if self.mirror_is_background() {
            return;
        }
        if let Some(mirror) = self.mirror
            && unsafe { GetForegroundWindow() } == self.form.controls.window
        {
            mirror.focus();
        }
    }

    fn handle_message(&mut self, kind: u32, wparam: WPARAM, lparam: LPARAM) -> bool {
        if self.tray.is_taskbar_created(kind) {
            self.tray.on_taskbar_created();
            return true;
        }
        match kind {
            TRAY_CALLBACK => self.tray_callback(lparam),
            EXIT_APP => self.finish_exit(),
            WM_COMMAND => self.command((wparam.0 & 0xffff) as i32, (wparam.0 >> 16) as u32),
            WM_HOTKEY if unsafe { GetForegroundWindow() } == self.form.controls.window => {
                self.command(wparam.0 as i32, BN_CLICKED)
            }
            WORK_COMPLETE => self.completed(),
            OPEN_FIRST_RUN => self.open_first_run(),
            FOCUS_PREVIEW | WM_SETFOCUS => self.focus_preview(),
            WM_PARENTNOTIFY if (wparam.0 & 0xffff) as u32 == WM_LBUTTONDOWN => {
                // The click can arrive from scrcpy's thread, so return before changing focus.
                let _ = unsafe {
                    PostMessageW(
                        Some(self.form.controls.window),
                        FOCUS_PREVIEW,
                        WPARAM(0),
                        LPARAM(0),
                    )
                };
            }
            WM_SIZE => {
                if wparam.0 == SIZE_MINIMIZED as usize {
                    self.update_mirror_pause();
                } else {
                    // Resume scrcpy before resizing its child window; SetWindowPos
                    // waits on the scrcpy window thread, which must not be suspended.
                    self.update_mirror_pause();
                    self.resize();
                }
            }
            WM_TIMER if wparam.0 == PREVIEW_TIMER => {
                self.check_mirror();
                self.update_progress();
                self.sync_timer();
            }
            WM_DROPFILES => match dropped_path(wparam) {
                Ok(path) => self.install(path),
                Err(error) => self
                    .form
                    .show_status("無法接收拖放檔案。", &error.to_string()),
            },
            WM_CLOSE => self.hide_to_tray(),
            _ => return false,
        }
        true
    }
}

fn android_input(request: Request) -> Result<Vec<String>> {
    match request {
        Request::Key { key } => {
            ensure!(
                key.starts_with("KEYCODE_")
                    && key.len() <= 64
                    && key.bytes().all(|byte| byte.is_ascii_uppercase()
                        || byte.is_ascii_digit()
                        || byte == b'_'),
                "Use an Android KEYCODE_ name."
            );
            Ok(vec!["keyevent".into(), key])
        }
        Request::Tap { x, y } => Ok(vec!["tap".into(), x.to_string(), y.to_string()]),
        Request::Swipe {
            x,
            y,
            to_x,
            to_y,
            millis,
        } => {
            ensure!(
                (1..=10_000).contains(&millis),
                "Swipe duration must be 1–10000 ms."
            );
            Ok(vec![
                "swipe".into(),
                x.to_string(),
                y.to_string(),
                to_x.to_string(),
                to_y.to_string(),
                millis.to_string(),
            ])
        }
        Request::Text { text } => {
            ensure!(
                !text.is_empty()
                    && text.len() <= 2048
                    && text.bytes().all(|byte| (b' '..=b'~').contains(&byte))
                    && !text.contains("%s"),
                "Android text input supports printable ASCII without the literal %s."
            );
            Ok(vec![
                "text".into(),
                format!("'{}'", text.replace('\'', "'\\''")),
            ])
        }
        _ => Err(anyhow!("Unknown Android input.")),
    }
}

struct WindowState {
    desktop: RefCell<Option<Desktop>>,
    remote_requests: mpsc::Receiver<Envelope>,
}

unsafe extern "system" fn window_proc(
    hwnd: HWND,
    kind: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if kind == WM_NCCREATE {
        let create = unsafe { &*(lparam.0 as *const CREATESTRUCTW) };
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, create.lpCreateParams as isize) };
        return unsafe { DefWindowProcW(hwnd, kind, wparam, lparam) };
    }
    if kind == WM_NCDESTROY {
        unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) };
    }
    if kind == WM_DESTROY {
        set_menu_hotkeys(hwnd, false);
        unsafe { PostQuitMessage(0) };
        return LRESULT(0);
    }
    if kind == WM_ACTIVATE {
        set_menu_hotkeys(hwnd, (wparam.0 & 0xffff) as u32 != WA_INACTIVE);
    }
    if kind == WM_GETMINMAXINFO {
        let dpi = unsafe { GetDpiForSystem() }.max(96) as i32;
        let info = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
        info.ptMinTrackSize.x = 355 * dpi / 96;
        info.ptMinTrackSize.y = 366 * dpi / 96;
        return LRESULT(0);
    }

    let state = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowState;
    if kind == remote::DEVICE_COMMAND
        && let Some(state) = unsafe { state.as_ref() }
        && let Ok(envelope) = state.remote_requests.try_recv()
    {
        if let Ok(mut app) = state.desktop.try_borrow_mut()
            && let Some(app) = app.as_mut()
        {
            app.receive_remote(envelope);
        } else {
            let _ = envelope
                .reply
                .send(Err(anyhow!("A desktop dialog is open.")));
        }
        return LRESULT(0);
    }
    // Native controls can synchronously send notifications back to their parent.
    if let Some(state) = unsafe { state.as_ref() }
        && let Ok(mut state) = state.desktop.try_borrow_mut()
        && let Some(app) = state.as_mut()
        && app.handle_message(kind, wparam, lparam)
    {
        return LRESULT(0);
    }
    // Release the state borrow before Windows sends nested messages such as WM_SIZE.
    unsafe { DefWindowProcW(hwnd, kind, wparam, lparam) }
}

fn set_menu_hotkeys(window: HWND, active: bool) {
    for (id, key) in MENU_HOTKEYS {
        unsafe {
            let _ = UnregisterHotKey(Some(window), id);
            if active {
                let _ = RegisterHotKey(
                    Some(window),
                    id,
                    MOD_CONTROL | MOD_SHIFT | MOD_NOREPEAT,
                    u32::from(key),
                );
            }
        }
    }
}

struct ComApartment;

impl Drop for ComApartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() };
    }
}

struct VolumeShortcuts(HACCEL);

impl VolumeShortcuts {
    fn new() -> Result<Self> {
        let entries = [
            ACCEL {
                fVirt: FALT | FVIRTKEY,
                key: VK_UP.0,
                cmd: VOLUME_UP as u16,
            },
            ACCEL {
                fVirt: FALT | FVIRTKEY,
                key: VK_DOWN.0,
                cmd: VOLUME_DOWN as u16,
            },
        ];
        Ok(Self(unsafe { CreateAcceleratorTableW(&entries)? }))
    }
}

impl Drop for VolumeShortcuts {
    fn drop(&mut self) {
        let _ = unsafe { DestroyAcceleratorTable(self.0) };
    }
}

fn create_window(instance: HINSTANCE, state: &WindowState) -> Result<HWND> {
    let class = w!("RedroidDesktopNativeForm");
    let registration = WNDCLASSEXW {
        cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(window_proc),
        hInstance: instance,
        lpszClassName: class,
        hIcon: unsafe { LoadIconW(Some(instance), w!("REDROID_APP_ICON"))? },
        hCursor: unsafe { LoadCursorW(None, IDC_ARROW)? },
        hbrBackground: unsafe { GetSysColorBrush(COLOR_BTNFACE) },
        ..Default::default()
    };
    if unsafe { RegisterClassExW(&registration) } == 0 {
        let error = windows::core::Error::from_win32();
        ensure!(
            error.code() == HRESULT::from_win32(ERROR_CLASS_ALREADY_EXISTS.0),
            "無法註冊 reDroid 視窗：{error}"
        );
    }
    let dpi = unsafe { GetDpiForSystem() }.max(96) as i32;
    Ok(unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            class,
            w!("reDroid Desktop"),
            WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            568 * dpi / 96,
            686 * dpi / 96,
            None,
            None,
            Some(instance),
            Some((state as *const WindowState).cast()),
        )
    }?)
}

pub fn run() -> Result<()> {
    let _ = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE) };
    unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()? };
    let _com = ComApartment;
    let shortcuts = VolumeShortcuts::new()?;
    let repo = backend::find_repo()?;
    let backend = Arc::new(Backend::new(repo));
    let (config, settings_error) = match backend::load_config() {
        Ok(config) => (config, None),
        Err(error) => (Config::default(), Some(format!("{error:#}"))),
    };
    let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
    let (remote_sender, remote_requests) = mpsc::channel();
    let state = Box::new(WindowState {
        desktop: RefCell::new(None),
        remote_requests,
    });
    let window = create_window(instance, &state)?;
    let mut app = Desktop::new(Form::create(window, instance)?, backend, config);
    app.resize();
    app.controls();
    let needs_first_run =
        settings_error.is_none() && app.config.gfxstream_profile.trim().is_empty();
    if let Some(error) = settings_error {
        app.form
            .show_status("無法載入設定，暫時使用預設值。", &error);
    } else {
        app.startup();
    }
    if let Err(error) = remote::listen(window, remote_sender) {
        app.form
            .show_status("無法啟用命令列控制。", &format!("{error:#}"));
    }
    *state.desktop.borrow_mut() = Some(app);
    unsafe {
        DragAcceptFiles(window, true);
        let _ = ShowWindow(window, SW_SHOWNORMAL);
        if needs_first_run {
            let _ = PostMessageW(Some(window), OPEN_FIRST_RUN, WPARAM(0), LPARAM(0));
        }
        let mut event = MSG::default();
        loop {
            let code = GetMessageW(&mut event, None, 0, 0).0;
            ensure!(code >= 0, "讀取 Windows 視窗訊息失敗。");
            if code == 0 {
                break;
            }
            // The embedded window receives keys on scrcpy's thread and handles its own Alt shortcuts.
            if TranslateAcceleratorW(window, shortcuts.0, &event) == 0
                && !IsDialogMessageW(window, &event).as_bool()
            {
                let _ = TranslateMessage(&event);
                DispatchMessageW(&event);
            }
        }
    }
    Ok(())
}

enum FilePicker {
    Executable,
    Package,
    WhpxProfile,
    Directory,
    Document(&'static str),
}

fn pick_file(owner: HWND, kind: FilePicker) -> Result<Option<PathBuf>> {
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
        let mut options =
            dialog.GetOptions()? | FOS_FILEMUSTEXIST | FOS_PATHMUSTEXIST | FOS_FORCEFILESYSTEM;
        if matches!(kind, FilePicker::Directory) {
            options |= FOS_PICKFOLDERS;
        }
        dialog.SetOptions(options)?;
        if !matches!(kind, FilePicker::Directory) {
            let (label, spec) = match kind {
                FilePicker::Package => (w!("Android 套件 (*.apk; *.xapk)"), w!("*.apk;*.xapk")),
                FilePicker::Executable => (w!("Windows 執行檔 (*.exe)"), w!("*.exe")),
                FilePicker::WhpxProfile => (w!("WHPX 設定檔 (*.json)"), w!("*.json")),
                FilePicker::Directory => unreachable!(),
                FilePicker::Document("raw") => (w!("VM 磁碟 (*.raw)"), w!("*.raw")),
                FilePicker::Document(_) => (w!("所有檔案 (*.*)"), w!("*.*")),
            };
            dialog.SetFileTypes(&[COMDLG_FILTERSPEC {
                pszName: label,
                pszSpec: spec,
            }])?;
        }
        if let Err(err) = dialog.Show(Some(owner)) {
            if err.code() == HRESULT(0x800704C7u32 as i32) {
                return Ok(None);
            }
            return Err(err).context("Windows 檔案選擇器無法開啟。");
        }
        let filename = dialog.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = PathBuf::from(std::ffi::OsString::from_wide(filename.as_wide()));
        CoTaskMemFree(Some(filename.0.cast()));
        Ok(Some(path))
    }
}

fn message(owner: Option<HWND>, title: &str, body: &str, flags: MESSAGEBOX_STYLE) {
    let title = wide(title);
    let body = wide(body);
    unsafe {
        MessageBoxW(
            owner,
            PCWSTR(body.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | flags,
        )
    };
}

pub fn startup_error(error: anyhow::Error) {
    message(
        None,
        "無法開啟 reDroid Desktop",
        &format!("{error:#}"),
        MB_ICONERROR,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{POINT, RECT};
    use windows::Win32::Graphics::Gdi::ClientToScreen;

    static WINDOW_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn close_hides_to_tray_and_tray_show_restores() -> Result<()> {
        let _window_test = WINDOW_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
        let (_, remote_requests) = mpsc::channel();
        let state = WindowState {
            desktop: RefCell::new(None),
            remote_requests,
        };
        let window = create_window(instance, &state)?;
        let form = Form::create(window, instance)?;
        let mut app = Desktop::new(
            form,
            Arc::new(Backend::new(PathBuf::new())),
            Config::default(),
        );
        // Explorer may be unavailable in CI; test the hide path without relying on the shell.
        app.tray.added = true;
        *state.desktop.borrow_mut() = Some(app);

        unsafe {
            let _ = ShowWindow(window, SW_SHOW);
            SendMessageW(window, WM_CLOSE, Some(WPARAM(0)), Some(LPARAM(0)));
        }
        ensure!(
            !unsafe { IsWindowVisible(window).as_bool() },
            "WM_CLOSE should hide the window to the tray"
        );

        unsafe {
            SendMessageW(
                window,
                WM_COMMAND,
                Some(WPARAM(TRAY_SHOW as usize)),
                Some(LPARAM(0)),
            );
        }
        ensure!(
            unsafe { IsWindowVisible(window).as_bool() },
            "tray show command should restore the window"
        );

        unsafe {
            let _ = DestroyWindow(window);
        }
        Ok(())
    }

    #[test]
    fn resize_reflows_preview_mirror_and_status_bar() -> Result<()> {
        let _window_test = WINDOW_TEST_LOCK
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
        let (_, remote_requests) = mpsc::channel();
        let state = WindowState {
            desktop: RefCell::new(None),
            remote_requests,
        };
        let window = create_window(instance, &state)?;
        let form = Form::create(window, instance)?;
        let preview = form.controls.get(PREVIEW);
        let status = form.controls.get(STATUS);
        let title = "reDroid resize test renderer";
        let name = wide(title);
        let renderer = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                w!("STATIC"),
                PCWSTR(name.as_ptr()),
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance),
                None,
            )
        }?;
        let mirror = crate::mirror::find_window(std::process::id(), title)
            .context("test renderer window")?;
        let mut app = Desktop::new(
            form,
            Arc::new(Backend::new(PathBuf::new())),
            Config::default(),
        );
        app.resize();
        mirror.attach(preview)?;
        app.mirror = Some(mirror);
        *state.desktop.borrow_mut() = Some(app);
        unsafe {
            let _ = ShowWindow(window, SW_SHOW);
            // Keep the test window small enough to grow on a 768 px high CI desktop.
            let base = 440 * GetDpiForSystem().max(96) as i32 / 96;
            SetWindowPos(
                window,
                None,
                0,
                0,
                base,
                base,
                SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
            )?;
        }

        let initial = screen_rect(window)?;
        let before = client_rect(preview)?;
        let result = (|| {
            for (width_delta, height_delta) in [(90, 60), (-60, -50)] {
                unsafe {
                    SetWindowPos(
                        window,
                        None,
                        0,
                        0,
                        initial.right - initial.left + width_delta,
                        initial.bottom - initial.top + height_delta,
                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                    )?;
                }
                let area = client_rect(window)?;
                let updated = client_rect(preview)?;
                ensure!(
                    (updated.right - before.right - width_delta).abs() <= 2
                        && (updated.bottom - before.bottom - height_delta).abs() <= 2,
                    "preview stayed at {updated:?} after resizing by {width_delta}×{height_delta}"
                );
                ensure!(
                    screen_rect(renderer)? == client_on_screen(preview)?,
                    "embedded window did not fill the resized preview"
                );
                let bar = screen_rect(status)?;
                let client = client_on_screen(window)?;
                ensure!(
                    bar.left == client.left
                        && bar.right == client.right
                        && bar.bottom == client.bottom,
                    "status bar {bar:?} did not fill the bottom of client {area:?}"
                );
                let surface = client_on_screen(preview)?;
                ensure!(
                    surface.left == client.left
                        && surface.right == client.right
                        && surface.top == client.top
                        && surface.bottom == bar.top,
                    "preview client area {surface:?} did not fill the area above the status bar"
                );
                unsafe {
                    // Simulate the child SDL window changing its bounds on a frame rotation.
                    SetWindowPos(
                        renderer,
                        None,
                        -12,
                        9,
                        updated.bottom,
                        updated.right,
                        SWP_NOACTIVATE | SWP_NOZORDER,
                    )?;
                    SendMessageW(window, WM_TIMER, Some(WPARAM(PREVIEW_TIMER)), None);
                }
                ensure!(
                    screen_rect(renderer)? == surface,
                    "rotated preview was not fitted back into the viewport"
                );
            }
            Ok(())
        })();
        unsafe { DestroyWindow(window)? };
        result
    }

    fn client_rect(window: HWND) -> Result<RECT> {
        let mut area = RECT::default();
        unsafe { GetClientRect(window, &mut area)? };
        Ok(area)
    }

    fn screen_rect(window: HWND) -> Result<RECT> {
        let mut area = RECT::default();
        unsafe { GetWindowRect(window, &mut area)? };
        Ok(area)
    }

    fn client_on_screen(window: HWND) -> Result<RECT> {
        let mut area = client_rect(window)?;
        let mut origin = POINT::default();
        ensure!(unsafe { ClientToScreen(window, &mut origin) }.as_bool());
        area.left += origin.x;
        area.right += origin.x;
        area.top += origin.y;
        area.bottom += origin.y;
        Ok(area)
    }
}

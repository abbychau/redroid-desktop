use crate::backend::{Config, DISPLAY_SCALES, Rotation, VmState};
use anyhow::{Context, Result, ensure};
use std::cell::Cell;
use std::os::windows::ffi::OsStringExt;
use std::path::PathBuf;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateFontIndirectW, DEFAULT_GUI_FONT, DeleteObject, GetStockObject, HFONT,
};
use windows::Win32::System::SystemServices::{SS_CENTER, SS_CENTERIMAGE, SS_ENDELLIPSIS};
use windows::Win32::UI::Controls::{
    ICC_BAR_CLASSES, ICC_PROGRESS_CLASS, INITCOMMONCONTROLSEX, InitCommonControlsEx,
    PBM_SETMARQUEE, PBS_MARQUEE, PROGRESS_CLASSW, SB_GETPARTS, SB_GETRECT, SB_SETMINHEIGHT,
    SB_SETPARTS, SB_SETTEXTW, SB_SETTIPTEXTW, SBARS_SIZEGRIP, SBT_NOTABPARSING, SBT_TOOLTIPS,
    STATUSCLASSNAMEW,
};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, PWSTR, w};

pub const START: i32 = 100;
pub const STOP: i32 = 101;
pub const RESTART: i32 = 102;
pub const INSTALL: i32 = 103;
pub const REFRESH: i32 = 104;
pub const SETTINGS: i32 = 107;
pub const EXIT: i32 = 108;
pub const TRAY_SHOW: i32 = 106;
pub const PREVIEW: i32 = 109;
pub(super) const STATUS: i32 = 110;
pub const ADB_LOG: i32 = 111;
pub const PAYLOAD_MANAGER: i32 = 115;
pub const WHPX_MANAGER: i32 = 116;
pub const SIDECAR_MANAGER: i32 = 118;
pub const SYSTEM_CHECK: i32 = 119;
pub(super) const WAIT_PROGRESS: i32 = 112;
const ROTATE: i32 = 120;
const RESOLUTION: i32 = 130;
pub const CUSTOM_RESOLUTION: i32 = 135;
const DISPLAY_SCALE: i32 = 140;
pub const DIAGNOSTICS: i32 = 150;
pub const CLIPBOARD_TO_ANDROID: i32 = 160;
pub const CLIPBOARD_TO_WINDOWS: i32 = 161;
pub const INSTANCE_MANAGER: i32 = 117;
pub const RESOLUTIONS: [&str; 5] = ["reset", "720x1280", "900x1600", "1080x1920", "1440x2560"];
const ROTATIONS: [Rotation; 5] = [
    Rotation::Auto,
    Rotation::Portrait,
    Rotation::Landscape,
    Rotation::ReverseLandscape,
    Rotation::ReversePortrait,
];

#[repr(C, align(4))]
struct DialogTemplate {
    header: DLGTEMPLATE,
    menu: u16,
    class: u16,
    title: u16,
}

pub(super) fn run_dialog(
    owner: HWND,
    instance: HINSTANCE,
    resizable: bool,
    proc: DLGPROC,
    data: LPARAM,
) -> Result<()> {
    let mut style = WS_POPUP | WS_CAPTION | WS_SYSMENU | WS_CLIPCHILDREN;
    if resizable {
        style |= WS_THICKFRAME;
    }
    let template = DialogTemplate {
        header: DLGTEMPLATE {
            style: style.0 | DS_MODALFRAME as u32,
            ..Default::default()
        },
        menu: 0,
        class: 0,
        title: 0,
    };
    let result = unsafe {
        DialogBoxIndirectParamW(Some(instance), &template.header, Some(owner), proc, data)
    };
    if result == -1 {
        return Err(windows::core::Error::from_win32().into());
    }
    Ok(())
}

pub(super) fn size_dialog(c: &Controls, width: i32, height: i32) -> Result<()> {
    let mut frame = RECT {
        right: c.scale(width),
        bottom: c.scale(height),
        ..Default::default()
    };
    let mut owner = RECT::default();
    unsafe {
        let style = WINDOW_STYLE(GetWindowLongPtrW(c.window, GWL_STYLE) as u32);
        let extended = WINDOW_EX_STYLE(GetWindowLongPtrW(c.window, GWL_EXSTYLE) as u32);
        AdjustWindowRectEx(&mut frame, style, false, extended)?;
        GetWindowRect(GetWindow(c.window, GW_OWNER)?, &mut owner)?;
        let width = frame.right - frame.left;
        let height = frame.bottom - frame.top;
        SetWindowPos(
            c.window,
            None,
            (owner.left + owner.right - width) / 2,
            (owner.top + owner.bottom - height) / 2,
            width,
            height,
            SWP_NOZORDER | SWP_NOACTIVATE,
        )?;
        SendMessageW(c.window, DM_REPOSITION, None, None);
    }
    Ok(())
}

pub struct Form {
    pub controls: Controls,
    menus: Menus,
    progress: HWND,
    waiting: Cell<bool>,
}

impl Form {
    pub fn create(window: HWND, instance: HINSTANCE) -> Result<Self> {
        let common = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_BAR_CLASSES | ICC_PROGRESS_CLASS,
        };
        ensure!(
            unsafe { InitCommonControlsEx(&common) }.as_bool(),
            "無法初始化 Windows 狀態列。"
        );
        let controls = Controls::new(window, instance);
        controls.create(
            PREVIEW,
            w!("STATIC"),
            "準備 reDroid…",
            WINDOW_STYLE(SS_CENTER.0 | SS_CENTERIMAGE.0 | SS_ENDELLIPSIS.0) | WS_CLIPCHILDREN,
            WINDOW_EX_STYLE(0),
        )?;
        let status = controls.create(
            STATUS,
            STATUSCLASSNAMEW,
            "",
            WINDOW_STYLE(SBARS_SIZEGRIP | SBT_TOOLTIPS) | WS_CLIPCHILDREN,
            WINDOW_EX_STYLE(0),
        )?;
        let progress = unsafe {
            CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PROGRESS_CLASSW,
                w!(""),
                WS_CHILD | WINDOW_STYLE(PBS_MARQUEE),
                0,
                0,
                1,
                1,
                Some(status),
                Some(HMENU(WAIT_PROGRESS as usize as _)),
                Some(instance),
                None,
            )
        }
        .context("無法建立 Windows 進度條。")?;
        controls.send(STATUS, SB_SETMINHEIGHT, controls.scale(18) as usize, 0);
        Ok(Self {
            controls,
            menus: Menus::create(window)?,
            progress,
            waiting: Cell::new(false),
        })
    }

    pub fn rotation_for_command(id: i32) -> Option<Rotation> {
        ROTATIONS.get(id.checked_sub(ROTATE)? as usize).copied()
    }

    pub fn resolution_for_command(id: i32) -> Option<&'static str> {
        RESOLUTIONS
            .get(id.checked_sub(RESOLUTION)? as usize)
            .copied()
    }

    pub fn display_scale_for_command(id: i32) -> Option<u32> {
        DISPLAY_SCALES
            .get(id.checked_sub(DISPLAY_SCALE)? as usize)
            .copied()
    }

    pub fn update(
        &self,
        vm: &VmState,
        config: &Config,
        rotation: Option<Rotation>,
        viewing: bool,
        busy: bool,
    ) {
        let ready = vm.ready() && !busy;
        self.menus.update(vm, ready, busy, rotation, config);
        self.controls.set(
            PREVIEW,
            if viewing || busy {
                ""
            } else if vm.ready() {
                "Android 畫面未連線"
            } else if matches!(vm, VmState::Booting) {
                "等待 Android 開機…"
            } else {
                "從「實例」啟動 reDroid"
            },
        );
        self.set_waiting(busy);
        if !busy {
            self.show_connection(vm, config.adb_port);
        }
    }

    fn show_connection(&self, vm: &VmState, adb_port: u16) {
        let (endpoint, renderer, refresh_rate) = match vm {
            VmState::Ready {
                endpoint,
                renderer,
                refresh_rate_hz,
            } => (endpoint.clone(), renderer.as_str(), *refresh_rate_hz),
            _ => (format!("127.0.0.1:{adb_port}"), "", None),
        };
        let (gpu_renderer, graphics_api) = renderer
            .find(", OpenGL ")
            .map(|index| (&renderer[..index], Some(&renderer[index + 2..])))
            .unwrap_or((renderer, None));
        let mut bounds = RECT::default();
        if unsafe { GetClientRect(self.controls.window, &mut bounds) }.is_err() {
            return;
        }
        let parts = 2
            + usize::from(!gpu_renderer.is_empty())
            + usize::from(graphics_api.is_some() || refresh_rate.is_some());
        self.layout_status_parts(bounds.right, parts);

        let adb = format!("ADB {endpoint}");
        self.status_part(1, &adb, &adb);
        if !gpu_renderer.is_empty() {
            let gpu = gpu_renderer
                .strip_suffix("))")
                .and_then(|name| name.split_once("D3D12 ("))
                .map(|(_, adapter)| format!("{adapter} (VirGL/D3D12)"))
                .unwrap_or_else(|| gpu_renderer.to_owned());
            self.status_part(2, &gpu, gpu_renderer);
        }
        if let Some(api) = graphics_api {
            self.status_part(parts - 1, api, api);
        } else if let Some(hz) = refresh_rate {
            self.status_part(parts - 1, &format!("Android {hz} Hz"), "Android 顯示更新率");
        }
    }

    pub fn show_status(&self, message: &str, detail: &str) {
        if detail.is_empty() {
            self.status_part(0, message, message);
        } else {
            let first_line = detail
                .lines()
                .find(|line| !line.trim().is_empty())
                .unwrap_or_default();
            self.status_part(0, &format!("{message} {first_line}"), detail);
        }
    }

    fn set_waiting(&self, waiting: bool) {
        if self.waiting.replace(waiting) == waiting {
            return;
        }
        if waiting {
            self.layout_progress();
            self.status_part(1, "", "");
        }
        unsafe {
            let _ = ShowWindow(
                self.progress,
                if waiting { SW_SHOWNOACTIVATE } else { SW_HIDE },
            );
            SendMessageW(
                self.progress,
                PBM_SETMARQUEE,
                Some(WPARAM(usize::from(waiting))),
                None,
            );
        }
    }

    fn layout_progress(&self) {
        let c = &self.controls;
        let mut status = RECT::default();
        if unsafe { GetClientRect(c.get(STATUS), &mut status) }.is_err() {
            return;
        }
        let width = (status.right - c.scale(18)).max(0);
        let bar_width = (width / 3).min(c.scale(140));
        let edges = [width - bar_width, -1];
        c.send(STATUS, SB_SETPARTS, edges.len(), edges.as_ptr() as isize);
        let mut area = RECT::default();
        if c.send(STATUS, SB_GETRECT, 1, &mut area as *mut RECT as isize) != 0 {
            let padding = c.scale(3);
            let _ = unsafe {
                SetWindowPos(
                    self.progress,
                    None,
                    area.left + padding,
                    area.top + padding,
                    (area.right.min(width) - area.left - 2 * padding).max(1),
                    (area.bottom - area.top - 2 * padding).max(1),
                    SWP_NOACTIVATE | SWP_NOZORDER,
                )
            };
        }
    }

    fn status_part(&self, part: usize, text: &str, tip: &str) {
        let text = wide(text);
        let tip = wide(tip);
        self.controls.send(
            STATUS,
            SB_SETTEXTW,
            part | SBT_NOTABPARSING as usize,
            text.as_ptr() as isize,
        );
        self.controls
            .send(STATUS, SB_SETTIPTEXTW, part, tip.as_ptr() as isize);
    }

    fn layout_status_parts(&self, client_width: i32, count: usize) {
        let c = &self.controls;
        let width = (client_width - c.scale(18)).max(0);
        let operation = (width / 5).min(c.scale(190));
        let adb = (width * 2 / 5).min(c.scale(128));
        let gpu = ((width - operation - adb) * 55 / 100).min(c.scale(250));
        let mut edges = [operation, operation + adb, operation + adb + gpu, -1];
        edges[count - 1] = -1;
        c.send(STATUS, SB_SETPARTS, count, edges.as_ptr() as isize);
    }

    pub fn layout(&self) {
        let c = &self.controls;
        let mut client = RECT::default();
        let mut status = RECT::default();
        c.send(STATUS, WM_SIZE, 0, 0);
        if unsafe {
            GetClientRect(c.window, &mut client)
                .and_then(|_| GetClientRect(c.get(STATUS), &mut status))
        }
        .is_err()
        {
            return;
        }
        if self.waiting.get() {
            self.layout_progress();
        } else {
            let parts = c.send(STATUS, SB_GETPARTS, 0, 0).clamp(2, 4) as usize;
            self.layout_status_parts(client.right, parts);
        }
        // The hint must be repainted at the new center even when the preview only shrinks.
        let _ = unsafe {
            SetWindowPos(
                c.get(PREVIEW),
                None,
                0,
                0,
                client.right,
                (client.bottom - status.bottom).max(0),
                SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOCOPYBITS,
            )
        };
    }
}

struct Menus {
    instance: HMENU,
    rotation: HMENU,
    resolution: HMENU,
    display_scale: HMENU,
    clipboard: HMENU,
    settings: HMENU,
}

impl Menus {
    fn create(window: HWND) -> Result<Self> {
        let root = Menu(unsafe { CreateMenu()? });
        let instance = root.popup("實例(&I)", |menu| {
            menu.item(START, "啟動(&U)\tCtrl+Shift+U")?;
            menu.item(STOP, "關機(&Q)\tCtrl+Shift+Q")?;
            menu.item(RESTART, "重新啟動(&B)\tCtrl+Shift+B")?;
            menu.item(REFRESH, "重新整理(&R)\tCtrl+Shift+R")?;
            menu.separator()?;
            menu.item(INSTALL, "安裝 APK / XAPK(&A)…\tCtrl+Shift+I")?;
            menu.separator()?;
            menu.item(EXIT, "結束桌面程式（VM 保留）(&X)")
        })?;
        let mut rotation = HMENU::default();
        let mut resolution = HMENU::default();
        let mut display_scale = HMENU::default();
        root.popup("畫面(&V)", |menu| {
            rotation = menu.popup("畫面方向(&O)", |choices| {
                for (index, mode) in ROTATIONS.iter().enumerate() {
                    choices.item(
                        ROTATE + index as i32,
                        &format!("{}(&{})", mode.label(), index + 1),
                    )?;
                }
                Ok(())
            })?;
            resolution = menu.popup("Android 解析度(&D)", |choices| {
                choices.item(RESOLUTION, "預設解像度(&0)")?;
                for (index, size) in RESOLUTIONS.iter().enumerate().skip(1) {
                    choices.item(
                        RESOLUTION + index as i32,
                        &format!("{}(&{index})", size.replace('x', " × ")),
                    )?;
                }
                choices.separator()?;
                choices.item(CUSTOM_RESOLUTION, "自訂(&C)…\tCtrl+Shift+D")
            })?;
            display_scale = menu.popup("可視大小（文字與介面）(&S)", |choices| {
                for (index, scale) in DISPLAY_SCALES.iter().enumerate() {
                    choices.item(DISPLAY_SCALE + index as i32, &format!("{scale}%"))?;
                }
                Ok(())
            })?;
            Ok(())
        })?;
        let clipboard = root.popup("剪貼簿(&C)", |menu| {
            menu.item(
                CLIPBOARD_TO_ANDROID,
                "將 Windows 剪貼簿傳送到 Android(&W)\tCtrl+Shift+V",
            )?;
            menu.item(
                CLIPBOARD_TO_WINDOWS,
                "將 Android 剪貼簿複製到 Windows(&A)\tCtrl+Shift+C",
            )
        })?;
        let settings = root.popup("設定(&S)", |menu| {
            menu.item(SETTINGS, "reDroid 設定(&R)…\tCtrl+Shift+S")?;
            menu.item(SYSTEM_CHECK, "系統檢查與修復(&C)…")?;
            menu.item(WHPX_MANAGER, "WHPX 設定管理(&X)…")?;
            menu.item(INSTANCE_MANAGER, "實例設定檔與 VM 快照(&M)…")?;
            menu.item(SIDECAR_MANAGER, "WHPX 執行環境下載(&D)…")?;
            menu.item(PAYLOAD_MANAGER, "執行期資源(&P)…")?;
            menu.separator()?;
            menu.item(ADB_LOG, "ADB 日誌(&L)…")?;
            menu.item(DIAGNOSTICS, "產生診斷包(&G)…")
        })?;
        unsafe { SetMenu(window, Some(root.0))? };
        // The window owns its attached menu and all submenus.
        std::mem::forget(root);
        Ok(Self {
            instance,
            rotation,
            resolution,
            display_scale,
            clipboard,
            settings,
        })
    }

    fn update(
        &self,
        vm: &VmState,
        ready: bool,
        busy: bool,
        rotation: Option<Rotation>,
        config: &Config,
    ) {
        let resolution = &config.resolution;
        let commands = [
            (self.instance, START, !busy && !vm.ready()),
            (
                self.instance,
                STOP,
                !busy && !matches!(vm, VmState::Stopped),
            ),
            (self.instance, RESTART, ready),
            (self.instance, REFRESH, !busy),
            (self.instance, INSTALL, ready),
            (self.clipboard, CLIPBOARD_TO_ANDROID, ready),
            (self.clipboard, CLIPBOARD_TO_WINDOWS, ready),
            (self.settings, SETTINGS, !busy),
            (self.settings, SYSTEM_CHECK, !busy),
            (self.settings, WHPX_MANAGER, !busy),
            (self.settings, INSTANCE_MANAGER, !busy),
            (self.settings, SIDECAR_MANAGER, !busy),
            (self.settings, PAYLOAD_MANAGER, !busy),
            (self.settings, ADB_LOG, ready),
            (self.settings, DIAGNOSTICS, !busy),
        ];
        let enable = |menu, id, enabled| unsafe {
            let _ = EnableMenuItem(
                menu,
                id,
                MF_BYCOMMAND | if enabled { MF_ENABLED } else { MF_GRAYED },
            );
        };
        for (menu, id, enabled) in commands {
            enable(menu, id as u32, enabled);
        }
        for (index, &mode) in ROTATIONS.iter().enumerate() {
            let id = (ROTATE + index as i32) as u32;
            enable(self.rotation, id, ready);
            let flags = if rotation == Some(mode) {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
            unsafe { CheckMenuItem(self.rotation, id, flags.0) };
        }
        for (index, &size) in RESOLUTIONS.iter().enumerate() {
            let id = (RESOLUTION + index as i32) as u32;
            enable(self.resolution, id, !busy);
            let checked = size == resolution || (index == 0 && resolution.is_empty());
            unsafe {
                CheckMenuItem(
                    self.resolution,
                    id,
                    if checked {
                        MF_CHECKED.0
                    } else {
                        MF_UNCHECKED.0
                    },
                )
            };
        }
        for (index, &scale) in DISPLAY_SCALES.iter().enumerate() {
            let id = (DISPLAY_SCALE + index as i32) as u32;
            enable(self.display_scale, id, !busy);
            let flags = if scale == config.display_scale_percent.unwrap_or(100) {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };
            unsafe { CheckMenuItem(self.display_scale, id, flags.0) };
        }
        enable(self.resolution, CUSTOM_RESOLUTION as u32, !busy);
        let custom = !resolution.is_empty() && !RESOLUTIONS.contains(&resolution.as_str());
        let label = if custom {
            format!(
                "自訂(&C)（{}）…\tCtrl+Shift+D",
                resolution.replace('x', " × ")
            )
        } else {
            "自訂(&C)…\tCtrl+Shift+D".into()
        };
        let mut title = wide(&label);
        let item = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_STRING | MIIM_STATE,
            fState: (if busy { MFS_DISABLED } else { MFS_ENABLED })
                | if custom { MFS_CHECKED } else { MFS_UNCHECKED },
            dwTypeData: PWSTR(title.as_mut_ptr()),
            ..Default::default()
        };
        let _ =
            unsafe { SetMenuItemInfoW(self.resolution, CUSTOM_RESOLUTION as u32, false, &item) };
    }
}

struct Menu(HMENU);

impl Menu {
    fn popup(&self, title: &str, populate: impl FnOnce(&Self) -> Result<()>) -> Result<HMENU> {
        let menu = Self(unsafe { CreatePopupMenu()? });
        populate(&menu)?;
        let title = wide(title);
        let handle = menu.0;
        unsafe { AppendMenuW(self.0, MF_POPUP, handle.0 as usize, PCWSTR(title.as_ptr()))? };
        std::mem::forget(menu);
        Ok(handle)
    }

    fn item(&self, id: i32, title: &str) -> Result<()> {
        let title = wide(title);
        unsafe { AppendMenuW(self.0, MF_STRING, id as usize, PCWSTR(title.as_ptr()))? };
        Ok(())
    }

    fn separator(&self) -> Result<()> {
        unsafe { AppendMenuW(self.0, MF_SEPARATOR, 0, PCWSTR::null())? };
        Ok(())
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        let _ = unsafe { DestroyMenu(self.0) };
    }
}

pub struct Controls {
    pub window: HWND,
    instance: HINSTANCE,
    dpi: u32,
    font: Option<HFONT>,
}

impl Controls {
    pub fn new(window: HWND, instance: HINSTANCE) -> Self {
        Self {
            window,
            instance,
            dpi: unsafe { GetDpiForWindow(window) }.max(96),
            font: message_font(),
        }
    }

    pub fn button(&self, id: i32, title: &str) -> Result<HWND> {
        self.create(id, w!("BUTTON"), title, WS_TABSTOP, WINDOW_EX_STYLE(0))
    }

    pub fn create(
        &self,
        id: i32,
        class: PCWSTR,
        title: &str,
        style: WINDOW_STYLE,
        extended: WINDOW_EX_STYLE,
    ) -> Result<HWND> {
        let title = wide(title);
        let control = unsafe {
            CreateWindowExW(
                extended,
                class,
                PCWSTR(title.as_ptr()),
                WS_CHILD | WS_VISIBLE | style,
                0,
                0,
                1,
                1,
                Some(self.window),
                Some(HMENU(id as usize as _)),
                Some(self.instance),
                None,
            )
        }?;
        unsafe {
            let font = self
                .font
                .map(|font| font.0)
                .unwrap_or_else(|| GetStockObject(DEFAULT_GUI_FONT).0);
            SendMessageW(control, WM_SETFONT, Some(WPARAM(font as usize)), None);
        }
        Ok(control)
    }

    pub fn get(&self, id: i32) -> HWND {
        unsafe { GetDlgItem(Some(self.window), id) }.unwrap_or_default()
    }

    pub fn send(&self, id: i32, message: u32, wparam: usize, lparam: isize) -> isize {
        unsafe {
            SendMessageW(
                self.get(id),
                message,
                Some(WPARAM(wparam)),
                Some(LPARAM(lparam)),
            )
            .0
        }
    }

    pub fn set(&self, id: i32, text: &str) {
        let text = wide(text);
        let _ = unsafe { SetWindowTextW(self.get(id), PCWSTR(text.as_ptr())) };
    }

    pub fn value(&self, id: i32) -> String {
        let control = self.get(id);
        let length = unsafe { GetWindowTextLengthW(control) }.max(0) as usize;
        let mut buffer = vec![0; length + 1];
        let read = unsafe { GetWindowTextW(control, &mut buffer) }.max(0) as usize;
        String::from_utf16_lossy(&buffer[..read]).trim().to_owned()
    }

    pub fn scale(&self, value: i32) -> i32 {
        value * self.dpi as i32 / 96
    }

    pub fn place(&self, id: i32, x: i32, y: i32, width: i32, height: i32) {
        self.place_pixels(
            id,
            self.scale(x),
            self.scale(y),
            self.scale(width),
            self.scale(height),
        );
    }

    pub fn place_pixels(&self, id: i32, x: i32, y: i32, width: i32, height: i32) {
        let _ = unsafe { MoveWindow(self.get(id), x, y, width.max(1), height.max(1), true) };
    }
}

impl Drop for Controls {
    fn drop(&mut self) {
        if let Some(font) = self.font {
            let _ = unsafe { DeleteObject(font.into()) };
        }
    }
}

fn message_font() -> Option<HFONT> {
    let mut metrics = NONCLIENTMETRICSW {
        cbSize: std::mem::size_of::<NONCLIENTMETRICSW>() as u32,
        ..Default::default()
    };
    unsafe {
        SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            metrics.cbSize,
            Some((&mut metrics as *mut NONCLIENTMETRICSW).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .ok()?;
        let font = CreateFontIndirectW(&metrics.lfMessageFont);
        (!font.is_invalid()).then_some(font)
    }
}

pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(Some(0)).collect()
}

pub fn dropped_path(wparam: WPARAM) -> Result<PathBuf> {
    let drop = HDROP(wparam.0 as _);
    let path = unsafe {
        let count = DragQueryFileW(drop, u32::MAX, None);
        let path = if count == 1 {
            let length = DragQueryFileW(drop, 0, None) as usize;
            let mut buffer = vec![0; length + 1];
            let transferred = DragQueryFileW(drop, 0, Some(&mut buffer)) as usize;
            (transferred > 0)
                .then(|| PathBuf::from(std::ffi::OsString::from_wide(&buffer[..transferred])))
        } else {
            None
        };
        DragFinish(drop);
        path
    };
    path.context("請一次拖放一個 APK 或 XAPK 檔案。")
}

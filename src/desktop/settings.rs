use super::form::{Controls, run_dialog, size_dialog};
use super::{FilePicker, message, pick_file};
use crate::backend::Config;
use anyhow::{Context, Result};
use std::cell::RefCell;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::{BST_CHECKED, BST_UNCHECKED, EM_SETCUEBANNER, EM_SETLIMITTEXT};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

const INFO: i32 = 90;
const FIELDS: [(&str, Browse); 12] = [
    ("WHPX 設定檔", Browse::Profile),
    ("實例名稱", Browse::Text),
    ("記憶體 (MiB)", Browse::Text),
    ("vCPU", Browse::Text),
    ("WHPX 儲存 (GiB)", Browse::Text),
    ("SSH 連接埠", Browse::Text),
    ("ADB 連接埠", Browse::Text),
    ("WHPX 更新率 (Hz)", Browse::Text),
    ("預覽長邊 (px)", Browse::Text),
    ("預覽上限 (FPS)", Browse::Text),
    ("ADB 執行檔", Browse::Executable),
    ("scrcpy 執行檔", Browse::Executable),
];
const FIELD: i32 = 200;
const LABEL: i32 = 300;
const BROWSE: i32 = 400;
const PROFILE_ROW: i32 = 0;
const CPUS_ROW: i32 = 3;
const STORAGE_ROW: i32 = 4;
const VULKAN_COMPOSITOR: i32 = 500;
const AUDIO: i32 = 501;
const RESET: i32 = 502;
const RESOLUTION_LABEL: i32 = 510;
const RESOLUTION_EDIT: i32 = 511;
const APPLY: i32 = IDOK.0;
const CANCEL: i32 = IDCANCEL.0;

#[derive(Clone, Copy)]
enum Browse {
    Profile,
    Executable,
    Text,
}

struct Settings {
    instance: HINSTANCE,
    initial: Config,
    resolution_only: bool,
    controls: Option<Controls>,
    inferred: InferredFields,
    outcome: Option<Result<Config>>,
}

#[derive(Default)]
struct InferredFields {
    cpus: Option<String>,
    whpx_storage: Option<String>,
}

impl InferredFields {
    fn for_config(config: &Config) -> Self {
        Self {
            cpus: config
                .cpus
                .is_none()
                .then(|| config.default_cpus().to_string()),
            whpx_storage: if config.whpx_storage_gib.is_none() {
                config
                    .current_whpx_storage_gib()
                    .map(|size| size.to_string())
            } else {
                None
            },
        }
    }

    fn profile_changed(&mut self, c: &Controls) {
        let config = Config {
            gfxstream_profile: c.value(FIELD + PROFILE_ROW),
            ..Config::default()
        };
        let next = Self::for_config(&config);
        for (row, old, new) in [
            (CPUS_ROW, &mut self.cpus, next.cpus),
            (STORAGE_ROW, &mut self.whpx_storage, next.whpx_storage),
        ] {
            let id = FIELD + row;
            let value = c.value(id);
            if value.is_empty() || old.as_deref() == Some(&value) {
                c.set(id, new.as_deref().unwrap_or_default());
                *old = new;
            } else {
                *old = None;
            }
        }
    }
}

pub fn edit(owner: HWND, initial: &Config) -> Result<Option<Config>> {
    dialog(owner, initial, false)
}

pub fn edit_resolution(owner: HWND, initial: &Config) -> Result<Option<Config>> {
    dialog(owner, initial, true)
}

fn dialog(owner: HWND, initial: &Config, resolution_only: bool) -> Result<Option<Config>> {
    let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
    let state = RefCell::new(Settings {
        instance,
        initial: initial.clone(),
        resolution_only,
        controls: None,
        inferred: InferredFields::default(),
        outcome: None,
    });
    run_dialog(
        owner,
        instance,
        false,
        Some(dialog_proc),
        LPARAM(&state as *const RefCell<Settings> as isize),
    )
    .context("無法開啟 reDroid 設定。")?;
    state.into_inner().outcome.transpose()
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
    let state = unsafe { GetWindowLongPtrW(window, GWLP_USERDATA) } as *const RefCell<Settings>;
    let Some(state) = (unsafe { state.as_ref() }) else {
        return 0;
    };
    let Ok(mut state) = state.try_borrow_mut() else {
        return 0;
    };
    match kind {
        WM_INITDIALOG => {
            let result = if state.resolution_only {
                create_resolution(window, state.instance, &state.initial)
            } else {
                create(window, state.instance)
            };
            match result {
                Ok(controls) => {
                    if !state.resolution_only {
                        state.inferred = fill(&controls, &state.initial);
                    }
                    state.controls = Some(controls);
                }
                Err(err) => {
                    state.outcome = Some(Err(err));
                    let _ = unsafe { EndDialog(window, 0) };
                }
            }
            1
        }
        WM_CLOSE => {
            let _ = unsafe { EndDialog(window, 0) };
            1
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xffff) as i32;
            let event = (wparam.0 >> 16) as u32;
            let state = &mut *state;
            let Some(c) = &state.controls else {
                return 0;
            };
            if id == FIELD + PROFILE_ROW && event == EN_CHANGE {
                state.inferred.profile_changed(c);
                return 1;
            }
            if event != BN_CLICKED {
                return 0;
            }
            match id {
                APPLY => {
                    let result = if state.resolution_only {
                        let mut config = state.initial.clone();
                        config
                            .set_resolution(&c.value(RESOLUTION_EDIT))
                            .map(|()| config)
                    } else {
                        read(c, &state.initial, &state.inferred)
                    };
                    match result {
                        Ok(config) => {
                            state.outcome = Some(Ok(config));
                            let _ = unsafe { EndDialog(window, 1) };
                        }
                        Err(err) => message(
                            Some(window),
                            "設定有誤",
                            &format!("{err:#}"),
                            MB_ICONWARNING,
                        ),
                    }
                }
                CANCEL => {
                    let _ = unsafe { EndDialog(window, 0) };
                }
                RESET => {
                    state.inferred = fill(c, &Config::default());
                }
                id if id >= BROWSE && id < BROWSE + FIELDS.len() as i32 => {
                    let row = (id - BROWSE) as usize;
                    let field = FIELD + row as i32;
                    let (picker, target) = match FIELDS[row].1 {
                        Browse::Profile => (FilePicker::WhpxProfile, field),
                        Browse::Executable => (FilePicker::Executable, field),
                        Browse::Text => return 0,
                    };
                    match pick_file(window, picker) {
                        Ok(Some(path)) => {
                            c.set(target, &path.to_string_lossy());
                            if row as i32 == PROFILE_ROW {
                                state.inferred.profile_changed(c);
                            }
                        }
                        Ok(None) => {}
                        Err(err) => message(
                            Some(window),
                            "無法開啟檔案選擇器",
                            &format!("{err:#}"),
                            MB_ICONWARNING,
                        ),
                    }
                }
                _ => return 0,
            }
            1
        }
        _ => 0,
    }
}

fn create_resolution(window: HWND, instance: HINSTANCE, initial: &Config) -> Result<Controls> {
    let c = Controls::new(window, instance);
    unsafe { SetWindowTextW(window, w!("Android 解析度"))? };
    c.create(
        RESOLUTION_LABEL,
        w!("STATIC"),
        "寬 × 高（像素）",
        WINDOW_STYLE(0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(RESOLUTION_LABEL, 12, 12, 120, 22);
    c.create(
        RESOLUTION_EDIT,
        w!("EDIT"),
        "",
        WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        WS_EX_CLIENTEDGE,
    )?;
    c.place(RESOLUTION_EDIT, 136, 12, 150, 22);
    c.send(RESOLUTION_EDIT, EM_SETLIMITTEXT, 24, 0);
    c.send(
        RESOLUTION_EDIT,
        EM_SETCUEBANNER,
        0,
        w!("例如 720x1280").0 as isize,
    );
    if initial.resolution != "reset" {
        c.set(RESOLUTION_EDIT, &initial.resolution);
    }
    apply_buttons(&c, 130, 48)?;
    size_dialog(&c, 296, 82)?;
    Ok(c)
}

fn create(window: HWND, instance: HINSTANCE) -> Result<Controls> {
    let c = Controls::new(window, instance);
    unsafe { SetWindowTextW(window, w!("reDroid 設定"))? };
    c.create(
        INFO,
        w!("STATIC"),
        "僅使用 Windows WHPX／crosvm 後端；WSL2 後端與 QEMU 已移除。",
        WINDOW_STYLE(0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(INFO, 14, 10, 500, 21);
    let start_y = 40;
    for (index, (label, browse)) in FIELDS.iter().enumerate() {
        let index = index as i32;
        let y = start_y + index * 26;
        c.create(
            LABEL + index,
            w!("STATIC"),
            label,
            WINDOW_STYLE(0),
            WINDOW_EX_STYLE(0),
        )?;
        c.place(LABEL + index, 14, y, 136, 21);
        let width = if matches!(browse, Browse::Text) {
            316
        } else {
            282
        };
        c.create(
            FIELD + index,
            w!("EDIT"),
            "",
            WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            WS_EX_CLIENTEDGE,
        )?;
        c.place(FIELD + index, 154, y, width, 21);
        c.send(FIELD + index, EM_SETLIMITTEXT, 4096, 0);
        if !matches!(browse, Browse::Text) {
            c.button(BROWSE + index, "…")?;
            c.place(BROWSE + index, 442, y, 34, 21);
        }
    }
    for (index, cue) in [
        (0, "選擇 WHPX 設定檔"),
        (3, "留空使用預設 vCPU 數"),
        (4, "留空沿用容量，raw 磁碟可擴充"),
        (7, "留空沿用客體，或輸入 30、60"),
        (8, "留空自動（1280），0 原始解析度"),
        (9, "留空跟隨 Android，或輸入 30、60"),
    ] {
        c.send(
            FIELD + index,
            EM_SETCUEBANNER,
            0,
            super::wide(cue).as_ptr() as isize,
        );
    }
    for (id, label, y) in [
        (VULKAN_COMPOSITOR, "WHPX Vulkan 介面合成（實驗性）", 364),
        (AUDIO, "播放音訊到 Windows", 388),
    ] {
        c.create(
            id,
            w!("BUTTON"),
            label,
            WS_TABSTOP | WINDOW_STYLE(BS_AUTOCHECKBOX as u32),
            WINDOW_EX_STYLE(0),
        )?;
        c.place(id, 14, y, 300, 22);
    }
    c.button(RESET, "預設值")?;
    c.place(RESET, 14, 424, 76, 24);
    apply_buttons(&c, 320, 424)?;
    size_dialog(&c, 486, 462)?;
    Ok(c)
}

fn apply_buttons(c: &Controls, x: i32, y: i32) -> Result<()> {
    c.create(
        APPLY,
        w!("BUTTON"),
        "套用",
        WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(APPLY, x, y, 72, 24);
    c.button(CANCEL, "取消")?;
    c.place(CANCEL, x + 78, y, 72, 24);
    unsafe { SendMessageW(c.window, DM_SETDEFID, Some(WPARAM(APPLY as usize)), None) };
    Ok(())
}

fn read(c: &Controls, initial: &Config, inferred: &InferredFields) -> Result<Config> {
    let value = |row: i32| c.value(FIELD + row);
    let cpus = value(CPUS_ROW);
    let storage = value(STORAGE_ROW);
    let refresh = value(7);
    let preview_size = value(8);
    let preview_fps = value(9);
    let config = Config {
        gfxstream_profile: value(PROFILE_ROW),
        refresh_rate_hz: if refresh.is_empty() {
            None
        } else {
            Some(refresh.parse().context("WHPX 更新率需為整數 Hz。")?)
        },
        vulkan_compositor: c.send(VULKAN_COMPOSITOR, BM_GETCHECK, 0, 0) == BST_CHECKED.0 as isize,
        instance: value(1),
        memory_mib: value(2).parse().context("記憶體需為整數 MiB。")?,
        cpus: if cpus.is_empty() || inferred.cpus.as_deref() == Some(&cpus) {
            None
        } else {
            Some(cpus.parse().context("vCPU 需為整數。")?)
        },
        whpx_storage_gib: if storage.is_empty()
            || inferred.whpx_storage.as_deref() == Some(&storage)
        {
            None
        } else {
            Some(storage.parse().context("WHPX 儲存容量需為整數 GiB。")?)
        },
        ssh_port: value(5).parse().context("請輸入有效的 SSH 連接埠。")?,
        adb_port: value(6).parse().context("請輸入有效的 ADB 連接埠。")?,
        resolution: initial.resolution.clone(),
        display_scale_percent: initial.display_scale_percent,
        adb: value(10),
        scrcpy: value(11),
        audio: c.send(AUDIO, BM_GETCHECK, 0, 0) == BST_CHECKED.0 as isize,
        preview_max_size: if preview_size.is_empty() {
            None
        } else {
            Some(preview_size.parse().context("預覽長邊需為整數像素。")?)
        },
        preview_max_fps: if preview_fps.is_empty() {
            None
        } else {
            Some(preview_fps.parse().context("預覽上限需為整數 FPS。")?)
        },
    };
    config.validate()?;
    Ok(config)
}

fn fill(c: &Controls, config: &Config) -> InferredFields {
    let inferred = InferredFields::for_config(config);
    for (row, text) in [
        (0, config.gfxstream_profile.clone()),
        (1, config.instance.clone()),
        (2, config.memory_mib.to_string()),
        (3, config.effective_cpus().to_string()),
        (
            4,
            config
                .whpx_storage_gib
                .map(|size| size.to_string())
                .or_else(|| inferred.whpx_storage.clone())
                .unwrap_or_default(),
        ),
        (5, config.ssh_port.to_string()),
        (6, config.adb_port.to_string()),
        (
            7,
            config
                .refresh_rate_hz
                .map(|hz| hz.to_string())
                .unwrap_or_default(),
        ),
        (
            8,
            config
                .preview_max_size
                .map(|size| size.to_string())
                .unwrap_or_default(),
        ),
        (
            9,
            config
                .preview_max_fps
                .map(|fps| fps.to_string())
                .unwrap_or_default(),
        ),
        (10, config.adb.clone()),
        (11, config.scrcpy.clone()),
    ] {
        c.set(FIELD + row, &text);
    }
    for (id, enabled) in [
        (AUDIO, config.audio),
        (VULKAN_COMPOSITOR, config.vulkan_compositor),
    ] {
        let checked = if enabled { BST_CHECKED } else { BST_UNCHECKED };
        c.send(id, BM_SETCHECK, checked.0 as usize, 0);
    }
    inferred
}

use super::form::{Controls, run_dialog, size_dialog, wide};
use crate::backend::Config;
use crate::instances::{self, SavedInstance, VmBackup};
use crate::sidecar::format_bytes;
use anyhow::{Context, Result};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::SS_LEFT;
use windows::Win32::UI::Controls::{EM_SETCUEBANNER, PBM_SETPOS, PBM_SETRANGE32, PROGRESS_CLASSW};
use windows::Win32::UI::Input::KeyboardAndMouse::EnableWindow;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const INFO: i32 = 100;
const PROFILE_LIST: i32 = 101;
const PROFILE_NAME_LABEL: i32 = 102;
const PROFILE_NAME: i32 = 103;
const SAVE_PROFILE: i32 = 104;
const APPLY_PROFILE: i32 = 105;
const RENAME_PROFILE: i32 = 106;
const DELETE_PROFILE: i32 = 107;
const BACKUP_INFO: i32 = 108;
const BACKUP_LIST: i32 = 109;
const BACKUP_LABEL_LABEL: i32 = 110;
const BACKUP_LABEL: i32 = 111;
const CREATE_BACKUP: i32 = 112;
const RESTORE_BACKUP: i32 = 113;
const DELETE_BACKUP: i32 = 114;
const CANCEL_OP: i32 = 115;
const PROGRESS: i32 = 116;
const STATUS: i32 = 117;
const CLOSE: i32 = IDCANCEL.0;
const TIMER: usize = 1;

enum WorkerMessage {
    Progress { current: u64, total: u64 },
    Done(std::result::Result<WorkerDone, String>),
}

enum WorkerDone {
    BackupCreated(String),
    Restored(String),
}

#[derive(Clone, Copy)]
enum TaskKind {
    Backup,
    Restore,
}

struct Manager {
    instance: HINSTANCE,
    config: Config,
    controls: Option<Controls>,
    profiles: Vec<SavedInstance>,
    backups: Vec<VmBackup>,
    task: Option<mpsc::Receiver<WorkerMessage>>,
    task_kind: Option<TaskKind>,
    cancel: Option<Arc<AtomicBool>>,
    outcome: Option<Config>,
    status: String,
}

pub fn show(owner: HWND, initial: &Config) -> Result<Option<Config>> {
    let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
    let state = RefCell::new(Manager {
        instance,
        config: initial.clone(),
        controls: None,
        profiles: Vec::new(),
        backups: Vec::new(),
        task: None,
        task_kind: None,
        cancel: None,
        outcome: None,
        status: "儲存或套用實例設定檔，或建立／還原 VM 磁碟快照（需先關閉 VM）。".into(),
    });
    run_dialog(
        owner,
        instance,
        false,
        Some(dialog_proc),
        LPARAM(&state as *const RefCell<Manager> as isize),
    )
    .context("無法開啟實例設定檔管理。")?;
    Ok(state.into_inner().outcome)
}

impl Manager {
    fn current_running(&self) -> bool {
        instances::resolve_disk(&self.config).is_ok_and(|disk| instances::disk_in_use(&disk))
    }

    fn set_status(&self, text: &str) {
        if let Some(c) = &self.controls {
            c.set(STATUS, text);
        }
    }

    fn set_busy(&self, busy: bool) {
        if let Some(c) = &self.controls {
            for id in [
                SAVE_PROFILE,
                APPLY_PROFILE,
                RENAME_PROFILE,
                DELETE_PROFILE,
                CREATE_BACKUP,
                RESTORE_BACKUP,
                DELETE_BACKUP,
                CLOSE,
            ] {
                unsafe {
                    let _ = EnableWindow(c.get(id), !busy);
                }
            }
            unsafe {
                let _ = EnableWindow(c.get(PROFILE_LIST), !busy);
                let _ = EnableWindow(c.get(BACKUP_LIST), !busy);
                let _ = EnableWindow(c.get(CANCEL_OP), busy);
            }
        }
    }

    fn refresh_profiles(&mut self) {
        let Ok(profiles) = instances::list_instances() else {
            self.profiles.clear();
            return;
        };
        self.profiles = profiles;
        let Some(c) = &self.controls else {
            return;
        };
        c.send(PROFILE_LIST, LB_RESETCONTENT, 0, 0);
        for profile in &self.profiles {
            let active = profile.config == self.config;
            let text = format!(
                "{} {}　實例 {}｜記憶體 {} MiB｜vCPU {}｜更新率 {}｜{}",
                if active { "★ 使用中" } else { "　" },
                profile.name,
                profile.config.instance,
                profile.config.memory_mib,
                profile.config.effective_cpus(),
                profile
                    .config
                    .refresh_rate_hz
                    .map(|hz| format!("{hz} Hz"))
                    .unwrap_or_else(|| "跟隨客體".into()),
                profile.config.gfxstream_profile
            );
            let text = wide(&text);
            c.send(PROFILE_LIST, LB_ADDSTRING, 0, text.as_ptr() as isize);
        }
        let count = c.send(PROFILE_LIST, LB_GETCOUNT, 0, 0) as i32;
        if count > 0 {
            c.send(PROFILE_LIST, LB_SETCURSEL, 0, 0);
        }
    }

    fn refresh_backups(&mut self) {
        let instance = self.config.instance.trim();
        let instance = if instance.is_empty() {
            "default"
        } else {
            instance
        };
        self.backups = instances::list_backups(instance).unwrap_or_default();
        let Some(c) = &self.controls else {
            return;
        };
        c.set(
            BACKUP_INFO,
            &format!(
                "VM 磁碟快照（實例 {}；儲存於 {}；建立與還原前請先關閉 VM）",
                instance,
                instances::backups_root()
                    .map(|path| path.join(instance).display().to_string())
                    .unwrap_or_else(|_| "(無法讀取備份目錄)".into())
            ),
        );
        c.send(BACKUP_LIST, LB_RESETCONTENT, 0, 0);
        for backup in &self.backups {
            let text = format!(
                "{}｜{}｜磁碟 {}｜{}｜配置 {}",
                backup.metadata.label,
                backup.metadata.created_display,
                backup.metadata.disk_name,
                format_bytes(backup.metadata.disk_size),
                format_bytes(backup.metadata.allocated_bytes)
            );
            let text = wide(&text);
            c.send(BACKUP_LIST, LB_ADDSTRING, 0, text.as_ptr() as isize);
        }
        let count = c.send(BACKUP_LIST, LB_GETCOUNT, 0, 0) as i32;
        if count > 0 {
            c.send(BACKUP_LIST, LB_SETCURSEL, 0, 0);
        }
    }

    fn selected_profile(&self) -> Option<usize> {
        let c = self.controls.as_ref()?;
        let index = c.send(PROFILE_LIST, LB_GETCURSEL, 0, 0) as i32;
        (index >= 0 && (index as usize) < self.profiles.len()).then_some(index as usize)
    }

    fn selected_backup(&self) -> Option<usize> {
        let c = self.controls.as_ref()?;
        let index = c.send(BACKUP_LIST, LB_GETCURSEL, 0, 0) as i32;
        (index >= 0 && (index as usize) < self.backups.len()).then_some(index as usize)
    }

    fn save_profile(&mut self, window: HWND) {
        let Some(c) = &self.controls else {
            return;
        };
        let name = match instances::validate_label(&c.value(PROFILE_NAME), "實例設定檔名稱")
        {
            Ok(name) => name,
            Err(error) => {
                super::message(
                    Some(window),
                    "實例設定檔名稱無效",
                    &format!("{error:#}"),
                    MB_ICONWARNING,
                );
                return;
            }
        };
        if self.config.gfxstream_profile.trim().is_empty() {
            super::message(
                Some(window),
                "尚未設定 WHPX 設定檔",
                "請先從「設定 → WHPX 設定管理」建立或選擇 WHPX 設定檔。",
                MB_ICONWARNING,
            );
            return;
        }
        if let Err(error) = self.config.validate() {
            super::message(
                Some(window),
                "目前設定無效",
                &format!("{error:#}"),
                MB_ICONWARNING,
            );
            return;
        }
        let Ok(directory) = instances::instances_dir() else {
            return;
        };
        let path = directory.join(format!("{name}.json"));
        if path.exists()
            && !confirm(
                window,
                "覆蓋實例設定檔？",
                &format!("實例設定檔「{name}」已存在，要覆蓋嗎？"),
            )
        {
            return;
        }
        match instances::save_instance(&name, &self.config) {
            Ok(path) => {
                self.refresh_profiles();
                if let Some(c) = &self.controls
                    && let Some(index) = self.profiles.iter().position(|entry| entry.name == name)
                {
                    c.send(PROFILE_LIST, LB_SETCURSEL, index, 0);
                    c.set(PROFILE_NAME, &name);
                }
                self.set_status(&format!("已儲存實例設定檔「{name}」：{}", path.display()));
            }
            Err(error) => super::message(
                Some(window),
                "無法儲存實例設定檔",
                &format!("{error:#}"),
                MB_ICONWARNING,
            ),
        }
    }

    fn apply_profile(&mut self, window: HWND) {
        let Some(index) = self.selected_profile() else {
            self.set_status("請先選擇要套用的實例設定檔。");
            return;
        };
        let config = self.profiles[index].config.clone();
        if config == self.config {
            self.set_status("所選設定檔與目前設定相同。");
            return;
        }
        if let Err(error) = config.validate() {
            super::message(
                Some(window),
                "所選設定檔無效",
                &format!("{error:#}"),
                MB_ICONWARNING,
            );
            return;
        }
        if self.current_running() {
            super::message(
                Some(window),
                "VM 正在執行",
                "請先從「實例 → 關機」關閉目前 VM，再套用其他實例設定檔。",
                MB_ICONWARNING,
            );
            return;
        }
        let name = self.profiles[index].name.clone();
        self.outcome = Some(config);
        self.set_status(&format!("已選擇實例設定檔「{name}」，關閉視窗後套用。"));
        let _ = unsafe { EndDialog(window, 1) };
    }

    fn rename_profile(&mut self, window: HWND) {
        let Some(index) = self.selected_profile() else {
            self.set_status("請先選擇要重新命名的實例設定檔。");
            return;
        };
        let Some(c) = &self.controls else {
            return;
        };
        let old = self.profiles[index].name.clone();
        let new = match instances::validate_label(&c.value(PROFILE_NAME), "實例設定檔名稱") {
            Ok(name) => name,
            Err(error) => {
                super::message(
                    Some(window),
                    "實例設定檔名稱無效",
                    &format!("{error:#}"),
                    MB_ICONWARNING,
                );
                return;
            }
        };
        if old == new {
            self.set_status("新舊名稱相同。");
            return;
        }
        match instances::rename_instance(&old, &new) {
            Ok(path) => {
                self.refresh_profiles();
                if let Some(c) = &self.controls
                    && let Some(index) = self.profiles.iter().position(|entry| entry.name == new)
                {
                    c.send(PROFILE_LIST, LB_SETCURSEL, index, 0);
                    c.set(PROFILE_NAME, &new);
                }
                self.set_status(&format!(
                    "已將「{old}」重新命名為「{new}」：{}",
                    path.display()
                ));
            }
            Err(error) => super::message(
                Some(window),
                "無法重新命名實例設定檔",
                &format!("{error:#}"),
                MB_ICONWARNING,
            ),
        }
    }

    fn delete_profile(&mut self, window: HWND) {
        let Some(index) = self.selected_profile() else {
            self.set_status("請先選擇要刪除的實例設定檔。");
            return;
        };
        let name = self.profiles[index].name.clone();
        if !confirm(
            window,
            "刪除實例設定檔？",
            &format!("確定要刪除實例設定檔「{name}」嗎？\nWHPX 設定檔與 VM 磁碟不會被刪除。"),
        ) {
            return;
        }
        match instances::delete_instance(&name) {
            Ok(()) => {
                self.refresh_profiles();
                if let Some(c) = &self.controls {
                    c.set(PROFILE_NAME, "");
                }
                self.set_status(&format!("已刪除實例設定檔「{name}」。"));
            }
            Err(error) => super::message(
                Some(window),
                "無法刪除實例設定檔",
                &format!("{error:#}"),
                MB_ICONWARNING,
            ),
        }
    }

    fn begin_backup(&mut self) {
        if self.task.is_some() {
            return;
        }
        let Some(c) = &self.controls else {
            return;
        };
        let label = c.value(BACKUP_LABEL);
        let config = self.config.clone();
        self.task_kind = Some(TaskKind::Backup);
        self.start_task(move |cancel, progress| {
            instances::create_backup(&config, &label, cancel, progress)
                .map(|backup| WorkerDone::BackupCreated(backup.metadata.label))
                .map_err(|error| format!("{error:#}"))
        });
    }

    fn begin_restore(&mut self, window: HWND) {
        if self.task.is_some() {
            return;
        }
        let Some(index) = self.selected_backup() else {
            self.set_status("請先選擇要還原的 VM 磁碟快照。");
            return;
        };
        let backup = self.backups[index].clone();
        if !confirm(
            window,
            "還原 VM 磁碟快照？",
            &format!(
                "確定要將 VM 磁碟還原為快照「{}」（{}）嗎？\n目前 VM 磁碟內容會被取代；WHPX 設定檔與其他檔案不受影響。",
                backup.metadata.label, backup.metadata.created_display
            ),
        ) {
            return;
        }
        let config = self.config.clone();
        let label = backup.metadata.label.clone();
        self.task_kind = Some(TaskKind::Restore);
        self.start_task(move |cancel, progress| {
            instances::restore_backup(&backup, &config, cancel, progress)
                .map(|()| WorkerDone::Restored(label))
                .map_err(|error| format!("{error:#}"))
        });
    }

    fn delete_backup(&mut self, window: HWND) {
        if self.task.is_some() {
            return;
        }
        let Some(index) = self.selected_backup() else {
            self.set_status("請先選擇要刪除的 VM 磁碟快照。");
            return;
        };
        let backup = self.backups[index].clone();
        if !confirm(
            window,
            "刪除 VM 磁碟快照？",
            &format!(
                "確定要刪除快照「{}」（{}）嗎？\n快照目錄與其中的磁碟備份會永久刪除。",
                backup.metadata.label, backup.metadata.created_display
            ),
        ) {
            return;
        }
        match instances::delete_backup(&backup) {
            Ok(()) => {
                self.refresh_backups();
                self.set_status(&format!("已刪除快照「{}」。", backup.metadata.label));
            }
            Err(error) => super::message(
                Some(window),
                "無法刪除 VM 磁碟快照",
                &format!("{error:#}"),
                MB_ICONWARNING,
            ),
        }
    }

    fn start_task(
        &mut self,
        operation: impl FnOnce(
            &AtomicBool,
            &mut dyn FnMut(u64, u64),
        ) -> std::result::Result<WorkerDone, String>
        + Send
        + 'static,
    ) {
        let Some(c) = &self.controls else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(cancel.clone());
        let (sender, receiver) = mpsc::channel();
        self.task = Some(receiver);
        self.set_busy(true);
        let phase = match self.task_kind {
            Some(TaskKind::Restore) => "還原 VM 磁碟快照",
            _ => "建立 VM 磁碟快照",
        };
        self.set_status(&format!("{phase}…"));
        c.send(PROGRESS, PBM_SETRANGE32, 0, 1000);
        c.send(PROGRESS, PBM_SETPOS, 0, 0);
        let _ = thread::Builder::new()
            .name("vm-snapshot".into())
            .spawn(move || {
                let mut last = Instant::now() - Duration::from_secs(1);
                let mut progress = |current: u64, total: u64| {
                    if last.elapsed() >= Duration::from_millis(120) {
                        last = Instant::now();
                        let _ = sender.send(WorkerMessage::Progress { current, total });
                    }
                };
                let result = operation(&cancel, &mut progress);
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
                WorkerMessage::Progress { current, total } => {
                    if let Some(c) = &self.controls {
                        let position = if total > 0 {
                            ((current.min(total) as u128 * 1000) / total as u128) as usize
                        } else {
                            0
                        };
                        c.send(PROGRESS, PBM_SETPOS, position, 0);
                        let phase = match self.task_kind {
                            Some(TaskKind::Restore) => "還原 VM 磁碟快照",
                            _ => "建立 VM 磁碟快照",
                        };
                        c.set(
                            STATUS,
                            &format!(
                                "{phase}：{} / {}（{}%）",
                                format_bytes(current.min(total)),
                                format_bytes(total),
                                position / 10
                            ),
                        );
                    }
                }
                WorkerMessage::Done(result) => {
                    self.task = None;
                    self.cancel = None;
                    self.set_busy(false);
                    match result {
                        Ok(WorkerDone::BackupCreated(label)) => {
                            self.refresh_backups();
                            if let Some(c) = &self.controls {
                                c.set(BACKUP_LABEL, "");
                                c.send(PROGRESS, PBM_SETPOS, 1000, 0);
                            }
                            self.set_status(&format!("已建立 VM 磁碟快照「{label}」。"));
                        }
                        Ok(WorkerDone::Restored(label)) => {
                            if let Some(c) = &self.controls {
                                c.send(PROGRESS, PBM_SETPOS, 1000, 0);
                            }
                            self.set_status(&format!("已還原 VM 磁碟快照「{label}」。"));
                        }
                        Err(error) => {
                            if error.contains("已取消") {
                                self.set_status("已取消。");
                            } else {
                                super::message(
                                    self.controls.as_ref().map(|c| c.window),
                                    "VM 磁碟快照作業失敗",
                                    &error,
                                    MB_ICONWARNING,
                                );
                                self.set_status(&format!("VM 磁碟快照作業失敗：{error}"));
                            }
                            if let Some(c) = &self.controls {
                                c.send(PROGRESS, PBM_SETPOS, 0, 0);
                            }
                        }
                    }
                }
            }
        }
    }
}

fn confirm(owner: HWND, title: &str, body: &str) -> bool {
    let title = wide(title);
    let body = wide(body);
    unsafe {
        MessageBoxW(
            Some(owner),
            PCWSTR(body.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
        ) == IDYES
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
                    state.refresh_profiles();
                    state.refresh_backups();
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
            0
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xffff) as i32;
            let event = (wparam.0 >> 16) as u32;
            if state.task.is_some() {
                if event == BN_CLICKED && id == CANCEL_OP {
                    if let Some(cancel) = &state.cancel {
                        cancel.store(true, Ordering::Relaxed);
                        state.set_status("正在取消…");
                    }
                }
                return 1;
            }
            if id == PROFILE_LIST && event == LBN_SELCHANGE {
                if let Some(index) = state.selected_profile()
                    && let Some(c) = &state.controls
                {
                    c.set(PROFILE_NAME, &state.profiles[index].name);
                }
                return 1;
            }
            if id == BACKUP_LIST && event == LBN_SELCHANGE {
                return 1;
            }
            if event != BN_CLICKED {
                return 0;
            }
            match id {
                SAVE_PROFILE => state.save_profile(window),
                APPLY_PROFILE => state.apply_profile(window),
                RENAME_PROFILE => state.rename_profile(window),
                DELETE_PROFILE => state.delete_profile(window),
                CREATE_BACKUP => state.begin_backup(),
                RESTORE_BACKUP => state.begin_restore(window),
                DELETE_BACKUP => state.delete_backup(window),
                CANCEL_OP => {}
                CLOSE => {
                    let _ = unsafe { EndDialog(window, 0) };
                }
                _ => return 0,
            }
            1
        }
        WM_CLOSE => {
            if state.task.is_none() {
                let _ = unsafe { EndDialog(window, 0) };
            } else {
                state.set_status("請先等待或取消目前的快照作業。");
            }
            1
        }
        _ => 0,
    }
}

fn create(window: HWND, instance: HINSTANCE) -> Result<Controls> {
    let c = Controls::new(window, instance);
    unsafe { SetWindowTextW(window, w!("實例設定檔與 VM 磁碟快照"))? };
    c.create(
        INFO,
        w!("STATIC"),
        "儲存多組 reDroid 設定（實例、WHPX 設定檔、記憶體、vCPU、連接埠、解析度與預覽）以便切換；VM 磁碟快照會將目前 WHPX 設定檔的 .raw 磁碟以疏鬆方式備份到本機，還原前請先關閉 VM。",
        WINDOW_STYLE(SS_LEFT.0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(INFO, 14, 10, 750, 36);
    c.create(
        PROFILE_LIST_LABEL,
        w!("STATIC"),
        "實例設定檔",
        WINDOW_STYLE(0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(PROFILE_LIST_LABEL, 14, 52, 200, 21);
    c.create(
        PROFILE_LIST,
        w!("LISTBOX"),
        "",
        WS_TABSTOP
            | WS_VSCROLL
            | WS_BORDER
            | WINDOW_STYLE(LBS_NOTIFY as u32 | LBS_NOINTEGRALHEIGHT as u32),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(PROFILE_LIST, 14, 74, 750, 106);
    c.create(
        PROFILE_NAME_LABEL,
        w!("STATIC"),
        "名稱",
        WINDOW_STYLE(0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(PROFILE_NAME_LABEL, 14, 190, 48, 22);
    c.create(
        PROFILE_NAME,
        w!("EDIT"),
        "",
        WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        WS_EX_CLIENTEDGE,
    )?;
    c.place(PROFILE_NAME, 64, 190, 254, 22);
    c.send(
        PROFILE_NAME,
        EM_SETCUEBANNER,
        0,
        wide("實例設定檔名稱（英數字、-、_）").as_ptr() as isize,
    );
    c.button(SAVE_PROFILE, "儲存目前設定")?;
    c.place(SAVE_PROFILE, 326, 188, 112, 26);
    c.button(APPLY_PROFILE, "套用所選")?;
    c.place(APPLY_PROFILE, 444, 188, 96, 26);
    c.button(RENAME_PROFILE, "重新命名")?;
    c.place(RENAME_PROFILE, 546, 188, 96, 26);
    c.button(DELETE_PROFILE, "刪除")?;
    c.place(DELETE_PROFILE, 648, 188, 116, 26);
    c.create(
        BACKUP_INFO,
        w!("STATIC"),
        "",
        WINDOW_STYLE(0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(BACKUP_INFO, 14, 230, 750, 21);
    c.create(
        BACKUP_LIST,
        w!("LISTBOX"),
        "",
        WS_TABSTOP
            | WS_VSCROLL
            | WS_BORDER
            | WINDOW_STYLE(LBS_NOTIFY as u32 | LBS_NOINTEGRALHEIGHT as u32),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(BACKUP_LIST, 14, 254, 750, 112);
    c.create(
        BACKUP_LABEL_LABEL,
        w!("STATIC"),
        "快照名稱",
        WINDOW_STYLE(0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(BACKUP_LABEL_LABEL, 14, 378, 76, 22);
    c.create(
        BACKUP_LABEL,
        w!("EDIT"),
        "",
        WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
        WS_EX_CLIENTEDGE,
    )?;
    c.place(BACKUP_LABEL, 94, 378, 264, 22);
    c.send(
        BACKUP_LABEL,
        EM_SETCUEBANNER,
        0,
        wide("選填，預設為時間").as_ptr() as isize,
    );
    c.button(CREATE_BACKUP, "建立快照／備份")?;
    c.place(CREATE_BACKUP, 370, 376, 140, 26);
    c.button(RESTORE_BACKUP, "還原所選快照")?;
    c.place(RESTORE_BACKUP, 518, 376, 126, 26);
    c.button(DELETE_BACKUP, "刪除所選快照")?;
    c.place(DELETE_BACKUP, 652, 376, 112, 26);
    c.create(
        PROGRESS,
        PROGRESS_CLASSW,
        "",
        WINDOW_STYLE(0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(PROGRESS, 14, 412, 750, 16);
    c.send(PROGRESS, PBM_SETRANGE32, 0, 1000);
    c.create(
        STATUS,
        w!("STATIC"),
        "",
        WINDOW_STYLE(SS_LEFT.0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(STATUS, 14, 434, 750, 40);
    c.button(CANCEL_OP, "取消")?;
    c.place(CANCEL_OP, 14, 480, 76, 26);
    c.button(CLOSE, "關閉")?;
    c.place(CLOSE, 688, 480, 76, 26);
    size_dialog(&c, 778, 520)?;
    Ok(c)
}

const PROFILE_LIST_LABEL: i32 = 118;

use super::form::{Controls, run_dialog, size_dialog};
use super::{FilePicker, pick_file};
use crate::backend::{Config, WhpxProfile};
use crate::payload;
use anyhow::{Context, Result, ensure};
use std::cell::RefCell;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemServices::SS_LEFT;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

const FIELDS: [(&str, Browse); 15] = [
    ("WHPX 設定檔", Browse::Profile),
    ("crosvm.exe", Browse::File("crosvm.exe")),
    ("gfxstream 目錄", Browse::Directory),
    ("ANGLE 目錄", Browse::Directory),
    ("VM 磁碟 (.raw)", Browse::File("raw")),
    ("核心", Browse::File("kernel")),
    ("initrd", Browse::File("initrd")),
    ("root_partition_id", Browse::Text),
    ("guest_parameters", Browse::Text),
    ("SSH 使用者", Browse::Text),
    ("SSH 私鑰", Browse::File("key")),
    ("SSH known_hosts", Browse::File("known_hosts")),
    ("Host key alias", Browse::Text),
    ("客體 gfxstream 目錄", Browse::Text),
    ("客體 Android 容器", Browse::Text),
];
const FIELD_BASE: i32 = 200;
const LABEL_BASE: i32 = 300;
const BROWSE_BASE: i32 = 400;
const INFO: i32 = 100;
const VALIDATE: i32 = 101;
const SCAN: i32 = 102;
const APPLY: i32 = IDOK.0;
const CANCEL: i32 = IDCANCEL.0;

#[derive(Clone, Copy)]
enum Browse {
    Profile,
    File(&'static str),
    Directory,
    Text,
}

struct Manager {
    instance: HINSTANCE,
    initial: Config,
    controls: Option<Controls>,
    outcome: Option<PathBuf>,
}

pub fn show(owner: HWND, initial: &Config) -> Result<Option<PathBuf>> {
    let instance = HINSTANCE(unsafe { GetModuleHandleW(None)? }.0);
    let state = RefCell::new(Manager {
        instance,
        initial: initial.clone(),
        controls: None,
        outcome: None,
    });
    run_dialog(
        owner,
        instance,
        false,
        Some(dialog_proc),
        LPARAM(&state as *const RefCell<Manager> as isize),
    )
    .context("無法開啟 WHPX 設定管理。")?;
    Ok(state.into_inner().outcome)
}

fn default_profile_path() -> String {
    env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .map(|path| {
            path.join("reDroid Desktop")
                .join("whpx-profile.json")
                .to_string_lossy()
                .into_owned()
        })
        .unwrap_or_default()
}

impl Manager {
    fn initial_path(&self) -> String {
        if self.initial.gfxstream_profile.trim().is_empty() {
            default_profile_path()
        } else {
            self.initial.gfxstream_profile.clone()
        }
    }
}

fn load_profile_into(c: &Controls, path: &str) {
    c.set(FIELD_BASE, path);
    let path = Path::new(path);
    if !path.is_file() {
        return;
    }
    let Ok(profile) = WhpxProfile::read(path) else {
        return;
    };
    set_profile(c, &profile);
}

fn set_profile(c: &Controls, profile: &WhpxProfile) {
    let values = [
        profile.crosvm.to_string_lossy().into_owned(),
        profile.gfxstream_directory.to_string_lossy().into_owned(),
        profile.angle_directory.to_string_lossy().into_owned(),
        profile.disk.to_string_lossy().into_owned(),
        profile.kernel.to_string_lossy().into_owned(),
        profile.initrd.to_string_lossy().into_owned(),
        profile.root_partition_id.clone(),
        profile.guest_parameters.clone(),
        profile.ssh_user.clone(),
        profile.ssh_identity.to_string_lossy().into_owned(),
        profile.ssh_known_hosts.to_string_lossy().into_owned(),
        profile.ssh_host_key_alias.clone(),
        profile.guest_vendor_directory.clone(),
        profile.guest_container.clone(),
    ];
    for (offset, value) in values.iter().enumerate() {
        c.set(FIELD_BASE + 1 + offset as i32, value);
    }
}

fn read_profile(c: &Controls) -> Result<(PathBuf, WhpxProfile)> {
    validate_control_paths(c)?;
    let value = |index: i32| c.value(FIELD_BASE + index);
    let path = PathBuf::from(value(0));
    let profile = WhpxProfile {
        crosvm: PathBuf::from(value(1)),
        gfxstream_directory: PathBuf::from(value(2)),
        angle_directory: PathBuf::from(value(3)),
        disk: PathBuf::from(value(4)),
        kernel: PathBuf::from(value(5)),
        initrd: PathBuf::from(value(6)),
        root_partition_id: value(7),
        guest_parameters: value(8),
        ssh_user: value(9),
        ssh_identity: PathBuf::from(value(10)),
        ssh_known_hosts: PathBuf::from(value(11)),
        ssh_host_key_alias: value(12),
        guest_vendor_directory: value(13),
        guest_container: value(14),
    };
    profile.validate(&path)?;
    Ok((path, profile))
}

fn validate_control_paths(c: &Controls) -> Result<()> {
    let path = c.value(FIELD_BASE);
    ensure!(
        !path.trim().is_empty() && Path::new(&path).is_absolute(),
        "WHPX 設定檔路徑需為完整路徑。"
    );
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
            let path = state.initial_path();
            match create(window, state.instance) {
                Ok(c) => {
                    load_profile_into(&c, &path);
                    state.controls = Some(c);
                }
                Err(_) => {
                    let _ = unsafe { EndDialog(window, 0) };
                }
            }
            1
        }
        WM_COMMAND => {
            let id = (wparam.0 & 0xffff) as i32;
            let event = (wparam.0 >> 16) as u32;
            let Some(c) = &state.controls else {
                return 0;
            };
            if event == BN_CLICKED && id >= BROWSE_BASE && id < BROWSE_BASE + FIELDS.len() as i32 {
                let index = (id - BROWSE_BASE) as usize;
                let row = index + 1;
                let picker = match FIELDS[row].1 {
                    Browse::Profile => FilePicker::WhpxProfile,
                    Browse::File(extension) => FilePicker::Document(extension),
                    Browse::Directory => FilePicker::Directory,
                    Browse::Text => return 0,
                };
                match pick_file(window, picker) {
                    Ok(Some(path)) => {
                        let text = path.to_string_lossy();
                        if row == 0 {
                            load_profile_into(c, &text);
                            if let Ok(profile) = WhpxProfile::read(&path) {
                                set_profile(c, &profile);
                            }
                        } else {
                            c.set(FIELD_BASE + row as i32, &text);
                        }
                    }
                    Ok(None) => {}
                    Err(error) => super::message(
                        Some(window),
                        "無法開啟檔案選擇器",
                        &format!("{error:#}"),
                        MB_ICONWARNING,
                    ),
                }
                return 1;
            }
            if event != BN_CLICKED {
                return 0;
            }
            match id {
                SCAN => match pick_file(window, FilePicker::Directory) {
                    Ok(Some(path)) => match scan_whpx_directory(&path) {
                        Ok(scanned) => {
                            c.set(FIELD_BASE, &scanned.profile_path.to_string_lossy());
                            set_profile(c, &scanned.profile);
                            super::message(
                                Some(window),
                                "WHPX 目錄掃描",
                                &scanned.summary(),
                                MB_ICONINFORMATION,
                            );
                        }
                        Err(error) => super::message(
                            Some(window),
                            "無法掃描 WHPX 目錄",
                            &format!("{error:#}"),
                            MB_ICONWARNING,
                        ),
                    },
                    Ok(None) => {}
                    Err(error) => super::message(
                        Some(window),
                        "無法開啟目錄選擇器",
                        &format!("{error:#}"),
                        MB_ICONWARNING,
                    ),
                },
                VALIDATE => match read_profile(c) {
                    Ok((path, _)) => super::message(
                        Some(window),
                        "WHPX 設定驗證",
                        &format!("設定內容有效，可寫入：\n{}", path.display()),
                        MB_ICONINFORMATION,
                    ),
                    Err(error) => super::message(
                        Some(window),
                        "WHPX 設定有誤",
                        &format!("{error:#}"),
                        MB_ICONWARNING,
                    ),
                },
                APPLY => match read_profile(c) {
                    Ok((path, profile)) => match profile.write(&path) {
                        Ok(()) => {
                            state.outcome = Some(path);
                            let _ = unsafe { EndDialog(window, 1) };
                        }
                        Err(error) => super::message(
                            Some(window),
                            "無法儲存 WHPX 設定",
                            &format!("{error:#}"),
                            MB_ICONWARNING,
                        ),
                    },
                    Err(error) => super::message(
                        Some(window),
                        "WHPX 設定有誤",
                        &format!("{error:#}"),
                        MB_ICONWARNING,
                    ),
                },
                CANCEL => {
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

fn create(window: HWND, instance: HINSTANCE) -> Result<Controls> {
    let c = Controls::new(window, instance);
    unsafe { SetWindowTextW(window, w!("WHPX 設定管理"))? };
    let info = format!(
        "設定檔中的相對路徑以設定檔所在目錄為基準。啟動時會優先使用內嵌的 host gfxstream DLL（執行期資源 {}），並透過 SSH 自動部署內嵌客體驅動；客體 gfxstream 目錄留空時會嘗試自動偵測。",
        payload::VERSION
    );
    c.create(
        INFO,
        w!("STATIC"),
        &info,
        WINDOW_STYLE(SS_LEFT.0),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(INFO, 14, 8, 572, 46);
    let start_y = 60;
    for (index, (label, browse)) in FIELDS.iter().enumerate() {
        let index = index as i32;
        let y = start_y + index * 25;
        c.create(
            LABEL_BASE + index,
            w!("STATIC"),
            label,
            WINDOW_STYLE(0),
            WINDOW_EX_STYLE(0),
        )?;
        c.place(LABEL_BASE + index, 14, y, 156, 21);
        let width = if matches!(browse, Browse::Text) {
            410
        } else {
            378
        };
        c.create(
            FIELD_BASE + index,
            w!("EDIT"),
            "",
            WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
            WS_EX_CLIENTEDGE,
        )?;
        c.place(FIELD_BASE + index, 174, y, width, 21);
        if !matches!(browse, Browse::Text) {
            c.button(BROWSE_BASE + index, "…")?;
            c.place(BROWSE_BASE + index, 554, y, 32, 21);
        }
    }
    let buttons_y = start_y + FIELDS.len() as i32 * 25 + 4;
    c.button(SCAN, "掃描目錄(&S)…")?;
    c.place(SCAN, 14, buttons_y, 120, 25);
    c.button(VALIDATE, "驗證(&V)")?;
    c.place(VALIDATE, 254, buttons_y, 80, 25);
    c.create(
        APPLY,
        w!("BUTTON"),
        "儲存並套用(&S)",
        WS_TABSTOP | WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
        WINDOW_EX_STYLE(0),
    )?;
    c.place(APPLY, 342, buttons_y, 128, 25);
    c.button(CANCEL, "關閉")?;
    c.place(CANCEL, 478, buttons_y, 108, 25);
    size_dialog(&c, 600, buttons_y + 38)?;
    unsafe { SendMessageW(window, DM_SETDEFID, Some(WPARAM(APPLY as usize)), None) };
    Ok(c)
}

struct ScannedProfile {
    profile_path: PathBuf,
    profile: WhpxProfile,
    found: Vec<&'static str>,
    missing: Vec<&'static str>,
}

impl ScannedProfile {
    fn summary(&self) -> String {
        let mut text = format!(
            "已掃描 WHPX 目錄，設定檔路徑：{}。",
            self.profile_path.display()
        );
        if !self.found.is_empty() {
            text.push_str(&format!("\n已填入：{}。", self.found.join("、")));
        }
        if self.missing.is_empty() {
            text.push_str("\n所有必要欄位已填入，請按「驗證」確認後儲存並套用。");
        } else {
            text.push_str(&format!("\n仍需手動填寫：{}。", self.missing.join("、")));
        }
        text
    }
}

fn scan_whpx_directory(directory: &Path) -> Result<ScannedProfile> {
    ensure!(
        directory.is_dir(),
        "掃描路徑不是目錄：{}",
        directory.display()
    );
    let directory = simplify_path(
        fs::canonicalize(directory)
            .with_context(|| format!("無法解析目錄 {}", directory.display()))?,
    );
    let profile_path = directory.join("profile.json");
    let existing = profile_path
        .is_file()
        .then(|| WhpxProfile::read(&profile_path).ok())
        .flatten();
    let mut profile = existing.unwrap_or_default();
    let mut files = Vec::new();
    collect_scan_files(&directory, &directory, 0, &mut files)?;
    files.sort();
    let relative = |path: &Path| -> PathBuf {
        path.strip_prefix(&directory)
            .map(Path::to_path_buf)
            .unwrap_or_else(|_| path.to_path_buf())
    };
    let mut found = Vec::new();
    let pick = |candidates: &[PathBuf]| -> Option<PathBuf> {
        candidates
            .iter()
            .min_by_key(|path| (path.components().count(), path.to_string_lossy().len()))
            .map(|path| relative(path))
    };
    let lower_name = |path: &Path| {
        path.file_name()
            .map(|name| name.to_string_lossy().to_ascii_lowercase())
            .unwrap_or_default()
    };

    if profile.crosvm.as_os_str().is_empty() {
        let candidates: Vec<PathBuf> = files
            .iter()
            .filter(|path| lower_name(path) == "crosvm.exe")
            .cloned()
            .collect();
        if let Some(path) = pick(&candidates) {
            profile.crosvm = path;
            found.push("crosvm.exe");
        }
    }
    if profile.gfxstream_directory.as_os_str().is_empty() {
        let candidates: Vec<PathBuf> = files
            .iter()
            .filter(|path| lower_name(path) == "gfxstream_backend.dll")
            .filter_map(|path| {
                path.parent()
                    .filter(|parent| !parent.as_os_str().is_empty())
            })
            .map(Path::to_path_buf)
            .collect();
        if let Some(path) = pick(&candidates) {
            profile.gfxstream_directory = path;
            found.push("gfxstream 目錄");
        }
    }
    if profile.angle_directory.as_os_str().is_empty() {
        let has_egl = |dir: &Path| {
            files
                .iter()
                .any(|path| path.parent() == Some(dir) && lower_name(path) == "libegl.dll")
        };
        let has_gles = |dir: &Path| {
            files
                .iter()
                .any(|path| path.parent() == Some(dir) && lower_name(path) == "libglesv2.dll")
        };
        let mut candidates: Vec<PathBuf> = files
            .iter()
            .filter_map(|path| path.parent())
            .filter(|parent| !parent.as_os_str().is_empty())
            .filter(|parent| has_egl(parent) && has_gles(parent))
            .map(Path::to_path_buf)
            .collect();
        if candidates.is_empty() {
            candidates = files
                .iter()
                .filter(|path| lower_name(path) == "libegl.dll")
                .filter_map(|path| {
                    path.parent()
                        .filter(|parent| !parent.as_os_str().is_empty())
                })
                .map(Path::to_path_buf)
                .collect();
        }
        if let Some(path) = pick(&candidates) {
            profile.angle_directory = path;
            found.push("ANGLE 目錄");
        }
    }
    if profile.disk.as_os_str().is_empty() {
        let mut candidates: Vec<PathBuf> = files
            .iter()
            .filter(|path| {
                path.extension()
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("raw"))
            })
            .cloned()
            .collect();
        candidates.sort_by_key(|path| {
            std::fs::metadata(path)
                .map(|metadata| std::cmp::Reverse(metadata.len()))
                .unwrap_or(std::cmp::Reverse(0))
        });
        if let Some(path) = candidates.first() {
            profile.disk = relative(path);
            found.push("VM 磁碟");
        }
    }
    if profile.kernel.as_os_str().is_empty() {
        let candidates: Vec<PathBuf> = files
            .iter()
            .filter(|path| {
                let name = lower_name(path);
                !name.ends_with(".json")
                    && (name.starts_with("vmlinuz")
                        || name.contains("kernel")
                        || name.contains("bzimage"))
            })
            .cloned()
            .collect();
        if let Some(path) = pick(&candidates) {
            profile.kernel = path;
            found.push("核心");
        }
    }
    if profile.initrd.as_os_str().is_empty() {
        let candidates: Vec<PathBuf> = files
            .iter()
            .filter(|path| {
                let name = lower_name(path);
                name.contains("initrd") || name.contains("initramfs")
            })
            .cloned()
            .collect();
        if let Some(path) = pick(&candidates) {
            profile.initrd = path;
            found.push("initrd");
        }
    }
    if profile.ssh_known_hosts.as_os_str().is_empty() {
        let candidates: Vec<PathBuf> = files
            .iter()
            .filter(|path| {
                let name = lower_name(path);
                name == "known_hosts" || name == "ssh_known_hosts"
            })
            .cloned()
            .collect();
        if let Some(path) = pick(&candidates) {
            profile.ssh_known_hosts = path;
            found.push("SSH known_hosts");
        } else {
            profile.ssh_known_hosts = PathBuf::from("ssh_known_hosts");
            found.push("SSH known_hosts（預設新檔）");
        }
    }
    if profile.ssh_identity.as_os_str().is_empty() {
        let candidates: Vec<PathBuf> = files
            .iter()
            .filter(|path| {
                let name = lower_name(path);
                let in_ssh_dir = path
                    .parent()
                    .and_then(|parent| parent.file_name())
                    .is_some_and(|dir| dir.eq_ignore_ascii_case("ssh"));
                !name.ends_with(".pub")
                    && name != "known_hosts"
                    && name != "config"
                    && (in_ssh_dir || matches!(name.as_str(), "id_ed25519" | "id_rsa" | "key"))
            })
            .cloned()
            .collect();
        if let Some(path) = pick(&candidates) {
            profile.ssh_identity = path;
            found.push("SSH 私鑰");
        }
    }
    let mut missing = Vec::new();
    for (name, empty) in [
        ("WHPX 設定檔", profile_path.as_os_str().is_empty()),
        ("crosvm.exe", profile.crosvm.as_os_str().is_empty()),
        (
            "gfxstream 目錄",
            profile.gfxstream_directory.as_os_str().is_empty(),
        ),
        ("ANGLE 目錄", profile.angle_directory.as_os_str().is_empty()),
        ("VM 磁碟", profile.disk.as_os_str().is_empty()),
        ("核心", profile.kernel.as_os_str().is_empty()),
        ("initrd", profile.initrd.as_os_str().is_empty()),
        (
            "root_partition_id",
            profile.root_partition_id.trim().is_empty(),
        ),
        ("SSH 使用者", profile.ssh_user.trim().is_empty()),
        ("SSH 私鑰", profile.ssh_identity.as_os_str().is_empty()),
        (
            "SSH known_hosts",
            profile.ssh_known_hosts.as_os_str().is_empty(),
        ),
    ] {
        if empty {
            missing.push(name);
        }
    }
    Ok(ScannedProfile {
        profile_path,
        profile,
        found,
        missing,
    })
}

fn simplify_path(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path
    }
}

fn collect_scan_files(
    root: &Path,
    directory: &Path,
    depth: usize,
    files: &mut Vec<PathBuf>,
) -> Result<()> {
    const MAX_DEPTH: usize = 4;
    if depth > MAX_DEPTH {
        return Ok(());
    }
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if depth > 0 => {
            let _ = error;
            return Ok(());
        }
        Err(error) => return Err(error).context("無法讀取 WHPX 目錄。"),
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let lower = name.to_string_lossy().to_ascii_lowercase();
        if lower.starts_with('.')
            || lower == ".downloads"
            || lower.ends_with("-logs")
            || lower.ends_with(".gfxstream-logs")
        {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            collect_scan_files(root, &path, depth + 1, files)?;
        } else if file_type.is_file() && path.starts_with(root) {
            files.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_profile_path_is_under_local_appdata() {
        let path = default_profile_path();
        if env::var_os("LOCALAPPDATA").is_some() {
            assert!(Path::new(&path).is_absolute());
            assert!(path.ends_with("reDroid Desktop\\whpx-profile.json"));
        }
    }

    #[test]
    fn scans_existing_directory_and_fills_missing_profile() -> Result<()> {
        let dir = tempfile::tempdir()?;
        for path in [
            "crosvm/crosvm.exe",
            "crosvm/gfxstream_backend.dll",
            "angle/libEGL.dll",
            "angle/libGLESv2.dll",
            "disk/system.raw",
            "kernel/vmlinuz-6.8",
            "initrd/initrd.img",
            "ssh/id_ed25519",
            "ssh/known_hosts",
        ] {
            let path = dir.path().join(path);
            fs::create_dir_all(path.parent().context("parent")?)?;
            fs::write(path, b"x")?;
        }
        let mut existing = WhpxProfile::default();
        existing.root_partition_id = "PARTUUID=test".into();
        existing.ssh_user = "redroid".into();
        existing.write(&dir.path().join("profile.json"))?;
        let scanned = scan_whpx_directory(dir.path())?;
        assert_eq!(
            scanned.profile_path,
            simplify_path(fs::canonicalize(dir.path())?).join("profile.json")
        );
        assert_eq!(scanned.profile.crosvm, PathBuf::from("crosvm\\crosvm.exe"));
        assert_eq!(scanned.profile.gfxstream_directory, PathBuf::from("crosvm"));
        assert_eq!(scanned.profile.angle_directory, PathBuf::from("angle"));
        assert_eq!(scanned.profile.disk, PathBuf::from("disk\\system.raw"));
        assert_eq!(scanned.profile.kernel, PathBuf::from("kernel\\vmlinuz-6.8"));
        assert_eq!(scanned.profile.initrd, PathBuf::from("initrd\\initrd.img"));
        assert_eq!(
            scanned.profile.ssh_identity,
            PathBuf::from("ssh\\id_ed25519")
        );
        assert_eq!(
            scanned.profile.ssh_known_hosts,
            PathBuf::from("ssh\\known_hosts")
        );
        assert!(scanned.missing.is_empty(), "{:?}", scanned.missing);
        assert!(scanned.profile.validate(&scanned.profile_path).is_ok());
        Ok(())
    }
}

use crate::backend::{Config, WhpxProfile};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_SHARING_VIOLATION, HANDLE};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{
    FILE_ALLOCATED_RANGE_BUFFER, FSCTL_QUERY_ALLOCATED_RANGES, FSCTL_SET_SPARSE,
};
use windows::core::{HRESULT, PCWSTR};

const BACKUP_SCHEMA: u32 = 1;

fn app_data_dir() -> Result<PathBuf> {
    let local_app_data = env::var_os("LOCALAPPDATA").context("找不到 LOCALAPPDATA。")?;
    Ok(PathBuf::from(local_app_data).join("reDroid Desktop"))
}

pub fn instances_dir() -> Result<PathBuf> {
    Ok(app_data_dir()?.join("instances"))
}

pub fn backups_root() -> Result<PathBuf> {
    Ok(app_data_dir()?.join("backups"))
}

pub fn validate_label(name: &str, label: &str) -> Result<String> {
    let trimmed = name.trim();
    ensure!(
        !trimmed.is_empty() && trimmed.len() <= 32,
        "{label}需為 1–32 個字元。"
    );
    let bytes = trimmed.as_bytes();
    ensure!(
        bytes[0].is_ascii_alphanumeric()
            && bytes
                .iter()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(byte)),
        "{label}需以英數字開頭，僅可使用英數字、連字號及底線。"
    );
    Ok(trimmed.to_owned())
}

#[derive(Clone, Debug)]
pub struct SavedInstance {
    pub name: String,
    pub config: Config,
}

pub fn list_instances_in(directory: &Path) -> Result<Vec<SavedInstance>> {
    if !directory.is_dir() {
        return Ok(Vec::new());
    }
    let mut saved = Vec::new();
    for entry in fs::read_dir(directory)
        .with_context(|| format!("無法讀取實例設定目錄 {}", directory.display()))?
    {
        let entry = entry?;
        let path = entry.path();
        if !entry.file_type()?.is_file()
            || path
                .extension()
                .is_none_or(|extension| !extension.eq_ignore_ascii_case("json"))
        {
            continue;
        }
        let Some(name) = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .and_then(|name| validate_label(name, "實例設定檔名稱").ok())
        else {
            continue;
        };
        let Ok(bytes) = fs::read(&path) else {
            continue;
        };
        let Ok(config) = serde_json::from_slice::<Config>(&bytes) else {
            continue;
        };
        saved.push(SavedInstance { name, config });
    }
    saved.sort_by(|left, right| {
        left.name
            .to_ascii_lowercase()
            .cmp(&right.name.to_ascii_lowercase())
    });
    Ok(saved)
}

pub fn list_instances() -> Result<Vec<SavedInstance>> {
    list_instances_in(&instances_dir()?)
}

pub fn save_instance_in(directory: &Path, name: &str, config: &Config) -> Result<PathBuf> {
    let name = validate_label(name, "實例設定檔名稱")?;
    config.validate()?;
    fs::create_dir_all(directory)
        .with_context(|| format!("無法建立實例設定目錄 {}", directory.display()))?;
    let path = directory.join(format!("{name}.json"));
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    serde_json::to_writer_pretty(&mut file, config)?;
    file.write_all(b"\n")?;
    file.as_file().sync_all()?;
    file.persist(&path)
        .map_err(|error| error.error)
        .with_context(|| format!("無法儲存實例設定 {}", path.display()))?;
    Ok(path)
}

pub fn save_instance(name: &str, config: &Config) -> Result<PathBuf> {
    save_instance_in(&instances_dir()?, name, config)
}

pub fn delete_instance_in(directory: &Path, name: &str) -> Result<()> {
    let name = validate_label(name, "實例設定檔名稱")?;
    let path = directory.join(format!("{name}.json"));
    fs::remove_file(&path).with_context(|| format!("無法刪除實例設定 {}", path.display()))
}

pub fn delete_instance(name: &str) -> Result<()> {
    delete_instance_in(&instances_dir()?, name)
}

pub fn rename_instance(old: &str, new: &str) -> Result<PathBuf> {
    rename_instance_in(&instances_dir()?, old, new)
}

pub fn rename_instance_in(directory: &Path, old: &str, new: &str) -> Result<PathBuf> {
    let old = validate_label(old, "實例設定檔名稱")?;
    let new = validate_label(new, "實例設定檔名稱")?;
    let source = directory.join(format!("{old}.json"));
    let target = directory.join(format!("{new}.json"));
    ensure!(source.is_file(), "找不到實例設定 {}", source.display());
    if old != new {
        ensure!(!target.exists(), "實例設定檔「{new}」已存在。");
        fs::rename(&source, &target)
            .with_context(|| format!("無法重新命名實例設定 {}", source.display()))?;
    }
    Ok(target)
}

fn resolve_disk_path(config: &Config, require_file: bool) -> Result<PathBuf> {
    let profile_path = Path::new(&config.gfxstream_profile);
    ensure!(
        profile_path.is_absolute() && profile_path.is_file(),
        "請先設定有效的 WHPX 設定檔。"
    );
    let profile = WhpxProfile::read(profile_path)?;
    let disk = if profile.disk.is_absolute() {
        profile.disk
    } else {
        profile_path
            .parent()
            .context("找不到 WHPX 設定檔目錄。")?
            .join(profile.disk)
    };
    ensure!(
        disk.extension()
            .is_some_and(|extension| extension.eq_ignore_ascii_case("raw")),
        "VM 資料卷備份僅支援 .raw 磁碟：{}",
        disk.display()
    );
    if require_file {
        ensure!(disk.is_file(), "找不到 VM 磁碟檔案：{}", disk.display());
    }
    Ok(disk)
}

pub fn resolve_disk(config: &Config) -> Result<PathBuf> {
    resolve_disk_path(config, true)
}

pub fn disk_in_use(disk: &Path) -> bool {
    let mut name = disk.as_os_str().to_os_string();
    name.push(".redroid.lock");
    let lock = PathBuf::from(name);
    match OpenOptions::new().read(true).write(true).open(&lock) {
        Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32) => true,
        _ => false,
    }
}

fn free_space(path: &Path) -> Option<u64> {
    let mut directory = path.to_path_buf();
    while !directory.exists() {
        directory = directory.parent()?.to_path_buf();
    }
    let wide: Vec<u16> = directory.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut available = 0u64;
    unsafe { GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut available), None, None) }.ok()?;
    Some(available)
}

fn is_more_data(error: &windows::core::Error) -> bool {
    error.code() == HRESULT::from_win32(ERROR_MORE_DATA.0)
}

fn query_allocated_ranges(file: &File, length: u64) -> Result<Vec<(u64, u64)>> {
    if length == 0 {
        return Ok(Vec::new());
    }
    let handle = HANDLE(file.as_raw_handle());
    let mut ranges = Vec::new();
    let mut offset = 0u64;
    let mut buffer = vec![FILE_ALLOCATED_RANGE_BUFFER::default(); 1024];
    while offset < length {
        let input = FILE_ALLOCATED_RANGE_BUFFER {
            FileOffset: offset as i64,
            Length: (length - offset) as i64,
        };
        let mut returned = 0u32;
        let result = unsafe {
            DeviceIoControl(
                handle,
                FSCTL_QUERY_ALLOCATED_RANGES,
                Some((&input as *const FILE_ALLOCATED_RANGE_BUFFER).cast()),
                std::mem::size_of::<FILE_ALLOCATED_RANGE_BUFFER>() as u32,
                Some(buffer.as_mut_ptr().cast()),
                (buffer.len() * std::mem::size_of::<FILE_ALLOCATED_RANGE_BUFFER>()) as u32,
                Some(&mut returned),
                None,
            )
        };
        let entries = (returned as usize) / std::mem::size_of::<FILE_ALLOCATED_RANGE_BUFFER>();
        let count = entries.min(buffer.len());
        if count == 0 {
            return match result {
                Ok(()) => Ok(ranges),
                Err(error) => Err(error).context("無法查詢 VM 磁碟配置範圍。"),
            };
        }
        let mut last_end = offset;
        for range in &buffer[..count] {
            if range.FileOffset < 0 || range.Length <= 0 {
                continue;
            }
            let start = range.FileOffset as u64;
            let end = start.saturating_add(range.Length as u64).min(length);
            if end > start {
                ranges.push((start, end - start));
                last_end = last_end.max(end);
            }
        }
        if last_end <= offset {
            break;
        }
        offset = last_end;
        match result {
            Ok(()) => {
                if count < buffer.len() || offset >= length {
                    break;
                }
            }
            Err(error) if is_more_data(&error) => {}
            Err(error) => return Err(error).context("無法查詢 VM 磁碟配置範圍。"),
        }
    }
    Ok(ranges)
}

fn allocated_bytes(file: &File, length: u64) -> Result<u64> {
    let ranges = query_allocated_ranges(file, length)?;
    Ok(ranges
        .iter()
        .fold(0u64, |total, (_, length)| total.saturating_add(*length)))
}

fn mark_sparse(file: &File) -> Result<()> {
    unsafe {
        DeviceIoControl(
            HANDLE(file.as_raw_handle()),
            FSCTL_SET_SPARSE,
            None,
            0,
            None,
            0,
            None,
            None,
        )
    }
    .context("檔案系統不支援疏鬆檔案。")?;
    Ok(())
}

fn copy_file_sparse(
    source: &Path,
    destination: &Path,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<u64> {
    let length = fs::metadata(source)
        .with_context(|| format!("找不到來源檔案 {}", source.display()))?
        .len();
    let mut input = File::open(source)?;
    let mut output = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(destination)?;
    if let Ok(ranges) = query_allocated_ranges(&input, length)
        && mark_sparse(&output).is_ok()
    {
        output.set_len(length)?;
        let total: u64 = ranges
            .iter()
            .fold(0u64, |sum, (_, length)| sum.saturating_add(*length));
        let mut buffer = vec![0u8; 1024 * 1024];
        let mut copied = 0u64;
        progress(0, total.max(1));
        for (start, mut remaining) in ranges {
            input.seek(SeekFrom::Start(start))?;
            output.seek(SeekFrom::Start(start))?;
            while remaining > 0 {
                if cancel.load(Ordering::Relaxed) {
                    bail!("已取消複製。");
                }
                let want = remaining.min(buffer.len() as u64) as usize;
                input.read_exact(&mut buffer[..want])?;
                output.write_all(&buffer[..want])?;
                remaining -= want as u64;
                copied += want as u64;
                progress(copied, total.max(1));
            }
        }
        output.set_len(length)?;
        output.sync_all()?;
        return Ok(copied);
    }
    drop(output);
    let mut output = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(destination)?;
    input.seek(SeekFrom::Start(0))?;
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut copied = 0u64;
    progress(0, length.max(1));
    loop {
        if cancel.load(Ordering::Relaxed) {
            bail!("已取消複製。");
        }
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        output.write_all(&buffer[..read])?;
        copied += read as u64;
        progress(copied, length.max(1));
    }
    output.sync_all()?;
    Ok(copied)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BackupMetadata {
    pub schema: u32,
    pub label: String,
    pub created_unix: u64,
    pub created_display: String,
    pub instance: String,
    pub source_profile: String,
    pub disk_name: String,
    pub disk_size: u64,
    pub allocated_bytes: u64,
    pub disk_file: String,
}

#[derive(Clone, Debug)]
pub struct VmBackup {
    pub id: String,
    pub dir: PathBuf,
    pub metadata: BackupMetadata,
}

pub fn format_timestamp(unix: u64) -> String {
    let days = (unix / 86_400) as i64;
    let seconds = unix % 86_400;
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let mut month = mp + if mp < 10 { 3 } else { -9 };
    if month <= 2 {
        year += 1;
    }
    if month <= 0 {
        month += 12;
    }
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        seconds / 3_600,
        (seconds % 3_600) / 60,
        seconds % 60
    )
}

fn backups_for_instance_in(root: &Path, instance: &str) -> PathBuf {
    root.join(instance)
}

pub fn list_backups_in(root: &Path, instance: &str) -> Result<Vec<VmBackup>> {
    let directory = backups_for_instance_in(root, instance);
    if !directory.is_dir() {
        return Ok(Vec::new());
    }
    let mut backups = Vec::new();
    for entry in fs::read_dir(&directory)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let dir = entry.path();
        let id = entry.file_name().to_string_lossy().into_owned();
        let Ok(bytes) = fs::read(dir.join("backup.json")) else {
            continue;
        };
        let Ok(metadata) = serde_json::from_slice::<BackupMetadata>(&bytes) else {
            continue;
        };
        if metadata.schema != BACKUP_SCHEMA
            || !dir.join(&metadata.disk_file).is_file()
            || !dir.join("profile.json").is_file()
        {
            continue;
        }
        backups.push(VmBackup { id, dir, metadata });
    }
    backups.sort_by(|left, right| {
        right
            .metadata
            .created_unix
            .cmp(&left.metadata.created_unix)
            .then_with(|| right.id.cmp(&left.id))
    });
    Ok(backups)
}

pub fn list_backups(instance: &str) -> Result<Vec<VmBackup>> {
    list_backups_in(&backups_root()?, instance)
}

pub fn create_backup_in(
    root: &Path,
    config: &Config,
    label: &str,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<VmBackup> {
    let instance = if config.instance.trim().is_empty() {
        "default".to_owned()
    } else {
        validate_label(&config.instance, "實例名稱")?
    };
    let label = label.trim();
    ensure!(label.len() <= 80, "快照名稱最多 80 個字元。");
    let disk = resolve_disk(config)?;
    ensure!(
        !disk_in_use(&disk),
        "WHPX 實例正在執行，請先關機再建立 VM 磁碟快照。"
    );
    let profile_bytes = fs::read(&config.gfxstream_profile).context("無法讀取 WHPX 設定檔。")?;
    let disk_size = fs::metadata(&disk)?.len();
    let allocated = {
        let input = File::open(&disk)?;
        allocated_bytes(&input, disk_size)?
    };
    let parent = backups_for_instance_in(root, &instance);
    fs::create_dir_all(&parent)?;
    if let Some(available) = free_space(&parent) {
        let required = allocated.saturating_add(64 * 1024 * 1024);
        ensure!(
            available >= required,
            "磁碟空間不足：快照需要約 {}，可用 {}。",
            crate::sidecar::format_bytes(required),
            crate::sidecar::format_bytes(available)
        );
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    let mut id = format!("backup-{now}");
    let mut suffix = 1u32;
    let mut dir = parent.join(&id);
    while dir.exists() {
        id = format!("backup-{now}-{suffix}");
        dir = parent.join(&id);
        suffix += 1;
    }
    fs::create_dir(&dir).with_context(|| format!("無法建立快照目錄 {}", dir.display()))?;
    let label = if label.is_empty() {
        format!("快照 {}", format_timestamp(now))
    } else {
        label.to_owned()
    };
    let result = (|| -> Result<VmBackup> {
        let disk_file = "disk.raw";
        fs::write(dir.join("profile.json"), &profile_bytes)?;
        let copied = copy_file_sparse(&disk, &dir.join(disk_file), cancel, progress)?;
        let metadata = BackupMetadata {
            schema: BACKUP_SCHEMA,
            label,
            created_unix: now,
            created_display: format_timestamp(now),
            instance: instance.clone(),
            source_profile: config.gfxstream_profile.clone(),
            disk_name: disk
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
            disk_size,
            allocated_bytes: copied,
            disk_file: disk_file.into(),
        };
        let mut encoded = serde_json::to_vec_pretty(&metadata)?;
        encoded.push(b'\n');
        fs::write(dir.join("backup.json"), encoded)?;
        Ok(VmBackup {
            id: id.clone(),
            dir: dir.clone(),
            metadata,
        })
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&dir);
    }
    result
}

pub fn create_backup(
    config: &Config,
    label: &str,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<VmBackup> {
    create_backup_in(&backups_root()?, config, label, cancel, progress)
}

pub fn restore_backup(
    backup: &VmBackup,
    config: &Config,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<()> {
    let source = backup.dir.join(&backup.metadata.disk_file);
    ensure!(source.is_file(), "找不到快照磁碟檔案：{}", source.display());
    let source_size = fs::metadata(&source)?.len();
    ensure!(
        source_size == backup.metadata.disk_size,
        "快照磁碟大小與紀錄不符。"
    );
    let target = resolve_disk_path(config, false)?;
    ensure!(
        !disk_in_use(&target),
        "WHPX 實例正在執行，請先關機再還原 VM 磁碟快照。"
    );
    let parent = target.parent().context("找不到 VM 磁碟目錄。")?;
    if !parent.is_dir() {
        fs::create_dir_all(parent)?;
    }
    let allocated = {
        let input = File::open(&source)?;
        allocated_bytes(&input, source_size)?
    };
    if let Some(available) = free_space(parent) {
        let required = allocated.saturating_add(64 * 1024 * 1024);
        ensure!(
            available >= required,
            "磁碟空間不足：還原需要約 {}，可用 {}。",
            crate::sidecar::format_bytes(required),
            crate::sidecar::format_bytes(available)
        );
    }
    let file_name = target
        .file_name()
        .context("VM 磁碟檔名無效。")?
        .to_string_lossy();
    let temp = parent.join(format!(".{file_name}.restore-tmp"));
    let previous = parent.join(format!(".{file_name}.before-restore"));
    let _ = fs::remove_file(&temp);
    let _ = fs::remove_file(&previous);
    if let Err(error) = copy_file_sparse(&source, &temp, cancel, progress) {
        let _ = fs::remove_file(&temp);
        return Err(error);
    }
    let had_target = target.is_file();
    if had_target {
        if let Err(error) = fs::rename(&target, &previous) {
            let _ = fs::remove_file(&temp);
            return Err(error).context("無法備份目前 VM 磁碟。");
        }
    }
    if let Err(error) = fs::rename(&temp, &target) {
        let _ = fs::remove_file(&temp);
        if had_target {
            let _ = fs::rename(&previous, &target);
        }
        return Err(error).context("無法還原 VM 磁碟快照。");
    }
    if had_target {
        let _ = fs::remove_file(&previous);
    }
    Ok(())
}

pub fn delete_backup(backup: &VmBackup) -> Result<()> {
    let root = backups_root()?;
    let canonical_root = fs::canonicalize(&root).unwrap_or(root);
    let canonical_dir = fs::canonicalize(&backup.dir)?;
    ensure!(
        canonical_dir.starts_with(&canonical_root),
        "拒絕刪除備份目錄以外的路徑：{}",
        backup.dir.display()
    );
    fs::remove_dir_all(&backup.dir)
        .with_context(|| format!("無法刪除快照 {}", backup.dir.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_config(dir: &Path, instance: &str, payload: &[u8]) -> Result<Config> {
        let profile_path = dir.join("profile.json");
        let profile = WhpxProfile {
            disk: PathBuf::from("disk.raw"),
            ssh_host_key_alias: "test".into(),
            ..Default::default()
        };
        profile.write(&profile_path)?;
        let mut disk = File::create(dir.join("disk.raw"))?;
        mark_sparse(&disk)?;
        disk.set_len(payload.len() as u64)?;
        disk.seek(SeekFrom::Start(0))?;
        disk.write_all(&payload[..6])?;
        disk.seek(SeekFrom::Start(1024 * 1024 - 3))?;
        disk.write_all(&payload[1024 * 1024 - 3..1024 * 1024 + 3])?;
        disk.seek(SeekFrom::Start(2 * 1024 * 1024 - 4))?;
        disk.write_all(&payload[2 * 1024 * 1024 - 4..])?;
        disk.sync_all()?;
        Ok(Config {
            gfxstream_profile: profile_path.to_string_lossy().into_owned(),
            instance: instance.into(),
            ..Config::default()
        })
    }

    #[test]
    fn validates_labels_and_formats_timestamps() {
        assert_eq!(
            validate_label("  my-profile_1 ", "名稱").unwrap(),
            "my-profile_1"
        );
        assert!(validate_label("", "名稱").is_err());
        assert!(validate_label("-bad", "名稱").is_err());
        assert!(validate_label("bad name", "名稱").is_err());
        assert_eq!(format_timestamp(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(format_timestamp(1_700_000_000), "2023-11-14 22:13:20 UTC");
    }

    #[test]
    fn saves_lists_renames_and_deletes_instance_profiles() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let profile_dir = dir.path().join("profile");
        fs::create_dir_all(&profile_dir)?;
        for name in [
            "crosvm.exe",
            "disk.raw",
            "kernel",
            "initrd",
            "key",
            "known_hosts",
        ] {
            fs::write(profile_dir.join(name), b"x")?;
        }
        fs::create_dir_all(profile_dir.join("host"))?;
        fs::create_dir_all(profile_dir.join("angle"))?;
        let profile_path = profile_dir.join("profile.json");
        WhpxProfile {
            crosvm: "crosvm.exe".into(),
            gfxstream_directory: "host".into(),
            angle_directory: "angle".into(),
            disk: "disk.raw".into(),
            kernel: "kernel".into(),
            initrd: "initrd".into(),
            root_partition_id: "part-id".into(),
            guest_parameters: String::new(),
            ssh_user: "redroid".into(),
            ssh_identity: "key".into(),
            ssh_known_hosts: "known_hosts".into(),
            ssh_host_key_alias: "test".into(),
            guest_vendor_directory: String::new(),
            guest_container: String::new(),
        }
        .write(&profile_path)?;
        let config = Config {
            gfxstream_profile: profile_path.to_string_lossy().into_owned(),
            instance: "first".into(),
            ..Config::default()
        };
        let saved_dir = dir.path().join("instances");
        save_instance_in(&saved_dir, "gaming", &config)?;
        let listed = list_instances_in(&saved_dir)?;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].name, "gaming");
        assert_eq!(listed[0].config.instance, "first");
        let renamed = rename_instance_in(&saved_dir, "gaming", "work")?;
        assert!(renamed.is_file());
        assert!(
            list_instances_in(&saved_dir)?
                .iter()
                .all(|entry| entry.name == "work")
        );
        delete_instance_in(&saved_dir, "work")?;
        assert!(list_instances_in(&saved_dir)?.is_empty());
        Ok(())
    }

    #[test]
    fn creates_lists_restores_and_deletes_sparse_vm_backup() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source_dir = dir.path().join("vm");
        fs::create_dir_all(&source_dir)?;
        let mut payload = vec![0u8; 2 * 1024 * 1024];
        payload[0..6].copy_from_slice(b"START!");
        payload[1024 * 1024 - 3..1024 * 1024 + 3].copy_from_slice(b"MIDDLE");
        payload[2 * 1024 * 1024 - 4..].copy_from_slice(b"END!");
        let config = make_config(&source_dir, "testinst", &payload)?;
        let backups = dir.path().join("backups");
        let cancel = AtomicBool::new(false);
        let mut progress_calls = 0usize;
        let mut progress = |current: u64, total: u64| {
            assert!(current <= total);
            progress_calls += 1;
        };
        let backup = create_backup_in(&backups, &config, "before test", &cancel, &mut progress)?;
        assert!(progress_calls > 0);
        assert_eq!(backup.metadata.label, "before test");
        assert_eq!(backup.metadata.disk_size, payload.len() as u64);
        assert!(
            backup.metadata.allocated_bytes < backup.metadata.disk_size,
            "sparse source should copy only allocated ranges: {}",
            backup.metadata.allocated_bytes
        );
        assert_eq!(backup.metadata.instance, "testinst");
        assert_eq!(fs::read(backup.dir.join("disk.raw"))?, payload);
        assert!(backup.dir.join("profile.json").is_file());
        let listed = list_backups_in(&backups, "testinst")?;
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].id, backup.id);
        fs::write(source_dir.join("disk.raw"), b"modified")?;
        let mut restore_progress = |_: u64, _: u64| {};
        restore_backup(&backup, &config, &cancel, &mut restore_progress)?;
        assert_eq!(fs::read(source_dir.join("disk.raw"))?, payload);
        fs::remove_file(source_dir.join("disk.raw"))?;
        restore_backup(&backup, &config, &cancel, &mut restore_progress)?;
        assert_eq!(fs::read(source_dir.join("disk.raw"))?, payload);
        delete_backup_in(&backups, &backup)?;
        assert!(list_backups_in(&backups, "testinst")?.is_empty());
        assert!(!backup.dir.exists());
        Ok(())
    }

    fn delete_backup_in(root: &Path, backup: &VmBackup) -> Result<()> {
        let canonical_root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        let canonical_dir = fs::canonicalize(&backup.dir)?;
        ensure!(canonical_dir.starts_with(&canonical_root));
        fs::remove_dir_all(&backup.dir)?;
        Ok(())
    }
}

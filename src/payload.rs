use anyhow::{Context, Result, bail, ensure};
use std::env;
use std::fs;
use std::io::{Cursor, Write};
use std::path::{Component, Path, PathBuf};

const ARCHIVE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/payload.zip"));
pub const VERSION: &str = env!("REDROID_PAYLOAD_VERSION");
const READY_FILE: &str = ".ready";

pub fn base_dir() -> Result<PathBuf> {
    let local_app_data = env::var_os("LOCALAPPDATA").context("找不到 LOCALAPPDATA。")?;
    Ok(PathBuf::from(local_app_data)
        .join("reDroid Desktop")
        .join("payload"))
}

pub fn root() -> Result<PathBuf> {
    ensure_in(&base_dir()?)
}

pub fn repair() -> Result<PathBuf> {
    repair_in(&base_dir()?)
}

#[derive(Clone, Debug)]
pub struct PayloadCheck {
    pub version: &'static str,
    pub target: PathBuf,
    pub ready: bool,
    pub missing: Vec<String>,
}

pub fn check() -> Result<PayloadCheck> {
    check_in(&base_dir()?)
}

pub fn check_in(base: &Path) -> Result<PayloadCheck> {
    let target = base.join(VERSION);
    let ready = is_ready(&target);
    let mut archive =
        zip::ZipArchive::new(Cursor::new(ARCHIVE)).context("無法解析內嵌的執行期資源封存。")?;
    let mut missing = Vec::new();
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .with_context(|| format!("無法讀取內嵌資源項目 #{index}。"))?;
        if entry.is_dir() {
            continue;
        }
        let relative = safe_entry_path(&mut entry)?;
        let path = target.join(&relative);
        let present = fs::metadata(&path).is_ok_and(|metadata| {
            metadata.is_file() && (entry.size() == 0 || metadata.len() == entry.size())
        });
        if !ready || !present {
            missing.push(relative.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(PayloadCheck {
        version: VERSION,
        target,
        ready,
        missing,
    })
}

fn repair_in(base: &Path) -> Result<PathBuf> {
    let target = base.join(VERSION);
    if target.exists() {
        fs::remove_dir_all(&target)
            .with_context(|| format!("無法移除既有的內嵌資源目錄 {}", target.display()))?;
    }
    ensure_in(base)
}

pub fn ensure_in(base: &Path) -> Result<PathBuf> {
    let target = base.join(VERSION);
    if is_ready(&target) {
        cleanup_old_versions(base, VERSION);
        return Ok(target);
    }
    fs::create_dir_all(base).with_context(|| format!("無法建立內嵌資源目錄 {}", base.display()))?;
    let staging = base.join(format!(".{}.{}.tmp", VERSION, std::process::id()));
    if staging.exists() {
        fs::remove_dir_all(&staging)
            .with_context(|| format!("無法清除暫存內嵌資源目錄 {}", staging.display()))?;
    }
    if let Err(error) = extract_archive(&staging) {
        let _ = fs::remove_dir_all(&staging);
        return Err(error);
    }
    match fs::rename(&staging, &target) {
        Ok(()) => {
            cleanup_old_versions(base, VERSION);
            Ok(target)
        }
        Err(_error) if is_ready(&target) => {
            let _ = fs::remove_dir_all(&staging);
            cleanup_old_versions(base, VERSION);
            Ok(target)
        }
        Err(_) if target.exists() => {
            fs::remove_dir_all(&target)
                .with_context(|| format!("無法清除損壞的內嵌資源目錄 {}", target.display()))?;
            fs::rename(&staging, &target).with_context(|| {
                format!(
                    "無法發布內嵌資源目錄 {} 至 {}",
                    staging.display(),
                    target.display()
                )
            })?;
            cleanup_old_versions(base, VERSION);
            Ok(target)
        }
        Err(error) => {
            let _ = fs::remove_dir_all(&staging);
            Err(error).with_context(|| format!("無法發布內嵌資源目錄 {}", target.display()))
        }
    }
}

fn cleanup_old_versions(base: &Path, keep: &str) {
    let Ok(entries) = fs::read_dir(base) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if name == keep || name.starts_with('.') {
            continue;
        }
        if path.join(READY_FILE).is_file() {
            let _ = fs::remove_dir_all(path);
        }
    }
}

pub fn extract_to(directory: &Path) -> Result<()> {
    fs::create_dir_all(directory)
        .with_context(|| format!("無法建立資源輸出目錄 {}", directory.display()))?;
    extract_archive(directory)
}

fn is_ready(directory: &Path) -> bool {
    fs::read_to_string(directory.join(READY_FILE)).is_ok_and(|version| version.trim() == VERSION)
}

fn extract_archive(directory: &Path) -> Result<()> {
    fs::create_dir_all(directory)
        .with_context(|| format!("無法建立內嵌資源目錄 {}", directory.display()))?;
    let mut archive =
        zip::ZipArchive::new(Cursor::new(ARCHIVE)).context("無法解析內嵌的執行期資源封存。")?;
    for index in 0..archive.len() {
        let mut entry = archive
            .by_index(index)
            .with_context(|| format!("無法讀取內嵌資源項目 #{index}。"))?;
        let relative = safe_entry_path(&mut entry)?;
        let output = directory.join(&relative);
        if entry.is_dir() {
            fs::create_dir_all(&output)
                .with_context(|| format!("無法建立資源目錄 {}", output.display()))?;
            continue;
        }
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("無法建立資源目錄 {}", parent.display()))?;
        }
        let mut file = fs::File::create(&output)
            .with_context(|| format!("無法建立資源檔案 {}", output.display()))?;
        std::io::copy(&mut entry, &mut file)
            .with_context(|| format!("無法解壓資源檔案 {}", output.display()))?;
        file.flush()
            .with_context(|| format!("無法寫入資源檔案 {}", output.display()))?;
    }
    fs::write(directory.join(READY_FILE), VERSION)
        .with_context(|| format!("無法寫入資源標記 {}", directory.display()))?;
    Ok(())
}

fn safe_entry_path(entry: &mut zip::read::ZipFile<'_, Cursor<&[u8]>>) -> Result<PathBuf> {
    let raw = entry.name().to_owned();
    ensure!(
        !raw.starts_with('/') && !raw.contains('\\'),
        "內嵌資源包含不安全的路徑：{raw}"
    );
    let enclosed = entry
        .enclosed_name()
        .with_context(|| format!("內嵌資源包含不安全的路徑：{raw}"))?;
    ensure!(
        enclosed
            .components()
            .all(|component| matches!(component, Component::Normal(_))),
        "內嵌資源包含不安全的路徑：{raw}"
    );
    if raw.is_empty() {
        bail!("內嵌資源包含空路徑。");
    }
    Ok(enclosed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    #[test]
    fn extracts_payload_and_matches_archive_entries() -> Result<()> {
        let base = tempfile::tempdir()?;
        let root = ensure_in(base.path())?;
        assert_eq!(root, base.path().join(VERSION));
        assert!(is_ready(&root));
        assert_eq!(fs::read_to_string(root.join(READY_FILE))?, VERSION);

        let mut archive = zip::ZipArchive::new(Cursor::new(ARCHIVE))?;
        for index in 0..archive.len() {
            let mut entry = archive.by_index(index)?;
            if entry.is_dir() {
                continue;
            }
            let relative = entry.enclosed_name().context("safe archive path")?;
            let mut expected = Vec::new();
            entry.read_to_end(&mut expected)?;
            let actual = fs::read(root.join(&relative))
                .with_context(|| format!("missing extracted entry {}", relative.display()))?;
            assert_eq!(actual, expected, "extracted bytes differ for {relative:?}");
        }
        if archive.len() > 0 {
            assert!(root.join("host/gfxstream_backend.dll").is_file());
            assert!(root.join("guest/vulkan.ranchu.so").is_file());
        }
        assert_eq!(ensure_in(base.path())?, root);
        Ok(())
    }

    #[test]
    fn extract_to_writes_requested_directory() -> Result<()> {
        let output = tempfile::tempdir()?;
        extract_to(output.path())?;
        assert!(output.path().join(READY_FILE).is_file());
        Ok(())
    }

    #[test]
    fn check_reports_missing_files_and_repair_restores_them() -> Result<()> {
        let base = tempfile::tempdir()?;
        let root = ensure_in(base.path())?;
        let checked = check_in(base.path())?;
        assert!(checked.ready);
        assert!(checked.missing.is_empty());
        let mut archive = zip::ZipArchive::new(Cursor::new(ARCHIVE))?;
        let first = (0..archive.len()).find_map(|index| {
            let entry = archive.by_index(index).ok()?;
            if entry.is_dir() {
                return None;
            }
            entry.enclosed_name()
        });
        if let Some(relative) = first {
            fs::remove_file(root.join(&relative))?;
            let checked = check_in(base.path())?;
            assert!(checked.ready);
            assert!(!checked.missing.is_empty());
            repair_in(base.path())?;
            let restored = check_in(base.path())?;
            assert!(restored.missing.is_empty());
            assert!(root.join(relative).is_file());
        }
        Ok(())
    }

    #[test]
    fn cleans_old_versions_and_can_repair_target() -> Result<()> {
        let base = tempfile::tempdir()?;
        let old = base.path().join("0.0.1-old");
        fs::create_dir_all(old.join("scripts"))?;
        fs::write(old.join(READY_FILE), "0.0.1-old")?;
        let unrelated = base.path().join("manual");
        fs::create_dir_all(&unrelated)?;
        let root = ensure_in(base.path())?;
        assert!(!old.exists());
        assert!(unrelated.exists());
        let first = {
            let mut archive = zip::ZipArchive::new(Cursor::new(ARCHIVE))?;
            (0..archive.len()).find_map(|index| {
                let entry = archive.by_index(index).ok()?;
                if entry.is_dir() {
                    return None;
                }
                entry.enclosed_name()
            })
        };
        if let Some(relative) = first {
            fs::write(root.join(&relative), b"broken")?;
            let repaired = repair_in(base.path())?;
            assert_eq!(repaired, root);
            assert_ne!(fs::read(repaired.join(relative))?, b"broken");
        }
        Ok(())
    }
}

use crate::backend::WhpxProfile;
use anyhow::{Context, Result, bail, ensure};
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::core::PCWSTR;

const CREATE_NO_WINDOW: u32 = 0x08000000;
const PREVIOUS_BACKUP_DIR: &str = ".previous";

pub const DEFAULT_MANIFEST_URL: &str = match option_env!("REDROID_SIDECAR_MANIFEST_URL") {
    Some(url) => url,
    None => "",
};

#[derive(Clone, Debug)]
pub struct Progress {
    pub phase: String,
    pub current: u64,
    pub total: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SidecarManifest {
    #[serde(default = "default_schema")]
    pub schema: u32,
    #[serde(default)]
    pub bundle: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub min_app_version: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub signature: String,
    #[serde(default)]
    pub components: Vec<SidecarComponent>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mirror_bases: Vec<String>,
    #[serde(default)]
    pub profile_template: Option<WhpxProfile>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provisioning: Option<SidecarProvisioning>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SidecarProvisioning {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_boot_storage_gib: Option<u32>,
}

fn default_schema() -> u32 {
    1
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SidecarComponent {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub download_bytes: u64,
    #[serde(default)]
    pub install_bytes: u64,
    #[serde(default)]
    pub files: Vec<SidecarFile>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SidecarFile {
    pub path: String,
    pub url: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub compression: String,
    #[serde(default)]
    pub archive_entry: String,
    #[serde(default)]
    pub file_size: u64,
    #[serde(default)]
    pub extracted_sha256: String,
    #[serde(default)]
    pub chunks: Vec<SidecarChunk>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SidecarChunk {
    pub url: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub sha256: String,
}

impl SidecarFile {
    pub fn download_size(&self) -> u64 {
        if self.chunks.is_empty() {
            self.size
        } else {
            self.chunks.iter().map(|chunk| chunk.size).sum()
        }
    }

    pub fn installed_size(&self) -> u64 {
        if self.is_compressed() && self.file_size > 0 {
            self.file_size
        } else {
            self.size
        }
    }

    pub fn is_compressed(&self) -> bool {
        !self.compression.is_empty() && !self.compression.eq_ignore_ascii_case("none")
    }

    pub fn installed_sha256(&self) -> &str {
        if self.is_compressed() {
            &self.extracted_sha256
        } else {
            &self.sha256
        }
    }
}

impl SidecarComponent {
    pub fn download_bytes(&self) -> u64 {
        if self.download_bytes > 0 {
            self.download_bytes
        } else {
            self.files.iter().map(SidecarFile::download_size).sum()
        }
    }

    pub fn install_bytes(&self) -> u64 {
        if self.install_bytes > 0 {
            self.install_bytes
        } else {
            self.files.iter().map(SidecarFile::installed_size).sum()
        }
    }
}

impl SidecarManifest {
    pub fn download_bytes(&self) -> u64 {
        self.components
            .iter()
            .map(SidecarComponent::download_bytes)
            .sum()
    }

    pub fn install_bytes(&self) -> u64 {
        self.components
            .iter()
            .map(SidecarComponent::install_bytes)
            .sum()
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema == 1,
            "不支援的 sidecar manifest schema：{}",
            self.schema
        );
        ensure!(
            !self.bundle.trim().is_empty(),
            "sidecar manifest 缺少 bundle 欄位。"
        );
        ensure!(
            !self.version.trim().is_empty(),
            "sidecar manifest 缺少 version 欄位。"
        );
        ensure!(
            !self.components.is_empty(),
            "sidecar manifest 沒有任何元件。"
        );
        for (index, mirror) in self.mirror_bases.iter().enumerate() {
            ensure!(
                !mirror.trim().is_empty(),
                "sidecar manifest 的 mirror_bases[{index}] 不可為空。"
            );
        }
        if let Some(provisioning) = &self.provisioning
            && let Some(storage_gib) = provisioning.first_boot_storage_gib
        {
            ensure!(
                (12..=1024).contains(&storage_gib),
                "sidecar manifest 的 provisioning.first_boot_storage_gib 需介於 12–1024 GiB。"
            );
        }
        if !self.signature.trim().is_empty() {
            ensure!(
                self.signature.trim().len() == 128
                    && self
                        .signature
                        .trim()
                        .bytes()
                        .all(|byte| byte.is_ascii_hexdigit()),
                "sidecar manifest 的 signature 格式無效：需為 128 個十六進位字元。"
            );
        }
        let mut ids = BTreeMap::new();
        let mut paths = BTreeMap::new();
        for component in &self.components {
            validate_id(&component.id, "component id")?;
            ensure!(
                ids.insert(component.id.clone(), ()).is_none(),
                "sidecar manifest 有重複的元件：{}",
                component.id
            );
            ensure!(
                !component.files.is_empty(),
                "sidecar 元件 {} 沒有任何檔案。",
                component.id
            );
            for file in &component.files {
                let relative = safe_relative_path(&file.path)?;
                let normalized = relative.to_string_lossy().replace('\\', "/");
                ensure!(
                    paths.insert(normalized.clone(), ()).is_none(),
                    "sidecar manifest 有重複的檔案路徑：{normalized}"
                );
                if file.chunks.is_empty() {
                    ensure!(
                        !file.url.trim().is_empty(),
                        "sidecar 檔案 {normalized} 缺少 URL。"
                    );
                }
                ensure!(
                    file.chunks.is_empty() || file.size == 0 || {
                        let total: u64 = file.chunks.iter().map(|chunk| chunk.size).sum();
                        total == file.size
                    },
                    "sidecar 檔案 {normalized} 的 chunk 總大小與 size 不一致。"
                );
                ensure!(
                    !file.sha256.trim().is_empty(),
                    "sidecar 檔案 {normalized} 缺少 SHA-256。"
                );
                validate_hash(&file.sha256, &format!("sidecar 檔案 {normalized}"))?;
                for (index, chunk) in file.chunks.iter().enumerate() {
                    ensure!(
                        !chunk.url.trim().is_empty(),
                        "sidecar 檔案 {normalized} 的 chunk {index} 缺少 URL。"
                    );
                    ensure!(
                        !chunk.sha256.trim().is_empty(),
                        "sidecar 檔案 {normalized} 的 chunk {index} 缺少 SHA-256。"
                    );
                    validate_hash(
                        &chunk.sha256,
                        &format!("sidecar 檔案 {normalized} 的 chunk {index}"),
                    )?;
                }
                let compression = file.compression.to_ascii_lowercase();
                ensure!(
                    compression.is_empty()
                        || compression == "none"
                        || compression == "zip"
                        || compression == "zstd",
                    "sidecar 檔案 {normalized} 使用不支援的壓縮格式：{}",
                    file.compression
                );
                if compression == "zip" || compression == "zstd" {
                    ensure!(
                        !file.extracted_sha256.trim().is_empty(),
                        "{compression} 壓縮的 sidecar 檔案 {normalized} 需要 extracted_sha256。"
                    );
                }
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledFile {
    pub path: String,
    pub size: u64,
    pub sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_ns: Option<u64>,
}

fn file_mtime_ns(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_nanos() as u64)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledComponent {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub files: Vec<InstalledFile>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PreviousInstall {
    #[serde(default)]
    pub manifest_version: String,
    #[serde(default)]
    pub manifest_source: String,
    #[serde(default)]
    pub components: BTreeMap<String, InstalledComponent>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SidecarState {
    #[serde(default)]
    pub root: String,
    #[serde(default)]
    pub manifest_version: String,
    #[serde(default)]
    pub manifest_source: String,
    #[serde(default)]
    pub components: BTreeMap<String, InstalledComponent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<PreviousInstall>,
}

#[derive(Clone, Debug)]
pub struct ComponentStatus {
    pub id: String,
    pub version: String,
    pub description: String,
    pub download_bytes: u64,
    pub install_bytes: u64,
    pub installed: bool,
    pub up_to_date: bool,
    pub status: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InstallMode {
    Install,
    Repair,
}

fn validate_id(value: &str, label: &str) -> Result<()> {
    let mut bytes = value.bytes();
    ensure!(
        bytes
            .next()
            .is_some_and(|byte| byte.is_ascii_alphanumeric())
            && value.len() <= 64
            && bytes.all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte)),
        "{label} 無效：{value}"
    );
    Ok(())
}

pub fn safe_relative_path(path: &str) -> Result<PathBuf> {
    ensure!(!path.trim().is_empty(), "sidecar 路徑不可為空。");
    ensure!(
        !path.contains(['\\', ':', '\0']),
        "sidecar 路徑含有無效字元：{path}"
    );
    let mut relative = PathBuf::new();
    for segment in path.split('/') {
        ensure!(
            !segment.is_empty() && segment != "." && segment != "..",
            "sidecar 路徑不安全：{path}"
        );
        relative.push(segment);
    }
    ensure!(!relative.as_os_str().is_empty(), "sidecar 路徑不可為空。");
    Ok(relative)
}

pub fn app_sidecar_dir() -> Result<PathBuf> {
    let local = env::var_os("LOCALAPPDATA").context("找不到 LOCALAPPDATA。")?;
    Ok(PathBuf::from(local)
        .join("reDroid Desktop")
        .join("sidecars"))
}

pub fn default_root() -> Result<PathBuf> {
    Ok(app_sidecar_dir()?.join("whpx"))
}

pub fn state_path() -> Result<PathBuf> {
    Ok(app_sidecar_dir()?.join("state.json"))
}

pub fn load_state() -> Result<SidecarState> {
    load_state_from(&state_path()?)
}

fn load_state_from(path: &Path) -> Result<SidecarState> {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .with_context(|| format!("無法解析 sidecar 狀態 {}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(SidecarState::default()),
        Err(error) => {
            Err(error).with_context(|| format!("無法讀取 sidecar 狀態 {}", path.display()))
        }
    }
}

fn save_state_to(path: &Path, state: &SidecarState) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut bytes = serde_json::to_vec_pretty(state)?;
    bytes.push(b'\n');
    fs::write(path, bytes).with_context(|| format!("無法寫入 sidecar 狀態 {}", path.display()))
}

pub fn profile_path(root: &Path) -> PathBuf {
    root.join("profile.json")
}

pub fn inspect(
    manifest: &SidecarManifest,
    root: &Path,
    state: &SidecarState,
) -> Vec<ComponentStatus> {
    manifest
        .components
        .iter()
        .map(|component| {
            let installed = state.components.get(&component.id);
            let mut missing = 0usize;
            let mut wrong_size = 0usize;
            let mut modified_changed = 0usize;
            let mut all_exist = true;
            for file in &component.files {
                let Some(relative) = safe_relative_path(&file.path).ok() else {
                    all_exist = false;
                    missing += 1;
                    continue;
                };
                let target = root.join(relative);
                match fs::metadata(&target) {
                    Ok(metadata) if metadata.is_file() => {
                        let expected = file.installed_size();
                        if expected > 0 && metadata.len() != expected {
                            wrong_size += 1;
                        } else if let Some(recorded) = installed.and_then(|entry| {
                            entry
                                .files
                                .iter()
                                .find(|recorded| recorded.path == file.path)
                        }) && recorded
                            .sha256
                            .eq_ignore_ascii_case(file.installed_sha256())
                            && let Some(recorded_mtime) = recorded.modified_ns
                            && file_mtime_ns(&target) != Some(recorded_mtime)
                        {
                            modified_changed += 1;
                        }
                    }
                    _ => {
                        all_exist = false;
                        missing += 1;
                    }
                }
            }
            let version_matches = installed.is_some_and(|entry| entry.version == component.version);
            let recorded_files_match = installed.is_some_and(|entry| {
                entry.files.len() == component.files.len()
                    && component.files.iter().all(|file| {
                        entry.files.iter().any(|recorded| {
                            recorded.path == file.path
                                && recorded
                                    .sha256
                                    .eq_ignore_ascii_case(file.installed_sha256())
                        })
                    })
            });
            let up_to_date = all_exist
                && version_matches
                && recorded_files_match
                && wrong_size == 0
                && modified_changed == 0;
            let status = if up_to_date {
                "已安裝且為最新版".to_owned()
            } else if !all_exist {
                format!("尚未安裝或缺少 {missing} 個檔案")
            } else if wrong_size > 0 {
                format!("有 {wrong_size} 個檔案大小不符，建議驗證／修復")
            } else if modified_changed > 0 {
                format!("有 {modified_changed} 個檔案修改時間與安裝紀錄不同，建議驗證／修復")
            } else if !version_matches && installed.is_some() {
                format!(
                    "可更新（已安裝 {}，manifest {}）",
                    installed.map(|entry| entry.version.as_str()).unwrap_or("?"),
                    component.version
                )
            } else if !recorded_files_match {
                "檔案存在但尚未由 manifest 驗證，請執行驗證／修復".to_owned()
            } else {
                "尚未安裝".to_owned()
            };
            ComponentStatus {
                id: component.id.clone(),
                version: component.version.clone(),
                description: component.description.clone(),
                download_bytes: component.download_bytes(),
                install_bytes: component.install_bytes(),
                installed: all_exist && installed.is_some(),
                up_to_date,
                status,
            }
        })
        .collect()
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn is_http(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' && index + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3]).ok();
            if let Some(byte) = hex.and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
                output.push(byte);
                index += 3;
                continue;
            }
        }
        output.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&output).into_owned()
}

fn file_url_to_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let rest = percent_decode(rest);
    #[cfg(windows)]
    {
        let path = rest.strip_prefix('/').unwrap_or(&rest);
        if path.len() >= 2 && path.as_bytes()[1] == b':' {
            return Some(PathBuf::from(path));
        }
    }
    Some(PathBuf::from(percent_decode(&rest)))
}

fn manifest_base(source: &str) -> String {
    let source = source.trim();
    if is_http(source) {
        if let Some(index) = source.rfind('/') {
            return source[..index].to_owned();
        }
        return String::new();
    }
    if let Some(path) = file_url_to_path(source) {
        return path
            .parent()
            .map(|parent| parent.to_string_lossy().into_owned())
            .unwrap_or_default();
    }
    Path::new(source)
        .parent()
        .map(|parent| parent.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn resolve_asset_url(base: &str, url: &str) -> String {
    let url = url.trim();
    if is_http(url) || url.starts_with("file://") || Path::new(url).is_absolute() || base.is_empty()
    {
        return url.to_owned();
    }
    if is_http(base) {
        format!(
            "{}/{}",
            base.trim_end_matches('/'),
            url.trim_start_matches('/')
        )
    } else {
        Path::new(base).join(url).to_string_lossy().into_owned()
    }
}

fn curl_exe() -> Result<PathBuf> {
    if let Some(root) = env::var_os("SystemRoot") {
        let path = PathBuf::from(root).join("System32").join("curl.exe");
        if path.is_file() {
            return Ok(path);
        }
    }
    let path = env::var_os("PATH")
        .into_iter()
        .flat_map(|value| env::split_paths(&value).collect::<Vec<_>>())
        .map(|dir| dir.join("curl.exe"))
        .find(|path| path.is_file());
    path.context("找不到 Windows 內建 curl.exe。")
}

fn local_source_path(url: &str) -> Option<PathBuf> {
    if is_http(url) {
        return None;
    }
    if let Some(path) = file_url_to_path(url) {
        return Some(path);
    }
    let path = PathBuf::from(url);
    if path.is_absolute() { Some(path) } else { None }
}

fn report(progress: &mut dyn FnMut(Progress), phase: &str, current: u64, total: u64) {
    progress(Progress {
        phase: phase.to_owned(),
        current,
        total,
    });
}

fn stop_requested(cancel: &AtomicBool, stop: Option<&AtomicBool>) -> bool {
    cancel.load(Ordering::Relaxed) || stop.is_some_and(|flag| flag.load(Ordering::Relaxed))
}

fn asset_candidates(base: &str, mirrors: &[String], url: &str) -> Vec<String> {
    let url = url.trim();
    if is_http(url) || url.starts_with("file://") || Path::new(url).is_absolute() {
        let mut candidates = vec![url.to_owned()];
        if is_http(url) {
            let path_part = url.split(['?', '#']).next().unwrap_or(url);
            if let Some(name) = path_part.rsplit('/').next().filter(|name| !name.is_empty()) {
                for mirror in mirrors {
                    let mirror = mirror.trim().trim_end_matches('/');
                    if mirror.is_empty() {
                        continue;
                    }
                    let candidate = format!("{mirror}/{name}");
                    if !candidates.contains(&candidate) {
                        candidates.push(candidate);
                    }
                }
            }
        }
        return candidates;
    }
    let mut candidates = vec![resolve_asset_url(base, url)];
    for mirror in mirrors {
        let mirror = mirror.trim();
        if mirror.is_empty() {
            continue;
        }
        let candidate = resolve_asset_url(mirror, url);
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    candidates
}

fn copy_local(
    source: &Path,
    destination: &Path,
    expected_size: u64,
    cancel: &AtomicBool,
    stop: Option<&AtomicBool>,
    progress: &mut dyn FnMut(Progress),
    phase: &str,
) -> Result<()> {
    let metadata = fs::metadata(source)
        .with_context(|| format!("找不到本機 sidecar 檔案 {}", source.display()))?;
    let total = if metadata.len() > 0 {
        metadata.len()
    } else {
        expected_size
    };
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    if expected_size > 0 && metadata.len() != expected_size {
        bail!(
            "本機 sidecar 檔案大小不符：{}（{} != {}）",
            source.display(),
            metadata.len(),
            expected_size
        );
    }
    let mut existing = fs::metadata(destination)
        .map(|meta| meta.len())
        .unwrap_or(0);
    if existing > total {
        fs::remove_file(destination).ok();
        existing = 0;
    }
    let mut input = File::open(source)?;
    if existing > 0 {
        input.seek(SeekFrom::Start(existing))?;
    }
    let mut output = OpenOptions::new()
        .create(true)
        .append(existing > 0)
        .write(true)
        .truncate(existing == 0)
        .open(destination)?;
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut current = existing;
    loop {
        if stop_requested(cancel, stop) {
            return Err(anyhow::anyhow!("已取消下載。"));
        }
        let read = input.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        output.write_all(&buffer[..read])?;
        current += read as u64;
        report(progress, phase, current, total);
    }
    output.flush()?;
    Ok(())
}

fn run_curl(
    url: &str,
    destination: &Path,
    resume: bool,
    cancel: &AtomicBool,
    stop: Option<&AtomicBool>,
    progress: &mut dyn FnMut(Progress),
    phase: &str,
    expected_size: u64,
) -> Result<()> {
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    let curl = curl_exe()?;
    let mut command = Command::new(&curl);
    command.creation_flags(CREATE_NO_WINDOW).args([
        "--fail",
        "--location",
        "--silent",
        "--show-error",
        "--retry",
        "3",
        "--connect-timeout",
        "15",
    ]);
    if resume {
        command.arg("--continue-at").arg("-");
    }
    command.arg("--output").arg(destination).arg(url);
    let mut stderr = tempfile::tempfile().context("無法建立 curl 輸出檔。")?;
    let mut child = command
        .stdout(Stdio::null())
        .stderr(Stdio::from(stderr.try_clone()?))
        .spawn()
        .with_context(|| format!("無法啟動 {}。", curl.display()))?;
    loop {
        if stop_requested(cancel, stop) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(anyhow::anyhow!("已取消下載。"));
        }
        if let Some(status) = child.try_wait()? {
            if !status.success() {
                stderr.seek(SeekFrom::Start(0)).ok();
                let mut text = String::new();
                stderr.read_to_string(&mut text).ok();
                return Err(anyhow::anyhow!(
                    "curl 下載失敗（{}）：{}",
                    status,
                    text.trim()
                ));
            }
            break;
        }
        let current = fs::metadata(destination)
            .map(|meta| meta.len())
            .unwrap_or(0);
        if expected_size == 0 {
            report(progress, phase, current, 0);
        } else {
            report(progress, phase, current.min(expected_size), expected_size);
        }
        thread::sleep(Duration::from_millis(120));
    }
    Ok(())
}

fn download_single(
    url: &str,
    destination: &Path,
    expected_size: u64,
    cancel: &AtomicBool,
    stop: Option<&AtomicBool>,
    progress: &mut dyn FnMut(Progress),
    phase: &str,
) -> Result<()> {
    if stop_requested(cancel, stop) {
        return Err(anyhow::anyhow!("已取消下載。"));
    }
    if let Some(source) = local_source_path(url) {
        return copy_local(
            &source,
            destination,
            expected_size,
            cancel,
            stop,
            progress,
            phase,
        );
    }
    let existing = fs::metadata(destination)
        .map(|meta| meta.len())
        .unwrap_or(0);
    if existing > 0 && expected_size > 0 && existing == expected_size {
        report(progress, phase, expected_size, expected_size);
        return Ok(());
    }
    if existing > 0 && expected_size > 0 && existing > expected_size {
        fs::remove_file(destination).ok();
    }
    let resume = fs::metadata(destination).is_ok_and(|meta| meta.len() > 0);
    if let Err(error) = run_curl(
        url,
        destination,
        resume,
        cancel,
        stop,
        progress,
        phase,
        expected_size,
    ) {
        if stop_requested(cancel, stop) {
            return Err(anyhow::anyhow!("已取消下載。"));
        }
        if resume {
            fs::remove_file(destination).ok();
            run_curl(
                url,
                destination,
                false,
                cancel,
                stop,
                progress,
                phase,
                expected_size,
            )
            .with_context(|| format!("下載 {url} 失敗。"))?;
        } else {
            return Err(error).with_context(|| format!("下載 {url} 失敗。"));
        }
    }
    if expected_size > 0 {
        let actual = fs::metadata(destination)?.len();
        if actual != expected_size {
            fs::remove_file(destination).ok();
            bail!("下載檔案大小不符：{url}（{actual} != {expected_size}）");
        }
    }
    Ok(())
}

fn download_candidates(
    candidates: &[String],
    destination: &Path,
    expected_size: u64,
    cancel: &AtomicBool,
    stop: Option<&AtomicBool>,
    progress: &mut dyn FnMut(Progress),
    phase: &str,
) -> Result<()> {
    ensure!(!candidates.is_empty(), "缺少下載 URL。");
    let mut last_error = None;
    for url in candidates {
        match download_single(
            url,
            destination,
            expected_size,
            cancel,
            stop,
            progress,
            phase,
        ) {
            Ok(()) => return Ok(()),
            Err(error) => {
                if stop_requested(cancel, stop) {
                    return Err(anyhow::anyhow!("已取消下載。"));
                }
                last_error = Some(error);
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow::anyhow!("沒有可用的下載來源。")))
        .with_context(|| format!("所有下載來源皆失敗：{}", candidates.join("、")))
}

fn download_to(
    url: &str,
    destination: &Path,
    expected_size: u64,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
    phase: &str,
) -> Result<()> {
    download_single(
        url,
        destination,
        expected_size,
        cancel,
        None,
        progress,
        phase,
    )
}

// Small standalone SHA-256 implementation so sidecar verification needs no extra crate.
struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffer_len: usize,
    total_len: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buffer: [0; 64],
            buffer_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buffer_len > 0 {
            let take = (64 - self.buffer_len).min(data.len());
            self.buffer[self.buffer_len..self.buffer_len + take].copy_from_slice(&data[..take]);
            self.buffer_len += take;
            data = &data[take..];
            if self.buffer_len == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffer_len = 0;
            }
        }
        while data.len() >= 64 {
            let mut block = [0u8; 64];
            block.copy_from_slice(&data[..64]);
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffer_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buffer[self.buffer_len] = 0x80;
        self.buffer_len += 1;
        if self.buffer_len > 56 {
            for byte in &mut self.buffer[self.buffer_len..64] {
                *byte = 0;
            }
            let block = self.buffer;
            self.compress(&block);
            self.buffer_len = 0;
        }
        for byte in &mut self.buffer[self.buffer_len..56] {
            *byte = 0;
        }
        self.buffer[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buffer;
        self.compress(&block);
        let mut output = [0u8; 32];
        for (index, value) in self.state.iter().enumerate() {
            output[index * 4..index * 4 + 4].copy_from_slice(&value.to_be_bytes());
        }
        output
    }

    fn compress(&mut self, block: &[u8; 64]) {
        const K: [u32; 64] = [
            0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
            0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
            0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
            0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
            0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
            0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
            0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
            0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
            0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
            0xc67178f2,
        ];
        let mut w = [0u32; 64];
        for index in 0..16 {
            w[index] = u32::from_be_bytes([
                block[index * 4],
                block[index * 4 + 1],
                block[index * 4 + 2],
                block[index * 4 + 3],
            ]);
        }
        for index in 16..64 {
            let s0 = w[index - 15].rotate_right(7)
                ^ w[index - 15].rotate_right(18)
                ^ (w[index - 15] >> 3);
            let s1 = w[index - 2].rotate_right(17)
                ^ w[index - 2].rotate_right(19)
                ^ (w[index - 2] >> 10);
            w[index] = w[index - 16]
                .wrapping_add(s0)
                .wrapping_add(w[index - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for index in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[index])
                .wrapping_add(w[index]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

#[cfg(test)]
pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file =
        File::open(path).with_context(|| format!("無法開啟檔案計算 SHA-256 {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

fn validate_hash(value: &str, label: &str) -> Result<()> {
    ensure!(
        value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "{label} 的 SHA-256 格式無效：{value}"
    );
    Ok(())
}

fn free_space(path: &Path) -> Option<u64> {
    let mut probe = path.to_path_buf();
    while !probe.exists() {
        if !probe.pop() {
            return None;
        }
    }
    let wide: Vec<u16> = probe.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut available = 0u64;
    unsafe {
        GetDiskFreeSpaceExW(PCWSTR(wide.as_ptr()), Some(&mut available), None, None).ok()?;
    }
    Some(available)
}

pub fn available_space(path: &Path) -> Option<u64> {
    free_space(path)
}

pub fn version_diff_summary(manifest: &SidecarManifest, state: &SidecarState) -> Option<String> {
    if state.components.is_empty() {
        return None;
    }
    let installed: BTreeMap<&str, &str> = state
        .components
        .values()
        .flat_map(|component| {
            component
                .files
                .iter()
                .map(|file| (file.path.as_str(), file.sha256.as_str()))
        })
        .collect();
    let wanted: BTreeMap<&str, &str> = manifest
        .components
        .iter()
        .flat_map(|component| {
            component
                .files
                .iter()
                .map(|file| (file.path.as_str(), file.installed_sha256()))
        })
        .collect();
    let mut added = 0usize;
    let mut changed = 0usize;
    let mut removed = 0usize;
    for (path, sha256) in &wanted {
        match installed.get(path) {
            None => added += 1,
            Some(old) if !old.eq_ignore_ascii_case(sha256) => changed += 1,
            Some(_) => {}
        }
    }
    for path in installed.keys() {
        if !wanted.contains_key(path) {
            removed += 1;
        }
    }
    Some(format!(
        "版本差異：已安裝 {} → manifest {}；新增 {}、變更 {}、移除 {} 個檔案。",
        if state.manifest_version.is_empty() {
            "(未知)"
        } else {
            &state.manifest_version
        },
        manifest.version,
        added,
        changed,
        removed
    ))
}

fn backup_previous_install(root: &Path, previous: &SidecarState) -> Result<bool> {
    let backup_dir = root.join(PREVIOUS_BACKUP_DIR);
    let result = (|| -> Result<bool> {
        if backup_dir.exists() {
            fs::remove_dir_all(&backup_dir)
                .with_context(|| format!("無法清除舊的上一版備份 {}", backup_dir.display()))?;
        }
        for component in previous.components.values() {
            for file in &component.files {
                let relative = safe_relative_path(&file.path)?;
                let source = root.join(&relative);
                let metadata = match fs::metadata(&source) {
                    Ok(metadata) if metadata.is_file() => metadata,
                    _ => return Ok(false),
                };
                if file.size > 0 && metadata.len() != file.size {
                    return Ok(false);
                }
                let target = backup_dir.join(&relative);
                if let Some(parent) = target.parent() {
                    fs::create_dir_all(parent)?;
                }
                if fs::hard_link(&source, &target).is_err() {
                    return Ok(false);
                }
            }
        }
        let profile = profile_path(root);
        if profile.is_file() {
            let backup_profile = backup_dir.join("profile.json");
            if let Some(parent) = backup_profile.parent() {
                fs::create_dir_all(parent)?;
            }
            fs::copy(&profile, &backup_profile)
                .with_context(|| format!("無法備份上一版 WHPX profile {}", profile.display()))?;
        }
        Ok(true)
    })();
    match result {
        Ok(true) => Ok(true),
        Ok(false) => {
            let _ = fs::remove_dir_all(&backup_dir);
            Ok(false)
        }
        Err(error) => {
            let _ = fs::remove_dir_all(&backup_dir);
            Err(error)
        }
    }
}

pub fn rollback_previous() -> Result<SidecarState> {
    rollback_previous_with_state(&state_path()?)
}

fn rollback_previous_with_state(state_file: &Path) -> Result<SidecarState> {
    let mut state = load_state_from(state_file)?;
    let previous = state
        .previous
        .clone()
        .context("沒有可回復的上一版 sidecar 備份。")?;
    let root = PathBuf::from(state.root.trim());
    ensure!(root.is_absolute(), "sidecar 安裝目錄不是完整路徑。");
    let backup_dir = root.join(PREVIOUS_BACKUP_DIR);
    ensure!(
        backup_dir.is_dir(),
        "找不到上一版 sidecar 備份目錄：{}",
        backup_dir.display()
    );
    for component in previous.components.values() {
        for file in &component.files {
            let relative = safe_relative_path(&file.path)?;
            let source = backup_dir.join(&relative);
            let metadata = fs::metadata(&source).with_context(|| {
                format!("上一版 sidecar 備份缺少檔案 {}，無法回復。", file.path)
            })?;
            ensure!(
                metadata.is_file(),
                "上一版 sidecar 備份不是檔案：{}",
                file.path
            );
            ensure!(
                file.size == 0 || metadata.len() == file.size,
                "上一版 sidecar 備份大小不符：{}",
                file.path
            );
        }
    }
    let previous_paths: BTreeSet<String> = previous
        .components
        .values()
        .flat_map(|component| component.files.iter().map(|file| file.path.clone()))
        .collect();
    for component in state.components.values() {
        for file in &component.files {
            if previous_paths.contains(&file.path) {
                continue;
            }
            if let Ok(relative) = safe_relative_path(&file.path) {
                let target = root.join(relative);
                if target.is_file() {
                    fs::remove_file(&target).ok();
                }
            }
        }
    }
    for component in previous.components.values() {
        for file in &component.files {
            let relative = safe_relative_path(&file.path)?;
            let source = backup_dir.join(&relative);
            let target = root.join(&relative);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent)?;
            }
            if target.exists() {
                if target.is_dir() {
                    fs::remove_dir_all(&target)?;
                } else {
                    fs::remove_file(&target)?;
                }
            }
            fs::rename(&source, &target)
                .with_context(|| format!("無法還原上一版 sidecar 檔案 {}", target.display()))?;
        }
    }
    let backup_profile = backup_dir.join("profile.json");
    if backup_profile.is_file() {
        let target = profile_path(&root);
        if target.exists() {
            if target.is_dir() {
                fs::remove_dir_all(&target)?;
            } else {
                fs::remove_file(&target)?;
            }
        }
        fs::rename(&backup_profile, &target)?;
    }
    let _ = fs::remove_dir_all(&backup_dir);
    state.manifest_version = previous.manifest_version;
    state.manifest_source = previous.manifest_source;
    state.components = previous.components;
    state.previous = None;
    save_state_to(state_file, &state)?;
    Ok(state)
}

pub fn load_manifest(
    source: &str,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
) -> Result<(SidecarManifest, Vec<u8>)> {
    let key = embedded_public_key()?;
    load_manifest_with_key(source, key.as_deref(), cancel, progress)
}

fn load_manifest_with_key(
    source: &str,
    public_key: Option<&str>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
) -> Result<(SidecarManifest, Vec<u8>)> {
    let source = source.trim();
    ensure!(
        !source.is_empty(),
        "請輸入 sidecar manifest URL 或本機檔案路徑。"
    );
    let bytes = if is_http(source) {
        let temp = tempfile::NamedTempFile::new().context("無法建立 manifest 暫存檔。")?;
        let path = temp.path().to_path_buf();
        download_to(source, &path, 0, cancel, progress, "下載 sidecar manifest")?;
        fs::read(&path)?
    } else if let Some(path) = file_url_to_path(source) {
        fs::read(&path).with_context(|| format!("無法讀取 sidecar manifest {}", path.display()))?
    } else {
        let path = PathBuf::from(source);
        fs::read(&path).with_context(|| format!("無法讀取 sidecar manifest {}", path.display()))?
    };
    let manifest: SidecarManifest =
        serde_json::from_slice(&bytes).context("無法解析 sidecar manifest JSON。")?;
    manifest.validate()?;
    if let Some(key) = public_key {
        verify_required_signature(&manifest, key)?;
    }
    Ok((manifest, bytes))
}

pub fn embedded_public_key() -> Result<Option<String>> {
    let Some(raw) = option_env!("REDROID_SIDECAR_PUBLIC_KEY") else {
        return Ok(None);
    };
    let key = raw.trim().to_ascii_lowercase();
    if key.is_empty() {
        return Ok(None);
    }
    decode_hex::<32>(&key, "內嵌 sidecar 公開金鑰")?;
    Ok(Some(key))
}

pub fn signature_summary(manifest: &SidecarManifest) -> String {
    if manifest.signature.trim().is_empty() {
        "未簽章".into()
    } else if embedded_public_key().ok().flatten().is_some() {
        "Ed25519 簽章（已用內嵌公開金鑰驗證）".into()
    } else {
        "Ed25519 簽章（此版本未內嵌公開金鑰）".into()
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn decode_hex<const N: usize>(value: &str, label: &str) -> Result<[u8; N]> {
    let value = value.trim();
    ensure!(
        value.len() == N * 2 && value.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "{label} 格式無效：需為 {} 個十六進位字元。",
        N * 2
    );
    let mut output = [0u8; N];
    for (index, byte) in output.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&value[index * 2..index * 2 + 2], 16)
            .expect("hex digits were validated");
    }
    Ok(output)
}

pub fn manifest_signing_bytes(manifest: &SidecarManifest) -> Result<Vec<u8>> {
    let mut unsigned = manifest.clone();
    unsigned.signature.clear();
    serde_json::to_vec(&unsigned).context("無法序列化 sidecar manifest。")
}

pub fn generate_sidecar_keypair() -> Result<(String, String)> {
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed)
        .map_err(|error| anyhow::anyhow!("無法取得安全隨機數以產生 Ed25519 金鑰：{error}"))?;
    let signing = SigningKey::from_bytes(&seed);
    Ok((
        encode_hex(&seed),
        encode_hex(signing.verifying_key().as_bytes()),
    ))
}

pub fn sign_manifest(manifest: &mut SidecarManifest, private_key_hex: &str) -> Result<String> {
    let seed = decode_hex::<32>(private_key_hex, "Ed25519 私鑰")?;
    let signing = SigningKey::from_bytes(&seed);
    let public = encode_hex(signing.verifying_key().as_bytes());
    manifest.signature.clear();
    let message = manifest_signing_bytes(manifest)?;
    manifest.signature = encode_hex(&signing.sign(&message).to_bytes());
    let verifying = signing.verifying_key();
    let parsed = Signature::from_bytes(&decode_hex::<64>(
        &manifest.signature,
        "sidecar manifest 簽章",
    )?);
    verifying
        .verify(&message, &parsed)
        .context("新產生的 sidecar manifest 簽章驗證失敗。")?;
    Ok(public)
}

#[cfg(test)]
pub fn public_key_for_private(private_key_hex: &str) -> Result<String> {
    let seed = decode_hex::<32>(private_key_hex, "Ed25519 私鑰")?;
    Ok(encode_hex(
        SigningKey::from_bytes(&seed).verifying_key().as_bytes(),
    ))
}

pub fn verify_manifest_signature(manifest: &SidecarManifest, public_key_hex: &str) -> Result<()> {
    ensure!(
        !manifest.signature.trim().is_empty(),
        "sidecar manifest 缺少 Ed25519 簽章。"
    );
    let public = decode_hex::<32>(public_key_hex, "sidecar 公開金鑰")?;
    let verifying = VerifyingKey::from_bytes(&public).context("sidecar 公開金鑰無效。")?;
    let signature = Signature::from_bytes(&decode_hex::<64>(
        &manifest.signature,
        "sidecar manifest 簽章",
    )?);
    let message = manifest_signing_bytes(manifest)?;
    verifying
        .verify(&message, &signature)
        .context("sidecar manifest Ed25519 簽章驗證失敗。")?;
    Ok(())
}

fn verify_required_signature(manifest: &SidecarManifest, public_key_hex: &str) -> Result<()> {
    ensure!(
        !manifest.signature.trim().is_empty(),
        "sidecar manifest 缺少 Ed25519 簽章；此程式要求已簽章的 manifest。"
    );
    verify_manifest_signature(manifest, public_key_hex)
        .context("sidecar manifest 簽章驗證失敗；manifest 可能被竄改或使用了不同的簽章金鑰。")
}

pub fn import_existing(directory: &Path) -> Result<PathBuf> {
    import_existing_with_state(directory, &state_path()?)
}

fn import_existing_with_state(directory: &Path, state_file: &Path) -> Result<PathBuf> {
    ensure!(
        directory.is_dir(),
        "匯入路徑不是目錄：{}",
        directory.display()
    );
    let directory = if directory.is_absolute() {
        directory.to_path_buf()
    } else {
        fs::canonicalize(directory)
            .with_context(|| format!("無法解析匯入目錄 {}", directory.display()))?
    };
    let mut candidates = vec![directory.join("profile.json")];
    if let Ok(entries) = fs::read_dir(&directory) {
        let mut others: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| path.is_file())
            .filter(|path| {
                path.extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
            })
            .filter(|path| path.file_name().is_none_or(|name| name != "profile.json"))
            .collect();
        others.sort();
        candidates.extend(others);
    }
    let mut last_error = None;
    for candidate in candidates {
        if !candidate.is_file() {
            continue;
        }
        match WhpxProfile::read(&candidate).and_then(|profile| profile.validate(&candidate)) {
            Ok(()) => {
                let mut state = load_state_from(state_file).unwrap_or_default();
                state.root = directory.to_string_lossy().into_owned();
                let _ = save_state_to(state_file, &state);
                return Ok(candidate);
            }
            Err(error) => last_error = Some(error),
        }
    }
    let detail = last_error
        .map(|error| format!("：{error:#}"))
        .unwrap_or_default();
    bail!(
        "目錄中找不到有效的 WHPX profile.json（需要包含 crosvm、磁碟、核心、initrd 與 SSH 設定）{detail}"
    )
}

fn expected_installed_size(file: &SidecarFile) -> u64 {
    file.installed_size()
}

fn file_installed_matches(path: &Path, file: &SidecarFile, verify_hash: bool) -> bool {
    let Ok(metadata) = fs::metadata(path) else {
        return false;
    };
    if !metadata.is_file() {
        return false;
    }
    let expected = expected_installed_size(file);
    if expected > 0 && metadata.len() != expected {
        return false;
    }
    if verify_hash {
        let expected_hash = file.installed_sha256();
        if expected_hash.is_empty() {
            return false;
        }
        return sha256_file(path).is_ok_and(|hash| hash.eq_ignore_ascii_case(expected_hash));
    }
    true
}

struct ChunkedReader {
    parts: Vec<PathBuf>,
    sizes: Vec<u64>,
    total: u64,
    position: u64,
    current: Option<(usize, File, u64)>,
}

impl ChunkedReader {
    fn new(parts: &[PathBuf]) -> Result<Self> {
        let mut sizes = Vec::with_capacity(parts.len());
        let mut total = 0u64;
        for part in parts {
            let size = fs::metadata(part)
                .with_context(|| format!("找不到 sidecar chunk 檔案 {}", part.display()))?
                .len();
            total = total
                .checked_add(size)
                .context("sidecar chunk 總大小溢位。")?;
            sizes.push(size);
        }
        Ok(Self {
            parts: parts.to_vec(),
            sizes,
            total,
            position: 0,
            current: None,
        })
    }
}

impl Read for ChunkedReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.position >= self.total {
            return Ok(0);
        }
        let mut written = 0usize;
        while written < buf.len() && self.position < self.total {
            let mut index = 0usize;
            let mut offset = self.position;
            while index < self.sizes.len() && offset >= self.sizes[index] {
                offset -= self.sizes[index];
                index += 1;
            }
            if index >= self.sizes.len() {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "sidecar chunk 範圍超出總大小。",
                ));
            }
            let need_seek = match &mut self.current {
                Some((current_index, _, current_offset)) => {
                    *current_index != index || *current_offset != offset
                }
                None => true,
            };
            if need_seek {
                let mut file = File::open(&self.parts[index])?;
                if offset > 0 {
                    file.seek(SeekFrom::Start(offset))?;
                }
                self.current = Some((index, file, offset));
            }
            let remaining = (self.sizes[index] - offset) as usize;
            let want = (buf.len() - written).min(remaining);
            let Some((_, file, current_offset)) = &mut self.current else {
                unreachable!()
            };
            let read = file.read(&mut buf[written..written + want])?;
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "sidecar chunk 提前結束。",
                ));
            }
            written += read;
            self.position += read as u64;
            *current_offset += read as u64;
        }
        Ok(written)
    }
}

impl Seek for ChunkedReader {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let target = match style {
            SeekFrom::Start(offset) => offset as i128,
            SeekFrom::End(offset) => self.total as i128 + offset as i128,
            SeekFrom::Current(offset) => self.position as i128 + offset as i128,
        };
        if target < 0 || target > self.total as i128 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "sidecar chunk seek 超出範圍。",
            ));
        }
        self.position = target as u64;
        self.current = None;
        Ok(self.position)
    }
}

struct ChunkWaitState {
    inner: Mutex<ChunkWaitInner>,
    ready: Condvar,
}

struct ChunkWaitInner {
    ready: Vec<bool>,
    error: Option<String>,
}

impl ChunkWaitState {
    fn new(count: usize) -> Self {
        Self {
            inner: Mutex::new(ChunkWaitInner {
                ready: vec![false; count],
                error: None,
            }),
            ready: Condvar::new(),
        }
    }

    fn mark_ready(&self, index: usize) {
        if let Ok(mut inner) = self.inner.lock()
            && let Some(slot) = inner.ready.get_mut(index)
        {
            *slot = true;
        }
        self.ready.notify_all();
    }

    fn fail(&self, message: &str) {
        if let Ok(mut inner) = self.inner.lock()
            && inner.error.is_none()
        {
            inner.error = Some(message.to_owned());
        }
        self.ready.notify_all();
    }

    fn wait_ready(&self, index: usize, cancel: &AtomicBool) -> io::Result<()> {
        let mut inner = self
            .inner
            .lock()
            .map_err(|_| io::Error::other("sidecar chunk 狀態鎖定失敗。"))?;
        loop {
            if let Some(error) = &inner.error {
                return Err(io::Error::other(error.clone()));
            }
            if cancel.load(Ordering::Relaxed) {
                return Err(io::Error::other("已取消下載。"));
            }
            if inner.ready.get(index).copied().unwrap_or(false) {
                return Ok(());
            }
            inner = self
                .ready
                .wait(inner)
                .map_err(|_| io::Error::other("sidecar chunk 等待失敗。"))?;
        }
    }
}

struct WaitingChunkReader<'a> {
    parts: Vec<PathBuf>,
    sizes: Vec<u64>,
    total: u64,
    position: u64,
    current: Option<(usize, File, u64)>,
    state: Arc<ChunkWaitState>,
    cancel: &'a AtomicBool,
}

impl<'a> WaitingChunkReader<'a> {
    fn new(
        parts: Vec<PathBuf>,
        sizes: Vec<u64>,
        total: u64,
        state: Arc<ChunkWaitState>,
        cancel: &'a AtomicBool,
    ) -> Self {
        Self {
            parts,
            sizes,
            total,
            position: 0,
            current: None,
            state,
            cancel,
        }
    }

    fn locate(&self, mut offset: u64) -> io::Result<(usize, u64)> {
        let mut index = 0usize;
        while index < self.sizes.len() && offset >= self.sizes[index] {
            offset -= self.sizes[index];
            index += 1;
        }
        if index >= self.sizes.len() {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "sidecar chunk 範圍超出總大小。",
            ));
        }
        Ok((index, offset))
    }
}

impl Read for WaitingChunkReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || self.position >= self.total {
            return Ok(0);
        }
        let mut written = 0usize;
        while written < buf.len() && self.position < self.total {
            let (index, offset) = self.locate(self.position)?;
            let need_seek = match &mut self.current {
                Some((current_index, _, current_offset)) => {
                    *current_index != index || *current_offset != offset
                }
                None => true,
            };
            if need_seek {
                self.state.wait_ready(index, self.cancel)?;
                let mut file = File::open(&self.parts[index])?;
                if offset > 0 {
                    file.seek(SeekFrom::Start(offset))?;
                }
                self.current = Some((index, file, offset));
            }
            let remaining = (self.sizes[index] - offset) as usize;
            let want = (buf.len() - written).min(remaining);
            let Some((_, file, current_offset)) = &mut self.current else {
                unreachable!()
            };
            let read = file.read(&mut buf[written..written + want])?;
            if read == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "sidecar chunk 提前結束。",
                ));
            }
            written += read;
            self.position += read as u64;
            *current_offset += read as u64;
        }
        Ok(written)
    }
}

impl Seek for WaitingChunkReader<'_> {
    fn seek(&mut self, style: SeekFrom) -> io::Result<u64> {
        let target = match style {
            SeekFrom::Start(offset) => offset as i128,
            SeekFrom::End(offset) => self.total as i128 + offset as i128,
            SeekFrom::Current(offset) => self.position as i128 + offset as i128,
        };
        if target < 0 || target > self.total as i128 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "sidecar chunk seek 超出範圍。",
            ));
        }
        self.position = target as u64;
        self.current = None;
        Ok(self.position)
    }
}

enum ChunkEvent {
    Chunk { index: usize, current: u64 },
    Extract { current: u64 },
}

fn hex_sha256(hasher: Sha256) -> String {
    hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn hash_chunks(parts: &[PathBuf], cancel: &AtomicBool) -> Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    for part in parts {
        let mut input = File::open(part)?;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(anyhow::anyhow!("已取消下載。"));
            }
            let read = input.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
        }
    }
    Ok(hex_sha256(hasher))
}

fn assemble_chunks(parts: &[PathBuf], target: &Path, cancel: &AtomicBool) -> Result<String> {
    let mut output = File::create(target)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    for part in parts {
        let mut input = File::open(part)?;
        loop {
            if cancel.load(Ordering::Relaxed) {
                drop(output);
                fs::remove_file(target).ok();
                return Err(anyhow::anyhow!("已取消下載。"));
            }
            let read = input.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            output.write_all(&buffer[..read])?;
            hasher.update(&buffer[..read]);
        }
    }
    output.flush()?;
    Ok(hex_sha256(hasher))
}

fn extract_zip_reader<R: Read + Seek>(
    reader: R,
    archive_label: &str,
    entry_name: &str,
    target: &Path,
    expected_size: u64,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
    phase: &str,
) -> Result<String> {
    let mut archive = zip::ZipArchive::new(reader)
        .with_context(|| format!("無法開啟 zip sidecar {archive_label}"))?;
    let index = if entry_name.is_empty() {
        (0..archive.len())
            .find(|index| archive.by_index(*index).is_ok_and(|entry| !entry.is_dir()))
            .context("zip sidecar 中找不到檔案。")?
    } else {
        (0..archive.len())
            .find(|index| {
                archive
                    .by_index(*index)
                    .is_ok_and(|entry| entry.name() == entry_name)
            })
            .with_context(|| format!("zip sidecar 中找不到 {entry_name}。"))?
    };
    let mut entry = archive.by_index(index)?;
    let mut output = File::create(target)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut current = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(output);
            fs::remove_file(target).ok();
            return Err(anyhow::anyhow!("已取消下載。"));
        }
        let read = entry.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        output.write_all(&buffer[..read])?;
        hasher.update(&buffer[..read]);
        current += read as u64;
        let total = if expected_size > 0 {
            expected_size
        } else {
            current
        };
        report(progress, phase, current, total);
    }
    output.flush()?;
    Ok(hex_sha256(hasher))
}

fn extract_zstd_reader<R: Read>(
    reader: R,
    target: &Path,
    expected_size: u64,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
    phase: &str,
) -> Result<String> {
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(reader)
        .map_err(|error| anyhow::anyhow!("無法開啟 zstd sidecar 壓縮串流：{error:?}"))?;
    let mut output = File::create(target)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1024 * 1024];
    let mut current = 0u64;
    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(output);
            fs::remove_file(target).ok();
            return Err(anyhow::anyhow!("已取消下載。"));
        }
        let read = decoder.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        output.write_all(&buffer[..read])?;
        hasher.update(&buffer[..read]);
        current += read as u64;
        let total = if expected_size > 0 {
            expected_size
        } else {
            current
        };
        report(progress, phase, current, total);
    }
    output.flush()?;
    Ok(hex_sha256(hasher))
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct ChunkJournal {
    #[serde(default)]
    chunks: BTreeMap<usize, ChunkJournalRecord>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct ChunkJournalRecord {
    size: u64,
    #[serde(default)]
    modified_ns: Option<u64>,
    sha256: String,
}

impl ChunkJournal {
    fn load(path: &Path) -> Self {
        fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    fn save(&self, path: &Path) {
        if let Ok(bytes) = serde_json::to_vec(self) {
            let _ = fs::write(path, bytes);
        }
    }

    fn matches(&self, index: usize, part: &Path, chunk: &SidecarChunk) -> bool {
        let Some(record) = self.chunks.get(&index) else {
            return false;
        };
        let Ok(metadata) = fs::metadata(part) else {
            return false;
        };
        metadata.is_file()
            && (chunk.size == 0 || metadata.len() == chunk.size)
            && record.size == metadata.len()
            && record.sha256.eq_ignore_ascii_case(&chunk.sha256)
            && record.modified_ns.is_some()
            && record.modified_ns == file_mtime_ns(part)
    }

    fn record(&mut self, index: usize, part: &Path, chunk: &SidecarChunk) {
        let Ok(metadata) = fs::metadata(part) else {
            return;
        };
        self.chunks.insert(
            index,
            ChunkJournalRecord {
                size: metadata.len(),
                modified_ns: file_mtime_ns(part),
                sha256: chunk.sha256.to_ascii_lowercase(),
            },
        );
    }
}

fn adaptive_chunk_workers(chunk_count: usize, total_bytes: u64) -> usize {
    if chunk_count <= 1 {
        return 1;
    }
    let cores = thread::available_parallelism().map_or(4, usize::from);
    let preferred = if total_bytes >= 1024 * 1024 * 1024 {
        6
    } else if total_bytes >= 256 * 1024 * 1024 {
        4
    } else {
        2
    };
    chunk_count.min(preferred).min(cores.max(2)).clamp(1, 8)
}

fn install_file(
    component: &SidecarComponent,
    file: &SidecarFile,
    index: usize,
    base: &str,
    mirror_bases: &[String],
    root: &Path,
    mode: InstallMode,
    previous: Option<&InstalledComponent>,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
    completed_download: &mut u64,
    total_download: u64,
) -> Result<InstalledFile> {
    let relative = safe_relative_path(&file.path)?;
    let target = root.join(&relative);
    let download_size = file.download_size();
    let recorded = previous.and_then(|entry| {
        entry
            .files
            .iter()
            .find(|recorded| recorded.path == file.path)
    });
    let record_matches = recorded.is_some_and(|recorded| {
        recorded
            .sha256
            .eq_ignore_ascii_case(file.installed_sha256())
            && recorded.size == expected_installed_size(file)
    });
    let cached_repair_ok = record_matches
        && recorded
            .and_then(|recorded| recorded.modified_ns)
            .is_some_and(|mtime| file_mtime_ns(&target) == Some(mtime))
        && file_installed_matches(&target, file, false);
    let skip = match mode {
        InstallMode::Install => record_matches && file_installed_matches(&target, file, false),
        InstallMode::Repair => cached_repair_ok || file_installed_matches(&target, file, true),
    };
    if skip {
        *completed_download += download_size;
        report(
            progress,
            &format!(
                "{} {}",
                if mode == InstallMode::Repair && cached_repair_ok {
                    "已驗證（快取）"
                } else {
                    "已驗證"
                },
                file.path
            ),
            *completed_download,
            total_download,
        );
        return Ok(InstalledFile {
            path: file.path.clone(),
            size: fs::metadata(&target).map(|meta| meta.len()).unwrap_or(0),
            sha256: file.installed_sha256().to_owned(),
            modified_ns: file_mtime_ns(&target),
        });
    }
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    let work_dir = root.join(".downloads").join(&component.id).join(format!(
        "{index}-{}",
        safe_relative_path(&file.path)?
            .to_string_lossy()
            .replace(['/', '\\'], "_")
    ));
    fs::create_dir_all(&work_dir)?;
    let file_base = *completed_download;

    let mut chunk_files: Option<Vec<PathBuf>> = None;
    let archive_path: Option<PathBuf> = if file.chunks.is_empty() {
        let part = work_dir.join(format!("{index}.download"));
        let candidates = asset_candidates(base, mirror_bases, &file.url);
        let mut attempts = 0;
        loop {
            attempts += 1;
            let result = (|| -> Result<()> {
                let mut file_progress = |event: Progress| {
                    let mapped = file_base + event.current.min(download_size);
                    report(
                        progress,
                        &format!("{}：{}", event.phase, file.path),
                        mapped.min(total_download),
                        total_download,
                    );
                };
                download_candidates(
                    &candidates,
                    &part,
                    file.size,
                    cancel,
                    None,
                    &mut file_progress,
                    "下載檔案",
                )?;
                if file.size > 0 {
                    let actual = fs::metadata(&part)?.len();
                    ensure!(actual == file.size, "檔案大小不符：{}", file.path);
                }
                if !file.sha256.trim().is_empty() {
                    validate_hash(&file.sha256, "sidecar 檔案")?;
                    let actual = sha256_file(&part)?;
                    ensure!(
                        actual.eq_ignore_ascii_case(&file.sha256),
                        "檔案 SHA-256 不符：{}",
                        file.path
                    );
                }
                Ok(())
            })();
            match result {
                Ok(()) => break,
                Err(error) if attempts < 2 && !cancel.load(Ordering::Relaxed) => {
                    fs::remove_file(&part).ok();
                    let _ = error;
                }
                Err(error) => return Err(error),
            }
        }
        Some(part)
    } else {
        let chunk_count = file.chunks.len();
        let chunk_parts: Vec<PathBuf> = (0..chunk_count)
            .map(|chunk_index| work_dir.join(format!("{index}.{chunk_index}.chunk")))
            .collect();
        let journal_path = work_dir.join(format!("{index}.chunks.json"));
        let journal = Mutex::new(ChunkJournal::load(&journal_path));
        let max_workers = adaptive_chunk_workers(chunk_count, download_size);
        let stop = AtomicBool::new(false);
        let next_chunk = AtomicUsize::new(0);
        let first_error: Mutex<Option<String>> = Mutex::new(None);
        let mut chunk_current = vec![0u64; chunk_count];
        let zip_mode = file.is_compressed() && file.compression.eq_ignore_ascii_case("zip");
        let zstd_mode = file.is_compressed() && file.compression.eq_ignore_ascii_case("zstd");
        let chunk_sizes: Vec<u64> = file.chunks.iter().map(|chunk| chunk.size).collect();
        let stream_extract = (zip_mode || zstd_mode)
            && chunk_count > 1
            && chunk_sizes.iter().all(|&size| size > 0)
            && chunk_sizes.iter().sum::<u64>() == file.size;
        // Put the last zip chunk first so the central directory is available
        // early; zstd and other streams are consumed from the first chunk.
        let schedule: Vec<usize> = if zip_mode && chunk_count > 1 {
            std::iter::once(chunk_count - 1)
                .chain(0..chunk_count - 1)
                .collect()
        } else {
            (0..chunk_count).collect()
        };
        let wait_state = Arc::new(ChunkWaitState::new(chunk_count));
        let temp_target = target.with_extension("redroid-part");
        let _ = fs::remove_file(&temp_target);
        let (sender, receiver) = mpsc::channel::<ChunkEvent>();
        let stop_ref = &stop;
        let extraction: Option<Result<String>> = thread::scope(|scope| {
            let mut handles = Vec::with_capacity(max_workers);
            for _ in 0..max_workers {
                let sender = sender.clone();
                let stop_flag = stop_ref;
                let next_chunk = &next_chunk;
                let first_error = &first_error;
                let chunk_parts = &chunk_parts;
                let journal = &journal;
                let journal_path = &journal_path;
                let schedule = &schedule;
                let wait_state = wait_state.clone();
                handles.push(scope.spawn(move || {
                    loop {
                        if stop_requested(cancel, Some(stop_flag)) {
                            wait_state.fail("已取消下載。");
                            break;
                        }
                        let order_index = next_chunk.fetch_add(1, Ordering::Relaxed);
                        if order_index >= chunk_count {
                            break;
                        }
                        let chunk_index = schedule[order_index];
                        let chunk = &file.chunks[chunk_index];
                        let part = &chunk_parts[chunk_index];
                        let candidates = asset_candidates(base, mirror_bases, &chunk.url);
                        let mut attempts = 0usize;
                        let result = loop {
                            attempts += 1;
                            let cached_valid = journal
                                .lock()
                                .ok()
                                .is_some_and(|journal| journal.matches(chunk_index, part, chunk));
                            let already_valid = if cached_valid {
                                true
                            } else {
                                let size_ok = part.is_file()
                                    && (chunk.size == 0
                                        || fs::metadata(part).map(|meta| meta.len()).unwrap_or(0)
                                            == chunk.size);
                                if size_ok
                                    && sha256_file(part)
                                        .is_ok_and(|hash| hash.eq_ignore_ascii_case(&chunk.sha256))
                                {
                                    if let Ok(mut journal) = journal.lock() {
                                        journal.record(chunk_index, part, chunk);
                                        journal.save(journal_path);
                                    }
                                    true
                                } else {
                                    false
                                }
                            };
                            if already_valid {
                                break Ok(());
                            }
                            if part.is_file()
                                && chunk.size > 0
                                && fs::metadata(part).map(|meta| meta.len()).unwrap_or(0)
                                    > chunk.size
                            {
                                fs::remove_file(part).ok();
                            }
                            let attempt = (|| -> Result<()> {
                                let mut chunk_phase = |event: Progress| {
                                    let _ = sender.send(ChunkEvent::Chunk {
                                        index: chunk_index,
                                        current: event.current.min(chunk.size),
                                    });
                                };
                                download_candidates(
                                    &candidates,
                                    part,
                                    chunk.size,
                                    cancel,
                                    Some(stop_flag),
                                    &mut chunk_phase,
                                    &format!("下載 {}", file.path),
                                )?;
                                if chunk.size > 0 {
                                    let actual = fs::metadata(part)?.len();
                                    ensure!(
                                        actual == chunk.size,
                                        "chunk 大小不符：{} #{}",
                                        file.path,
                                        chunk_index + 1
                                    );
                                }
                                validate_hash(&chunk.sha256, "sidecar chunk")?;
                                let actual = sha256_file(part)?;
                                ensure!(
                                    actual.eq_ignore_ascii_case(&chunk.sha256),
                                    "chunk SHA-256 不符：{} #{}",
                                    file.path,
                                    chunk_index + 1
                                );
                                Ok(())
                            })();
                            match attempt {
                                Ok(()) => break Ok(()),
                                Err(error)
                                    if attempts < 2 && !stop_requested(cancel, Some(stop_flag)) =>
                                {
                                    fs::remove_file(part).ok();
                                    let _ = error;
                                }
                                Err(error) => break Err(error),
                            }
                        };
                        match result {
                            Ok(()) => {
                                if let Ok(mut journal) = journal.lock() {
                                    journal.record(chunk_index, part, chunk);
                                    journal.save(journal_path);
                                }
                                wait_state.mark_ready(chunk_index);
                                let _ = sender.send(ChunkEvent::Chunk {
                                    index: chunk_index,
                                    current: chunk.size,
                                });
                            }
                            Err(error) => {
                                let text = format!("{error:#}");
                                if let Ok(mut slot) = first_error.lock()
                                    && slot.is_none()
                                {
                                    *slot = Some(text.clone());
                                }
                                wait_state.fail(&text);
                                stop_flag.store(true, Ordering::Relaxed);
                                break;
                            }
                        }
                    }
                }));
            }
            let extract_handle = stream_extract.then(|| {
                let sender = sender.clone();
                let wait_state = wait_state.clone();
                let stop_flag = stop_ref;
                let parts = chunk_parts.clone();
                let sizes = chunk_sizes.clone();
                let target_path = temp_target.clone();
                let entry = file.archive_entry.clone();
                let expected_size = file.file_size;
                let file_path = file.path.clone();
                scope.spawn(move || -> Result<String> {
                    let result = (|| -> Result<String> {
                        let reader = WaitingChunkReader::new(
                            parts,
                            sizes,
                            download_size,
                            wait_state.clone(),
                            cancel,
                        );
                        let mut last_report: Option<Instant> = None;
                        let mut extract_progress = |event: Progress| {
                            if last_report
                                .is_none_or(|last| last.elapsed() >= Duration::from_millis(150))
                            {
                                last_report = Some(Instant::now());
                                let _ = sender.send(ChunkEvent::Extract {
                                    current: event.current,
                                });
                            }
                        };
                        let phase = format!("解壓 {}", file_path);
                        if zip_mode {
                            extract_zip_reader(
                                reader,
                                &format!("（{} 個 chunk）", chunk_count),
                                &entry,
                                &target_path,
                                expected_size,
                                cancel,
                                &mut extract_progress,
                                &phase,
                            )
                        } else {
                            extract_zstd_reader(
                                reader,
                                &target_path,
                                expected_size,
                                cancel,
                                &mut extract_progress,
                                &phase,
                            )
                        }
                    })();
                    if let Err(error) = &result {
                        wait_state.fail(&format!("{error:#}"));
                        stop_flag.store(true, Ordering::Relaxed);
                    }
                    result
                })
            });
            drop(sender);
            while let Ok(event) = receiver.recv() {
                match event {
                    ChunkEvent::Chunk { index, current } => {
                        if let Some(slot) = chunk_current.get_mut(index) {
                            *slot = (*slot).max(current.min(file.chunks[index].size));
                        }
                        let downloaded = chunk_current.iter().sum::<u64>().min(download_size);
                        report(
                            progress,
                            &format!(
                                "下載 {}（{} 個 chunk{}）",
                                file.path,
                                chunk_count,
                                if stream_extract {
                                    "，解壓重疊"
                                } else {
                                    ""
                                }
                            ),
                            file_base + downloaded,
                            total_download,
                        );
                    }
                    ChunkEvent::Extract { current } => {
                        let downloaded = chunk_current.iter().sum::<u64>().min(download_size);
                        report(
                            progress,
                            &format!(
                                "解壓 {}（{} / {}，與下載重疊）",
                                file.path,
                                format_bytes(current),
                                format_bytes(file.file_size.max(current))
                            ),
                            file_base + downloaded,
                            total_download,
                        );
                    }
                }
            }
            for handle in handles {
                if handle.join().is_err()
                    && let Ok(mut slot) = first_error.lock()
                    && slot.is_none()
                {
                    *slot = Some("背景下載執行緒意外結束。".into());
                }
            }
            extract_handle.map(|handle| match handle.join() {
                Ok(result) => result,
                Err(_) => Err(anyhow::anyhow!("背景解壓執行緒意外結束。")),
            })
        });
        if cancel.load(Ordering::Relaxed) {
            if stream_extract {
                let _ = fs::remove_file(&temp_target);
            }
            return Err(anyhow::anyhow!("已取消下載。"));
        }
        let extraction_error = extraction
            .as_ref()
            .and_then(|result| result.as_ref().err().map(|error| format!("{error:#}")));
        if let Ok(slot) = first_error.lock()
            && let Some(error) = slot.as_ref()
            && !(extraction_error.is_some() && error.contains("已取消下載"))
        {
            if stream_extract {
                let _ = fs::remove_file(&temp_target);
            }
            return Err(anyhow::anyhow!("{error}"));
        }
        if let Some(extraction) = extraction {
            let extracted_hash = match extraction {
                Ok(hash) => hash,
                Err(error) => {
                    let _ = fs::remove_file(&temp_target);
                    return Err(error);
                }
            };
            let finalize = (|| -> Result<InstalledFile> {
                if !file.sha256.trim().is_empty() {
                    validate_hash(&file.sha256, "sidecar 檔案")?;
                    let actual = hash_chunks(&chunk_parts, cancel)?;
                    ensure!(
                        actual.eq_ignore_ascii_case(&file.sha256),
                        "檔案 SHA-256 不符：{}",
                        file.path
                    );
                }
                let metadata = fs::metadata(&temp_target).with_context(|| {
                    format!("找不到解壓後的 sidecar 檔案 {}", temp_target.display())
                })?;
                ensure!(
                    file.file_size == 0 || metadata.len() == file.file_size,
                    "解壓後大小不符：{}",
                    file.path
                );
                if !file.extracted_sha256.trim().is_empty() {
                    validate_hash(&file.extracted_sha256, "sidecar 解壓後檔案")?;
                    ensure!(
                        extracted_hash.eq_ignore_ascii_case(&file.extracted_sha256),
                        "解壓後 SHA-256 不符：{}",
                        file.path
                    );
                }
                if target.exists() {
                    if target.is_dir() {
                        fs::remove_dir_all(&target)?;
                    } else {
                        fs::remove_file(&target)?;
                    }
                }
                fs::rename(&temp_target, &target).with_context(|| {
                    format!("無法安裝解壓後的 sidecar 檔案 {}", target.display())
                })?;
                for part in &chunk_parts {
                    let _ = fs::remove_file(part);
                }
                let _ = fs::remove_dir_all(&work_dir);
                *completed_download += download_size;
                report(
                    progress,
                    &format!("已安裝 {}", file.path),
                    (*completed_download).min(total_download),
                    total_download,
                );
                Ok(InstalledFile {
                    path: file.path.clone(),
                    size: fs::metadata(&target)?.len(),
                    sha256: file.installed_sha256().to_owned(),
                    modified_ns: file_mtime_ns(&target),
                })
            })();
            if finalize.is_err() {
                let _ = fs::remove_file(&temp_target);
            }
            return finalize;
        }
        if file.is_compressed() {
            if !file.sha256.trim().is_empty() {
                validate_hash(&file.sha256, "sidecar 檔案")?;
                let actual = hash_chunks(&chunk_parts, cancel)?;
                ensure!(
                    actual.eq_ignore_ascii_case(&file.sha256),
                    "檔案 SHA-256 不符：{}",
                    file.path
                );
            }
            chunk_files = Some(chunk_parts);
            None
        } else {
            let archive = work_dir.join(format!("{index}.archive"));
            let actual = assemble_chunks(&chunk_parts, &archive, cancel)?;
            if !file.sha256.trim().is_empty() {
                validate_hash(&file.sha256, "sidecar 檔案")?;
                ensure!(
                    actual.eq_ignore_ascii_case(&file.sha256),
                    "檔案 SHA-256 不符：{}",
                    file.path
                );
            }
            for part in &chunk_parts {
                let _ = fs::remove_file(part);
            }
            Some(archive)
        }
    };

    if !file.is_compressed() {
        let archive_path = archive_path
            .as_ref()
            .context("缺少已下載的 sidecar 檔案。")?;
        if target.exists() {
            if target.is_dir() {
                fs::remove_dir_all(&target)?;
            } else {
                fs::remove_file(&target)?;
            }
        }
        fs::rename(archive_path, &target)
            .with_context(|| format!("無法安裝 sidecar 檔案 {}", target.display()))?;
    } else if file.compression.eq_ignore_ascii_case("zip")
        || file.compression.eq_ignore_ascii_case("zstd")
    {
        let zip = file.compression.eq_ignore_ascii_case("zip");
        let temp_target = target.with_extension("redroid-part");
        let _ = fs::remove_file(&temp_target);
        let mut unzip_progress = |event: Progress| {
            let mapped = file_base + download_size;
            report(
                progress,
                &format!("{}：{}", event.phase, file.path),
                mapped.min(total_download),
                total_download,
            );
        };
        let extracted_hash = (|| -> Result<String> {
            let phase = format!("解壓 {}", file.path);
            if let Some(parts) = &chunk_files {
                let reader = ChunkedReader::new(parts)?;
                if zip {
                    extract_zip_reader(
                        reader,
                        &format!("（{} 個 chunk）", parts.len()),
                        &file.archive_entry,
                        &temp_target,
                        file.file_size,
                        cancel,
                        &mut unzip_progress,
                        &phase,
                    )
                } else {
                    extract_zstd_reader(
                        reader,
                        &temp_target,
                        file.file_size,
                        cancel,
                        &mut unzip_progress,
                        &phase,
                    )
                }
            } else {
                let archive_path = archive_path.as_ref().context(if zip {
                    "缺少已下載的 zip sidecar。"
                } else {
                    "缺少已下載的 zstd sidecar。"
                })?;
                let reader = File::open(archive_path)?;
                if zip {
                    extract_zip_reader(
                        reader,
                        &archive_path.display().to_string(),
                        &file.archive_entry,
                        &temp_target,
                        file.file_size,
                        cancel,
                        &mut unzip_progress,
                        &phase,
                    )
                } else {
                    extract_zstd_reader(
                        reader,
                        &temp_target,
                        file.file_size,
                        cancel,
                        &mut unzip_progress,
                        &phase,
                    )
                }
            }
        })();
        let extracted_hash = match extracted_hash {
            Ok(hash) => hash,
            Err(error) => {
                let _ = fs::remove_file(&temp_target);
                return Err(error);
            }
        };
        let metadata = fs::metadata(&temp_target)
            .with_context(|| format!("找不到解壓後的 sidecar 檔案 {}", temp_target.display()))?;
        ensure!(
            file.file_size == 0 || metadata.len() == file.file_size,
            "解壓後大小不符：{}",
            file.path
        );
        if !file.extracted_sha256.trim().is_empty() {
            validate_hash(&file.extracted_sha256, "sidecar 解壓後檔案")?;
            ensure!(
                extracted_hash.eq_ignore_ascii_case(&file.extracted_sha256),
                "解壓後 SHA-256 不符：{}",
                file.path
            );
        }
        if target.exists() {
            if target.is_dir() {
                fs::remove_dir_all(&target)?;
            } else {
                fs::remove_file(&target)?;
            }
        }
        fs::rename(&temp_target, &target)
            .with_context(|| format!("無法安裝解壓後的 sidecar 檔案 {}", target.display()))?;
    } else {
        bail!("不支援的壓縮格式：{}", file.compression);
    }
    if let Some(parts) = &chunk_files {
        for part in parts {
            let _ = fs::remove_file(part);
        }
    }
    let _ = fs::remove_dir_all(&work_dir);
    *completed_download += download_size;
    report(
        progress,
        &format!("已安裝 {}", file.path),
        (*completed_download).min(total_download),
        total_download,
    );
    Ok(InstalledFile {
        path: file.path.clone(),
        size: fs::metadata(&target)?.len(),
        sha256: file.installed_sha256().to_owned(),
        modified_ns: file_mtime_ns(&target),
    })
}

pub fn install_manifest(
    manifest: &SidecarManifest,
    source: &str,
    root: &Path,
    mode: InstallMode,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
) -> Result<SidecarState> {
    install_manifest_with_state(
        manifest,
        source,
        root,
        mode,
        cancel,
        progress,
        &state_path()?,
    )
}

fn install_manifest_with_state(
    manifest: &SidecarManifest,
    source: &str,
    root: &Path,
    mode: InstallMode,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
    state_file: &Path,
) -> Result<SidecarState> {
    manifest.validate()?;
    ensure!(root.is_absolute(), "sidecar 安裝目錄需為完整路徑。");
    let total_download = manifest.download_bytes();
    let total_install = manifest.install_bytes();
    if let Some(available) = free_space(root) {
        let required = total_download.saturating_add(total_install);
        ensure!(
            available >= required,
            "磁碟空間不足：需要約 {}（下載 {} + 安裝 {}），可用 {}。",
            format_bytes(required),
            format_bytes(total_download),
            format_bytes(total_install),
            format_bytes(available)
        );
    }
    fs::create_dir_all(root)
        .with_context(|| format!("無法建立 sidecar 目錄 {}", root.display()))?;
    let previous = load_state_from(state_file).ok().filter(|state| {
        PathBuf::from(&state.root) == root
            || fs::canonicalize(&state.root).ok() == fs::canonicalize(root).ok()
    });
    let update_snapshot = previous
        .as_ref()
        .filter(|previous| {
            !previous.components.is_empty() && previous.manifest_version != manifest.version
        })
        .cloned();
    let backed_up = match &update_snapshot {
        Some(previous) => backup_previous_install(root, previous)?,
        None => false,
    };
    let base = manifest_base(source);
    let mut completed = 0u64;
    let mut state = previous.clone().unwrap_or_default();
    state.root = root.to_string_lossy().into_owned();
    state.manifest_version = manifest.version.clone();
    state.manifest_source = source.trim().to_owned();
    for component in &manifest.components {
        let previous_component = previous
            .as_ref()
            .and_then(|state| state.components.get(&component.id))
            .cloned();
        let can_skip_component = mode == InstallMode::Install
            && previous_component.as_ref().is_some_and(|entry| {
                entry.version == component.version
                    && entry.files.len() == component.files.len()
                    && component.files.iter().all(|file| {
                        entry.files.iter().any(|recorded| {
                            recorded.path == file.path
                                && recorded
                                    .sha256
                                    .eq_ignore_ascii_case(file.installed_sha256())
                                && recorded.size == expected_installed_size(file)
                        }) && safe_relative_path(&file.path)
                            .map(|relative| {
                                file_installed_matches(&root.join(relative), file, false)
                            })
                            .unwrap_or(false)
                    })
            });
        if can_skip_component {
            completed += component.download_bytes();
            report(
                progress,
                &format!("{} 已是最新版", component.id),
                completed.min(total_download),
                total_download,
            );
            state
                .components
                .insert(component.id.clone(), previous_component.unwrap());
            continue;
        }
        let mut files = Vec::with_capacity(component.files.len());
        for (index, file) in component.files.iter().enumerate() {
            let installed = install_file(
                component,
                file,
                index,
                &base,
                &manifest.mirror_bases,
                root,
                mode,
                previous_component.as_ref(),
                cancel,
                progress,
                &mut completed,
                total_download,
            )?;
            files.push(installed);
        }
        state.components.insert(
            component.id.clone(),
            InstalledComponent {
                version: component.version.clone(),
                files,
            },
        );
        save_state_to(state_file, &state)?;
    }
    if let Some(template) = &manifest.profile_template {
        let path = profile_path(root);
        let keep_existing = mode == InstallMode::Repair
            && path.is_file()
            && WhpxProfile::read(&path)
                .and_then(|profile| profile.validate(&path))
                .is_ok();
        if !keep_existing {
            if !template.gfxstream_directory.is_absolute() {
                let directory = root.join(&template.gfxstream_directory);
                if !directory.as_os_str().is_empty() {
                    fs::create_dir_all(&directory)?;
                }
            }
            if !template.angle_directory.is_absolute() {
                let directory = root.join(&template.angle_directory);
                if !directory.as_os_str().is_empty() {
                    fs::create_dir_all(&directory)?;
                }
            }
            template.write(&path)?;
            template
                .validate(&path)
                .context("sidecar manifest 的 profile_template 驗證失敗。")?;
        }
    }
    if update_snapshot.is_some() {
        state.previous = if backed_up {
            update_snapshot.map(|previous| PreviousInstall {
                manifest_version: previous.manifest_version,
                manifest_source: previous.manifest_source,
                components: previous.components,
            })
        } else {
            None
        };
    }
    save_state_to(state_file, &state)?;
    Ok(state)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_vectors() {
        assert_eq!(
            sha256_bytes(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_bytes(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }

    #[test]
    fn reads_and_seeks_across_chunk_parts() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let parts = [
            (dir.path().join("0.chunk"), b"abc".as_slice()),
            (dir.path().join("1.chunk"), b"".as_slice()),
            (dir.path().join("2.chunk"), b"defgh".as_slice()),
        ];
        let mut paths = Vec::new();
        for (path, bytes) in &parts {
            fs::write(path, bytes)?;
            paths.push(path.clone());
        }
        let mut reader = ChunkedReader::new(&paths)?;
        let mut all = Vec::new();
        reader.read_to_end(&mut all)?;
        assert_eq!(all, b"abcdefgh");

        reader.seek(SeekFrom::Start(2))?;
        let mut buffer = [0u8; 4];
        reader.read_exact(&mut buffer)?;
        assert_eq!(&buffer, b"cdef");
        reader.seek(SeekFrom::End(-3))?;
        let mut tail = Vec::new();
        reader.read_to_end(&mut tail)?;
        assert_eq!(tail, b"fgh");
        assert!(reader.seek(SeekFrom::Start(99)).is_err());
        Ok(())
    }

    #[test]
    fn waiting_chunk_reader_streams_ready_chunks_and_wakes_on_error() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let parts = vec![dir.path().join("part0"), dir.path().join("part1")];
        fs::write(&parts[0], b"abc")?;
        fs::write(&parts[1], b"defgh")?;
        let state = Arc::new(ChunkWaitState::new(2));
        let cancel = AtomicBool::new(false);
        thread::scope(|scope| {
            let handle = scope.spawn(|| -> io::Result<Vec<u8>> {
                let mut reader =
                    WaitingChunkReader::new(parts.clone(), vec![3, 5], 8, state.clone(), &cancel);
                let mut output = Vec::new();
                reader.read_to_end(&mut output)?;
                Ok(output)
            });
            thread::sleep(Duration::from_millis(20));
            state.mark_ready(0);
            thread::sleep(Duration::from_millis(20));
            state.mark_ready(1);
            let output = handle.join().expect("reader thread").expect("read output");
            assert_eq!(output, b"abcdefgh");
        });
        let state = Arc::new(ChunkWaitState::new(1));
        let blocking = vec![dir.path().join("missing")];
        thread::scope(|scope| {
            let handle = scope.spawn(|| -> String {
                let mut reader =
                    WaitingChunkReader::new(blocking.clone(), vec![4], 4, state.clone(), &cancel);
                let mut buffer = [0u8; 4];
                reader
                    .read_exact(&mut buffer)
                    .expect_err("missing chunk must fail")
                    .to_string()
            });
            thread::sleep(Duration::from_millis(20));
            state.fail("boom");
            let message = handle.join().expect("blocking reader thread");
            assert!(message.contains("boom"), "{message}");
        });
        Ok(())
    }

    #[test]
    fn installs_chunked_zip_without_intermediate_archive() -> Result<()> {
        let source_dir = tempfile::tempdir()?;
        let root_dir = tempfile::tempdir()?;
        let payload: Vec<u8> = (0..64 * 1024)
            .map(|index| ((index * 31 + 7) % 251) as u8)
            .collect();
        let zip_bytes = {
            let cursor = std::io::Cursor::new(Vec::new());
            let mut writer = zip::ZipWriter::new(cursor);
            writer.start_file(
                "disk.bin",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )?;
            writer.write_all(&payload)?;
            writer.finish()?.into_inner()
        };
        let chunk_size = 1024usize;
        let chunks = zip_bytes
            .chunks(chunk_size)
            .enumerate()
            .map(|(index, bytes)| {
                let name = format!("disk-chunk-{index}.bin");
                fs::write(source_dir.path().join(&name), bytes)?;
                Ok(SidecarChunk {
                    url: name,
                    size: bytes.len() as u64,
                    sha256: sha256_bytes(bytes),
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let manifest = SidecarManifest {
            schema: 1,
            bundle: "whpx".into(),
            version: "chunked-zip-1".into(),
            min_app_version: None,
            signature: String::new(),
            mirror_bases: Vec::new(),
            components: vec![SidecarComponent {
                id: "disk".into(),
                version: "chunked-zip-1".into(),
                description: "disk".into(),
                download_bytes: 0,
                install_bytes: 0,
                files: vec![SidecarFile {
                    path: "disk/disk.bin".into(),
                    url: String::new(),
                    size: zip_bytes.len() as u64,
                    sha256: sha256_bytes(&zip_bytes),
                    compression: "zip".into(),
                    archive_entry: "disk.bin".into(),
                    file_size: payload.len() as u64,
                    extracted_sha256: sha256_bytes(&payload),
                    chunks,
                }],
            }],
            profile_template: None,
            notes: None,
            provisioning: None,
        };
        manifest.validate()?;
        let manifest_path = source_dir.path().join("sidecars.json");
        fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest)?)?;
        let state_file = source_dir.path().join("state.json");
        let mut phases = Vec::new();
        let state = install_manifest_with_state(
            &manifest,
            manifest_path.to_string_lossy().as_ref(),
            root_dir.path(),
            InstallMode::Install,
            &AtomicBool::new(false),
            &mut |event| phases.push(event.phase),
            &state_file,
        )?;
        assert_eq!(
            state.components["disk"].files[0].sha256,
            sha256_bytes(&payload)
        );
        assert_eq!(fs::read(root_dir.path().join("disk/disk.bin"))?, payload);
        assert!(
            phases
                .iter()
                .any(|phase| phase.contains("解壓 disk/disk.bin"))
        );
        fn assert_no_temp_archive(path: &Path) -> Result<()> {
            if !path.exists() {
                return Ok(());
            }
            for entry in fs::read_dir(path)? {
                let entry = entry?;
                let file_path = entry.path();
                if file_path.is_dir() {
                    assert_no_temp_archive(&file_path)?;
                } else {
                    let name = file_path
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or("");
                    assert!(
                        !name.ends_with(".archive") && !name.ends_with(".redroid-part"),
                        "unexpected temporary archive: {}",
                        file_path.display()
                    );
                }
            }
            Ok(())
        }
        assert_no_temp_archive(root_dir.path())?;
        Ok(())
    }

    #[test]
    fn installs_chunked_and_single_file_zstd_sidecars() -> Result<()> {
        let payload = "reDroid zstd sidecar test line\n".repeat(256).into_bytes();
        let compressed = crate::clipboard::decode_base64(
            "KLUv/QRYPQEA+HJlRHJvaWQgenN0ZCBzaWRlY2FyIHRlc3QgbGluZQoBAHu76JUT5yG6Ug==",
        )?;
        for chunked in [true, false] {
            let source_dir = tempfile::tempdir()?;
            let root_dir = tempfile::tempdir()?;
            let chunks = if chunked {
                compressed
                    .chunks(16)
                    .enumerate()
                    .map(|(index, bytes)| {
                        let name = format!("disk-zstd-{index}.bin");
                        fs::write(source_dir.path().join(&name), bytes)?;
                        Ok(SidecarChunk {
                            url: name,
                            size: bytes.len() as u64,
                            sha256: sha256_bytes(bytes),
                        })
                    })
                    .collect::<Result<Vec<_>>>()?
            } else {
                fs::write(source_dir.path().join("disk.raw.zst"), &compressed)?;
                Vec::new()
            };
            let manifest = SidecarManifest {
                schema: 1,
                bundle: "whpx".into(),
                version: if chunked {
                    "zstd-chunked-1"
                } else {
                    "zstd-file-1"
                }
                .into(),
                min_app_version: None,
                signature: String::new(),
                mirror_bases: Vec::new(),
                components: vec![SidecarComponent {
                    id: "disk".into(),
                    version: "1".into(),
                    description: "disk".into(),
                    download_bytes: 0,
                    install_bytes: 0,
                    files: vec![SidecarFile {
                        path: "disk/disk.raw".into(),
                        url: if chunked {
                            String::new()
                        } else {
                            "disk.raw.zst".into()
                        },
                        size: compressed.len() as u64,
                        sha256: sha256_bytes(&compressed),
                        compression: "zstd".into(),
                        archive_entry: String::new(),
                        file_size: payload.len() as u64,
                        extracted_sha256: sha256_bytes(&payload),
                        chunks,
                    }],
                }],
                profile_template: None,
                notes: None,
                provisioning: None,
            };
            manifest.validate()?;
            let manifest_path = source_dir.path().join("sidecars.json");
            fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest)?)?;
            let state_file = source_dir.path().join("state.json");
            let mut phases = Vec::new();
            let state = install_manifest_with_state(
                &manifest,
                manifest_path.to_string_lossy().as_ref(),
                root_dir.path(),
                InstallMode::Install,
                &AtomicBool::new(false),
                &mut |event| phases.push(event.phase),
                &state_file,
            )?;
            assert_eq!(
                state.components["disk"].files[0].sha256,
                sha256_bytes(&payload)
            );
            assert_eq!(fs::read(root_dir.path().join("disk/disk.raw"))?, payload);
            assert!(
                phases
                    .iter()
                    .any(|phase| phase.contains("解壓 disk/disk.raw")),
                "{phases:?}"
            );
            assert!(!root_dir.path().join("disk/disk.redroid-part").exists());
        }
        Ok(())
    }

    #[test]
    fn rejects_unsafe_manifest_paths() {
        let manifest = SidecarManifest {
            schema: 1,
            bundle: "whpx".into(),
            version: "1".into(),
            min_app_version: None,
            signature: String::new(),
            mirror_bases: Vec::new(),
            components: vec![SidecarComponent {
                id: "runtime".into(),
                version: "1".into(),
                description: String::new(),
                download_bytes: 0,
                install_bytes: 0,
                files: vec![SidecarFile {
                    path: "../escape".into(),
                    url: "file:///tmp/a".into(),
                    size: 1,
                    sha256: "00".repeat(32),
                    compression: String::new(),
                    archive_entry: String::new(),
                    file_size: 0,
                    extracted_sha256: String::new(),
                    chunks: Vec::new(),
                }],
            }],
            profile_template: None,
            notes: None,
            provisioning: None,
        };
        assert!(manifest.validate().is_err());
    }

    #[test]
    fn installs_local_manifest_chunks_zip_and_profile() -> Result<()> {
        let source_dir = tempfile::tempdir()?;
        let root_dir = tempfile::tempdir()?;
        let runtime = b"runtime-data";
        let chunked = b"0123456789abcdef";
        let (zip_bytes, _) = {
            let cursor = std::io::Cursor::new(Vec::new());
            let mut writer = zip::ZipWriter::new(cursor);
            writer.start_file(
                "z.txt",
                zip::write::SimpleFileOptions::default()
                    .compression_method(zip::CompressionMethod::Deflated),
            )?;
            writer.write_all(b"zipped-content")?;
            let cursor = writer.finish()?;
            (cursor.into_inner(), ())
        };
        fs::write(source_dir.path().join("runtime.bin"), runtime)?;
        fs::write(source_dir.path().join("chunk-0.bin"), &chunked[..8])?;
        fs::write(source_dir.path().join("chunk-1.bin"), &chunked[8..])?;
        fs::write(source_dir.path().join("z.zip"), &zip_bytes)?;
        let manifest = SidecarManifest {
            schema: 1,
            bundle: "whpx".into(),
            version: "test-1".into(),
            min_app_version: None,
            signature: String::new(),
            mirror_bases: Vec::new(),
            components: vec![SidecarComponent {
                id: "runtime".into(),
                version: "test-1".into(),
                description: "runtime".into(),
                download_bytes: 0,
                install_bytes: 0,
                files: vec![
                    SidecarFile {
                        path: "runtime.bin".into(),
                        url: "runtime.bin".into(),
                        size: runtime.len() as u64,
                        sha256: sha256_bytes(runtime),
                        compression: String::new(),
                        archive_entry: String::new(),
                        file_size: 0,
                        extracted_sha256: String::new(),
                        chunks: Vec::new(),
                    },
                    SidecarFile {
                        path: "nested/chunked.bin".into(),
                        url: String::new(),
                        size: chunked.len() as u64,
                        sha256: sha256_bytes(chunked),
                        compression: String::new(),
                        archive_entry: String::new(),
                        file_size: 0,
                        extracted_sha256: String::new(),
                        chunks: vec![
                            SidecarChunk {
                                url: "chunk-0.bin".into(),
                                size: 8,
                                sha256: sha256_bytes(&chunked[..8]),
                            },
                            SidecarChunk {
                                url: "chunk-1.bin".into(),
                                size: 8,
                                sha256: sha256_bytes(&chunked[8..]),
                            },
                        ],
                    },
                    SidecarFile {
                        path: "nested/from-zip.txt".into(),
                        url: "z.zip".into(),
                        size: zip_bytes.len() as u64,
                        sha256: sha256_bytes(&zip_bytes),
                        compression: "zip".into(),
                        archive_entry: "z.txt".into(),
                        file_size: 14,
                        extracted_sha256: sha256_bytes(b"zipped-content"),
                        chunks: Vec::new(),
                    },
                ],
            }],
            profile_template: Some(WhpxProfile {
                crosvm: "runtime.bin".into(),
                gfxstream_directory: "host".into(),
                angle_directory: "angle".into(),
                disk: "nested/chunked.bin".into(),
                kernel: "nested/from-zip.txt".into(),
                initrd: "runtime.bin".into(),
                root_partition_id: "test-id".into(),
                guest_parameters: String::new(),
                ssh_user: "redroid".into(),
                ssh_identity: "runtime.bin".into(),
                ssh_known_hosts: "runtime.bin".into(),
                ssh_host_key_alias: String::new(),
                guest_vendor_directory: "/opt/gfxstream-vendor".into(),
                guest_container: "redroid".into(),
            }),
            notes: None,
            provisioning: None,
        };
        manifest.validate()?;
        let manifest_path = source_dir.path().join("sidecars.json");
        fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest)?)?;
        let state_file = source_dir.path().join("state.json");
        let (loaded, _) = load_manifest_with_key(
            manifest_path.to_string_lossy().as_ref(),
            None,
            &AtomicBool::new(false),
            &mut |_| {},
        )?;
        let state = install_manifest_with_state(
            &loaded,
            manifest_path.to_string_lossy().as_ref(),
            root_dir.path(),
            InstallMode::Install,
            &AtomicBool::new(false),
            &mut |_| {},
            &state_file,
        )?;
        assert_eq!(state.manifest_version, "test-1");
        assert_eq!(fs::read(root_dir.path().join("runtime.bin"))?, runtime);
        assert_eq!(
            fs::read(root_dir.path().join("nested/chunked.bin"))?,
            chunked
        );
        assert_eq!(
            fs::read(root_dir.path().join("nested/from-zip.txt"))?,
            b"zipped-content"
        );
        let profile_path = profile_path(root_dir.path());
        assert!(profile_path.is_file());
        let profile = WhpxProfile::read(&profile_path)?;
        assert_eq!(profile.crosvm, PathBuf::from("runtime.bin"));
        assert_eq!(profile.guest_container, "redroid");
        profile.validate(&profile_path)?;
        let statuses = inspect(&loaded, root_dir.path(), &state);
        assert!(statuses.iter().all(|status| status.up_to_date));

        std::thread::sleep(Duration::from_millis(20));
        fs::write(root_dir.path().join("runtime.bin"), b"runtime-datX")?;
        let modified = inspect(&loaded, root_dir.path(), &state);
        assert!(!modified[0].up_to_date);
        assert!(modified[0].status.contains("驗證"));
        let mut custom_profile = WhpxProfile::read(&profile_path)?;
        custom_profile.guest_container = "custom-container".into();
        custom_profile.write(&profile_path)?;
        let repaired = install_manifest_with_state(
            &loaded,
            manifest_path.to_string_lossy().as_ref(),
            root_dir.path(),
            InstallMode::Repair,
            &AtomicBool::new(false),
            &mut |_| {},
            &state_file,
        )?;
        assert_eq!(repaired.manifest_version, "test-1");
        assert_eq!(fs::read(root_dir.path().join("runtime.bin"))?, runtime);
        assert_eq!(
            WhpxProfile::read(&profile_path)?.guest_container,
            "custom-container"
        );
        assert!(
            inspect(&loaded, root_dir.path(), &repaired)
                .iter()
                .all(|status| status.up_to_date)
        );
        Ok(())
    }

    #[test]
    fn downloads_from_mirror_and_parallel_chunks() -> Result<()> {
        let source_dir = tempfile::tempdir()?;
        let mirror_dir = tempfile::tempdir()?;
        let root_dir = tempfile::tempdir()?;
        let single = b"mirror-runtime-data";
        let chunked: Vec<u8> = (0..6 * 4096)
            .map(|index| ((index * 37 + 11) % 251) as u8)
            .collect();
        let chunks: Vec<&[u8]> = chunked.chunks(4096).collect();
        fs::write(mirror_dir.path().join("single.bin"), single)?;
        for (index, chunk) in chunks.iter().enumerate() {
            fs::write(mirror_dir.path().join(format!("chunk-{index}.bin")), chunk)?;
        }
        let manifest = SidecarManifest {
            schema: 1,
            bundle: "whpx".into(),
            version: "mirror-1".into(),
            min_app_version: None,
            signature: String::new(),
            mirror_bases: vec![mirror_dir.path().to_string_lossy().into_owned()],
            components: vec![SidecarComponent {
                id: "runtime".into(),
                version: "mirror-1".into(),
                description: String::new(),
                download_bytes: 0,
                install_bytes: 0,
                files: vec![
                    SidecarFile {
                        path: "runtime/single.bin".into(),
                        url: "single.bin".into(),
                        size: single.len() as u64,
                        sha256: sha256_bytes(single),
                        compression: String::new(),
                        archive_entry: String::new(),
                        file_size: 0,
                        extracted_sha256: String::new(),
                        chunks: Vec::new(),
                    },
                    SidecarFile {
                        path: "runtime/chunked.bin".into(),
                        url: String::new(),
                        size: chunked.len() as u64,
                        sha256: sha256_bytes(&chunked),
                        compression: String::new(),
                        archive_entry: String::new(),
                        file_size: 0,
                        extracted_sha256: String::new(),
                        chunks: chunks
                            .iter()
                            .enumerate()
                            .map(|(index, chunk)| SidecarChunk {
                                url: format!("chunk-{index}.bin"),
                                size: chunk.len() as u64,
                                sha256: sha256_bytes(chunk),
                            })
                            .collect(),
                    },
                ],
            }],
            profile_template: None,
            notes: Some("mirror test".into()),
            provisioning: None,
        };
        manifest.validate()?;
        let manifest_path = source_dir.path().join("sidecars.json");
        fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest)?)?;
        let state_file = source_dir.path().join("state.json");
        let (loaded, _) = load_manifest_with_key(
            manifest_path.to_string_lossy().as_ref(),
            None,
            &AtomicBool::new(false),
            &mut |_| {},
        )?;
        let state = install_manifest_with_state(
            &loaded,
            manifest_path.to_string_lossy().as_ref(),
            root_dir.path(),
            InstallMode::Install,
            &AtomicBool::new(false),
            &mut |_| {},
            &state_file,
        )?;
        assert_eq!(
            fs::read(root_dir.path().join("runtime/single.bin"))?,
            single
        );
        assert_eq!(
            fs::read(root_dir.path().join("runtime/chunked.bin"))?,
            chunked
        );
        assert!(
            inspect(&loaded, root_dir.path(), &state)
                .iter()
                .all(|status| status.up_to_date)
        );
        Ok(())
    }

    #[test]
    fn imports_existing_profile_directory() -> Result<()> {
        let dir = tempfile::tempdir()?;
        for name in ["crosvm.exe", "disk.raw", "kernel", "initrd", "key"] {
            fs::write(dir.path().join(name), b"x")?;
        }
        fs::create_dir_all(dir.path().join("host"))?;
        fs::create_dir_all(dir.path().join("angle"))?;
        let profile = WhpxProfile {
            crosvm: "crosvm.exe".into(),
            gfxstream_directory: "host".into(),
            angle_directory: "angle".into(),
            disk: "disk.raw".into(),
            kernel: "kernel".into(),
            initrd: "initrd".into(),
            root_partition_id: "id".into(),
            guest_parameters: String::new(),
            ssh_user: "redroid".into(),
            ssh_identity: "key".into(),
            ssh_known_hosts: "known_hosts".into(),
            ssh_host_key_alias: String::new(),
            guest_vendor_directory: String::new(),
            guest_container: String::new(),
        };
        profile.write(&dir.path().join("profile.json"))?;
        let imported = import_existing_with_state(dir.path(), &dir.path().join("state.json"))?;
        assert_eq!(imported, dir.path().join("profile.json"));
        Ok(())
    }

    #[test]
    fn updates_manifest_and_rolls_back_previous_version() -> Result<()> {
        let source_dir = tempfile::tempdir()?;
        let root_dir = tempfile::tempdir()?;
        let state_file = source_dir.path().join("state.json");
        let manifest_path = source_dir.path().join("sidecars.json");
        let file_entry = |name: &str, bytes: &[u8]| SidecarFile {
            path: name.into(),
            url: name.into(),
            size: bytes.len() as u64,
            sha256: sha256_bytes(bytes),
            compression: String::new(),
            archive_entry: String::new(),
            file_size: 0,
            extracted_sha256: String::new(),
            chunks: Vec::new(),
        };
        let manifest = |version: &str, files: Vec<SidecarFile>| SidecarManifest {
            schema: 1,
            bundle: "whpx".into(),
            version: version.into(),
            min_app_version: None,
            signature: String::new(),
            mirror_bases: Vec::new(),
            components: vec![SidecarComponent {
                id: "runtime".into(),
                version: version.into(),
                description: String::new(),
                download_bytes: 0,
                install_bytes: 0,
                files,
            }],
            profile_template: None,
            notes: None,
            provisioning: None,
        };
        let v1_runtime = b"v1-runtime";
        let v1_legacy = b"v1-legacy";
        fs::write(source_dir.path().join("runtime.bin"), v1_runtime)?;
        fs::write(source_dir.path().join("legacy.bin"), v1_legacy)?;
        let manifest_v1 = manifest(
            "v1",
            vec![
                file_entry("runtime.bin", v1_runtime),
                file_entry("legacy.bin", v1_legacy),
            ],
        );
        let state_v1 = install_manifest_with_state(
            &manifest_v1,
            manifest_path.to_string_lossy().as_ref(),
            root_dir.path(),
            InstallMode::Install,
            &AtomicBool::new(false),
            &mut |_| {},
            &state_file,
        )?;
        assert_eq!(state_v1.manifest_version, "v1");
        assert!(state_v1.previous.is_none());

        let v2_runtime = b"v2-runtime";
        let v2_added = b"v2-added";
        fs::write(source_dir.path().join("runtime.bin"), v2_runtime)?;
        fs::write(source_dir.path().join("added.bin"), v2_added)?;
        let manifest_v2 = manifest(
            "v2",
            vec![
                file_entry("runtime.bin", v2_runtime),
                file_entry("added.bin", v2_added),
            ],
        );
        let diff = version_diff_summary(&manifest_v2, &state_v1).context("version diff")?;
        assert!(diff.contains("新增 1"), "{diff}");
        assert!(diff.contains("變更 1"), "{diff}");
        assert!(diff.contains("移除 1"), "{diff}");
        let state_v2 = install_manifest_with_state(
            &manifest_v2,
            manifest_path.to_string_lossy().as_ref(),
            root_dir.path(),
            InstallMode::Install,
            &AtomicBool::new(false),
            &mut |_| {},
            &state_file,
        )?;
        assert_eq!(state_v2.manifest_version, "v2");
        assert_eq!(
            state_v2
                .previous
                .as_ref()
                .map(|previous| previous.manifest_version.as_str()),
            Some("v1")
        );
        assert_eq!(fs::read(root_dir.path().join("runtime.bin"))?, v2_runtime);
        assert!(root_dir.path().join("added.bin").is_file());
        assert_eq!(
            fs::read(root_dir.path().join(".previous/runtime.bin"))?,
            v1_runtime
        );

        let rolled_back = rollback_previous_with_state(&state_file)?;
        assert_eq!(rolled_back.manifest_version, "v1");
        assert!(rolled_back.previous.is_none());
        assert_eq!(fs::read(root_dir.path().join("runtime.bin"))?, v1_runtime);
        assert_eq!(fs::read(root_dir.path().join("legacy.bin"))?, v1_legacy);
        assert!(!root_dir.path().join("added.bin").exists());
        assert!(!root_dir.path().join(".previous").exists());
        Ok(())
    }

    #[test]
    fn verifies_ed25519_manifest_signatures() -> Result<()> {
        let (private, public) = generate_sidecar_keypair()?;
        assert_eq!(public_key_for_private(&private)?, public);
        let (other_private, other_public) = generate_sidecar_keypair()?;
        assert_ne!(private, other_private);
        assert_ne!(public, other_public);
        let mut manifest = SidecarManifest {
            schema: 1,
            bundle: "whpx".into(),
            version: "signed-1".into(),
            min_app_version: None,
            signature: String::new(),
            mirror_bases: Vec::new(),
            components: vec![SidecarComponent {
                id: "runtime".into(),
                version: "signed-1".into(),
                description: String::new(),
                download_bytes: 0,
                install_bytes: 0,
                files: vec![SidecarFile {
                    path: "a.bin".into(),
                    url: "a.bin".into(),
                    size: 1,
                    sha256: sha256_bytes(b"x"),
                    compression: String::new(),
                    archive_entry: String::new(),
                    file_size: 0,
                    extracted_sha256: String::new(),
                    chunks: Vec::new(),
                }],
            }],
            profile_template: None,
            notes: Some("signed test".into()),
            provisioning: None,
        };
        manifest.validate()?;
        let source_dir = tempfile::tempdir()?;
        fs::write(source_dir.path().join("a.bin"), b"x")?;
        let manifest_path = source_dir.path().join("sidecars.json");
        fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest)?)?;
        let rejected = load_manifest_with_key(
            manifest_path.to_string_lossy().as_ref(),
            Some(&public),
            &AtomicBool::new(false),
            &mut |_| {},
        )
        .unwrap_err();
        assert!(format!("{rejected:#}").contains("簽章"));
        assert!(verify_manifest_signature(&manifest, &public).is_err());

        let signed_public = sign_manifest(&mut manifest, &private)?;
        assert_eq!(signed_public, public);
        assert_eq!(manifest.signature.len(), 128);
        manifest.validate()?;
        assert!(verify_manifest_signature(&manifest, &public).is_ok());
        assert!(verify_manifest_signature(&manifest, &other_public).is_err());
        fs::write(&manifest_path, serde_json::to_vec_pretty(&manifest)?)?;
        let (loaded, _) = load_manifest_with_key(
            manifest_path.to_string_lossy().as_ref(),
            Some(&public),
            &AtomicBool::new(false),
            &mut |_| {},
        )?;
        assert_eq!(loaded.signature, manifest.signature);
        assert!(signature_summary(&loaded).contains("Ed25519"));

        let mut tampered = manifest.clone();
        tampered.version = "signed-2".into();
        assert!(verify_manifest_signature(&tampered, &public).is_err());
        let mut malformed = manifest.clone();
        malformed.signature = "00".repeat(64);
        assert!(verify_manifest_signature(&malformed, &public).is_err());
        malformed.signature = "not-hex".into();
        assert!(malformed.validate().is_err());
        Ok(())
    }

    #[test]
    fn formats_sizes() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KiB");
    }
}

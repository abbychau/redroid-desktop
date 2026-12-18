use crate::backend::{Config, WhpxProfile};
use crate::payload;
use anyhow::{Context, Result};
use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const LOG_TAIL_LIMIT: u64 = 512 * 1024;
const STATE_TEXT_LIMIT: usize = 64 * 1024;
const STAGE_SCAN_LIMIT: usize = 64 * 1024 * 1024;

pub struct StateInfo<'a> {
    pub vm: &'a str,
    pub viewing: bool,
    pub phase: Option<&'a str>,
    pub detail: Option<&'a str>,
}

pub struct Bundle {
    pub path: PathBuf,
    pub files: usize,
    pub source_bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StageLevel {
    Ok,
    Warn,
    Fail,
    Pending,
}

impl StageLevel {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Ok => "通過",
            Self::Warn => "注意",
            Self::Fail => "失敗",
            Self::Pending => "未取得",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageDiagnosis {
    pub stage: &'static str,
    pub level: StageLevel,
    pub detail: String,
}

pub fn base_dir() -> Result<PathBuf> {
    let local_app_data = env::var_os("LOCALAPPDATA").context("找不到 LOCALAPPDATA。")?;
    Ok(PathBuf::from(local_app_data)
        .join("reDroid Desktop")
        .join("diagnostics"))
}

pub fn create_bundle(config: &Config, repo: &Path, state: &StateInfo<'_>) -> Result<Bundle> {
    let base = base_dir()?;
    let profile_path = PathBuf::from(&config.gfxstream_profile);
    let settings_path = crate::backend::config_path().ok();
    let log_dir = log_directory(&profile_path);
    write_bundle(
        &base,
        config,
        repo,
        state,
        &profile_path,
        log_dir.as_deref(),
        settings_path.as_deref(),
    )
}

pub fn boot_stage_report(config: &Config) -> String {
    let profile_path = PathBuf::from(&config.gfxstream_profile);
    let log_dir = log_directory(&profile_path);
    let state = StateInfo {
        vm: "",
        viewing: false,
        phase: None,
        detail: None,
    };
    let logs = collect_logs(log_dir.as_deref());
    diagnose_boot_stages(&logs, &state)
        .into_iter()
        .map(|stage| {
            format!(
                "[{}] {}：{}",
                stage.level.label(),
                stage.stage,
                stage.detail
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn log_directory(profile_path: &Path) -> Option<PathBuf> {
    if profile_path.as_os_str().is_empty() {
        return None;
    }
    let profile = WhpxProfile::read(profile_path).ok()?;
    let directory = profile_path.parent()?;
    let disk = if profile.disk.is_absolute() {
        profile.disk
    } else {
        directory.join(profile.disk)
    };
    Some(disk.with_extension("gfxstream-logs"))
}

#[derive(Clone)]
struct LogSnapshot {
    path: PathBuf,
    name: String,
    original_len: u64,
    truncated: bool,
    data: Vec<u8>,
}

fn collect_logs(log_dir: Option<&Path>) -> BTreeMap<String, LogSnapshot> {
    let mut logs = BTreeMap::new();
    let Some(log_dir) = log_dir else {
        return logs;
    };
    let Ok(entries) = fs::read_dir(log_dir) else {
        return logs;
    };
    let mut paths = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .filter(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "log" | "json"))
        })
        .collect::<Vec<_>>();
    paths.sort();
    for path in paths.into_iter().take(64) {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Ok(mut file) = File::open(&path) else {
            continue;
        };
        let Ok(metadata) = file.metadata() else {
            continue;
        };
        let original_len = metadata.len();
        let limit = if name.eq_ignore_ascii_case("serial.log") {
            LOG_TAIL_LIMIT
        } else {
            256 * 1024
        };
        let start = original_len.saturating_sub(limit);
        if file.seek(SeekFrom::Start(start)).is_err() {
            continue;
        }
        let mut data = Vec::new();
        if file.take(limit).read_to_end(&mut data).is_err() {
            continue;
        }
        logs.insert(
            name.to_owned(),
            LogSnapshot {
                path: path.clone(),
                name: name.to_owned(),
                original_len,
                truncated: original_len > limit,
                data,
            },
        );
    }
    logs
}

fn scan_text(logs: &BTreeMap<String, LogSnapshot>, name: &str) -> String {
    let Some(log) = logs.get(name) else {
        return String::new();
    };
    let mut bytes = Vec::new();
    if let Ok(mut file) = File::open(&log.path) {
        let len = file.metadata().map(|meta| meta.len()).unwrap_or(0);
        let start = len.saturating_sub(STAGE_SCAN_LIMIT as u64);
        if file.seek(SeekFrom::Start(start)).is_ok()
            && file
                .take(STAGE_SCAN_LIMIT as u64)
                .read_to_end(&mut bytes)
                .is_err()
        {
            bytes.clear();
        }
    }
    if bytes.is_empty() {
        bytes = log.data.clone();
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if name.eq_ignore_ascii_case("serial.log") {
        latest_serial_boot(&text).to_owned()
    } else {
        text
    }
}

fn latest_serial_boot(text: &str) -> &str {
    match text.rfind("Linux version") {
        Some(index) => &text[index..],
        None => text,
    }
}

fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| {
        haystack
            .to_ascii_lowercase()
            .contains(&needle.to_ascii_lowercase())
    })
}

fn first_line_with<'a>(text: &'a str, needles: &[&str]) -> Option<&'a str> {
    text.lines().find(|line| contains_any(line, needles))
}

fn state_debug_text(state: &StateInfo<'_>) -> String {
    format!(
        "vm={} viewing={} phase={} detail={}",
        state.vm,
        state.viewing,
        state.phase.unwrap_or(""),
        state.detail.unwrap_or("")
    )
}

fn diagnose_boot_stages(
    logs: &BTreeMap<String, LogSnapshot>,
    state: &StateInfo<'_>,
) -> Vec<StageDiagnosis> {
    let launch = logs
        .get("launch.log")
        .map(|log| String::from_utf8_lossy(&log.data).into_owned())
        .unwrap_or_default();
    let main_syslog = scan_text(logs, "main_syslog.log");
    let main_stdout = scan_text(logs, "main_stdout.log");
    let broker = scan_text(logs, "broker_syslog.log");
    let serial = scan_text(logs, "serial.log");
    let state_text = state_debug_text(state);

    let mut stages = Vec::new();

    let crosvm_exited = first_line_with(&launch, &["crosvm exited with code"]);
    let crosvm_started =
        contains_any(&launch, &["Started "]) || contains_any(&main_syslog, &["Creating Whpx"]);
    if let Some(line) = crosvm_exited {
        stages.push(StageDiagnosis {
            stage: "crosvm 啟動",
            level: StageLevel::Fail,
            detail: format!("launch.log 顯示 crosvm 結束：{}", line.trim()),
        });
    } else if crosvm_started {
        stages.push(StageDiagnosis {
            stage: "crosvm 啟動",
            level: StageLevel::Ok,
            detail: "launch.log／main_syslog.log 有 crosvm 啟動紀錄。".into(),
        });
    } else {
        stages.push(StageDiagnosis {
            stage: "crosvm 啟動",
            level: StageLevel::Pending,
            detail: "找不到 launch.log 的啟動紀錄或 main_syslog.log 的 Creating Whpx。".into(),
        });
    }

    let ssh_up = contains_any(&serial, &["Started ssh.service"]);
    let ssh_error = contains_any(&state_text, &[" SSH ", "SSH ", "SSH。", "SSH 尚未"]);
    if ssh_error {
        stages.push(StageDiagnosis {
            stage: "SSH",
            level: StageLevel::Fail,
            detail: "App 狀態訊息含 SSH 錯誤；請檢查 guest 網路設定與 sshd。".into(),
        });
    } else if ssh_up {
        stages.push(StageDiagnosis {
            stage: "SSH",
            level: StageLevel::Ok,
            detail: "guest serial log 顯示 ssh.service 已啟動。".into(),
        });
    } else {
        stages.push(StageDiagnosis {
            stage: "SSH",
            level: StageLevel::Pending,
            detail: "serial.log 尚未看到 ssh.service 啟動。".into(),
        });
    }

    let adbd_started = contains_any(
        &serial,
        &[
            "starting service 'adbd'",
            "started service 'adbd'",
            "Started ssh.service",
        ],
    );
    let adb_error = contains_any(&state_text, &["ADB ", "ADB。", "ADB ", "device offline"]);
    if adb_error && !contains_any(&serial, &["sys.boot_completed=1)"]) {
        stages.push(StageDiagnosis {
            stage: "ADB",
            level: StageLevel::Warn,
            detail: "App 狀態訊息含 ADB 錯誤；guest 可能尚未完成開機或 adbd 尚未就緒。".into(),
        });
    } else if adbd_started {
        stages.push(StageDiagnosis {
            stage: "ADB",
            level: StageLevel::Ok,
            detail: "guest serial log 有 adbd／轉送相關啟動紀錄。".into(),
        });
    } else {
        stages.push(StageDiagnosis {
            stage: "ADB",
            level: StageLevel::Pending,
            detail: "serial.log 尚未看到 adbd 啟動紀錄。".into(),
        });
    }

    let gfxstream_seen = contains_any(&serial, &["Virtio-GPU GFXStream", "gfxstream reDroid"])
        || contains_any(&main_stdout, &["Gfxstream"])
        || contains_any(&main_syslog, &["Guest display size"]);
    let gfxstream_error = contains_any(
        &state_text,
        &[
            "gfxstream",
            "Vulkan",
            "renderer",
            "gfxstream_backend",
            "VkInstance",
        ],
    ) || contains_any(&broker, &["gfxstream_backend"]);
    if gfxstream_error && !gfxstream_seen {
        stages.push(StageDiagnosis {
            stage: "gfxstream",
            level: StageLevel::Fail,
            detail: "狀態訊息或 broker log 含 gfxstream 錯誤，且 log 尚未看到 Vulkan 裝置。".into(),
        });
    } else if gfxstream_seen {
        stages.push(StageDiagnosis {
            stage: "gfxstream",
            level: StageLevel::Ok,
            detail: "log 已看到 gfxstream／GFXStream Vulkan 初始化紀錄。".into(),
        });
    } else {
        stages.push(StageDiagnosis {
            stage: "gfxstream",
            level: StageLevel::Pending,
            detail: "尚未看到 GFXStream Vulkan 裝置或 gfxstream 初始化紀錄。".into(),
        });
    }

    let docker_seen = contains_any(&serial, &["probe-android.sh", "redroid-gfxstream"]);
    if docker_seen {
        stages.push(StageDiagnosis {
            stage: "Docker／reDroid",
            level: StageLevel::Ok,
            detail: "serial.log 有 reDroid 容器／probe 啟動紀錄。".into(),
        });
    } else {
        stages.push(StageDiagnosis {
            stage: "Docker／reDroid",
            level: StageLevel::Pending,
            detail: "serial.log 尚未看到 reDroid Docker 容器啟動。".into(),
        });
    }

    let booted = contains_any(&serial, &["sys.boot_completed=1"]);
    let surfaceflinger = contains_any(&serial, &["SurfaceFlinger"]);
    if booted {
        stages.push(StageDiagnosis {
            stage: "SurfaceFlinger／Android 開機",
            level: StageLevel::Ok,
            detail: if surfaceflinger {
                "serial.log 顯示 SurfaceFlinger 已啟動且 sys.boot_completed=1。".into()
            } else {
                "serial.log 顯示 sys.boot_completed=1。".into()
            },
        });
    } else {
        stages.push(StageDiagnosis {
            stage: "SurfaceFlinger／Android 開機",
            level: StageLevel::Pending,
            detail: "serial.log 最新一次開機尚未看到 sys.boot_completed=1。".into(),
        });
    }

    stages
}

fn add_zip_entry(writer: &mut ZipWriter<File>, name: &str, bytes: &[u8]) -> Result<()> {
    let options = SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .unix_permissions(0o644);
    writer
        .start_file(name, options)
        .with_context(|| format!("無法建立診斷包項目 {name}"))?;
    writer
        .write_all(bytes)
        .with_context(|| format!("無法寫入診斷包項目 {name}"))?;
    Ok(())
}

fn trim_detail(text: &str) -> String {
    if text.len() > STATE_TEXT_LIMIT {
        let start = text.len().saturating_sub(STATE_TEXT_LIMIT);
        let mut start = start;
        while start < text.len() && !text.is_char_boundary(start) {
            start += 1;
        }
        format!("…（前段已截斷）…\n{}", &text[start..])
    } else {
        text.to_owned()
    }
}

fn write_bundle(
    base: &Path,
    config: &Config,
    repo: &Path,
    state: &StateInfo<'_>,
    profile_path: &Path,
    log_dir: Option<&Path>,
    settings_path: Option<&Path>,
) -> Result<Bundle> {
    fs::create_dir_all(base).with_context(|| format!("無法建立診斷包目錄 {}", base.display()))?;
    let epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let mut path = base.join(format!("redroid-diagnostics-{epoch}.zip"));
    let mut suffix = 1u32;
    while path.exists() {
        path = base.join(format!("redroid-diagnostics-{epoch}-{suffix}.zip"));
        suffix += 1;
    }

    let logs = collect_logs(log_dir);
    let stages = diagnose_boot_stages(&logs, state);
    let mut summary = String::new();
    summary.push_str("reDroid Desktop 診斷包\n");
    summary.push_str("======================\n\n");
    summary.push_str(&format!("App 版本：{}\n", env!("CARGO_PKG_VERSION")));
    summary.push_str(&format!("內嵌執行期資源版本：{}\n", payload::VERSION));
    summary.push_str(&format!("Repo／執行目錄：{}\n", repo.display()));
    summary.push_str(&format!("設定檔：{}\n", config.gfxstream_profile));
    if let Some(settings) = settings_path {
        summary.push_str(&format!("settings.json：{}\n", settings.display()));
    }
    let profile_label = if profile_path.as_os_str().is_empty() {
        "（未設定）".to_owned()
    } else {
        profile_path.to_string_lossy().into_owned()
    };
    summary.push_str(&format!("WHPX profile：{profile_label}\n"));
    if let Some(log_dir) = log_dir {
        summary.push_str(&format!("記錄目錄：{}\n", log_dir.display()));
    }
    summary.push_str("\n狀態\n----\n");
    summary.push_str(&format!("VM：{}\n", state.vm));
    summary.push_str(&format!("預覽開啟：{}\n", state.viewing));
    summary.push_str(&format!("目前階段：{}\n", state.phase.unwrap_or("（無）")));
    if let Some(detail) = state.detail.filter(|detail| !detail.trim().is_empty()) {
        summary.push_str("詳細訊息／錯誤：\n");
        for line in trim_detail(detail).lines() {
            summary.push_str("  ");
            summary.push_str(line);
            summary.push('\n');
        }
    } else {
        summary.push_str("詳細訊息／錯誤：（無）\n");
    }
    summary.push_str("\n開機階段診斷（依現有記錄推測）\n--------------------------------\n");
    for stage in &stages {
        summary.push_str(&format!(
            "[{}] {}：{}\n",
            stage.level.label(),
            stage.stage,
            stage.detail
        ));
    }
    summary.push_str("\n收錄檔案\n--------\n");
    summary.push_str("- summary.txt\n");
    summary.push_str("- settings.json（若存在；僅設定，不含 SSH 私鑰內容）\n");
    summary.push_str("- profile.json（若存在；僅 profile，不含 SSH 私鑰內容）\n");
    let mut log_notes = Vec::new();
    if let Some(log_dir) = log_dir {
        if let Ok(entries) = fs::read_dir(log_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                if let Some(log) = logs.get(name) {
                    summary.push_str(&format!(
                        "- logs/{}（原始 {} 位元組{}）\n",
                        log.name,
                        log.original_len,
                        if log.truncated {
                            format!("，僅收錄最後 {} 位元組", log.data.len())
                        } else {
                            String::new()
                        }
                    ));
                    if log.truncated {
                        log_notes.push(format!(
                            "{}：原始 {} 位元組，僅收錄最後 {} 位元組。",
                            log.name,
                            log.original_len,
                            log.data.len()
                        ));
                    }
                }
            }
        }
    }
    summary.push_str(
        "\n隱私提醒：此診斷包只儲存在本機，不會自動上傳。內容可能包含本機路徑與使用者名稱；請確認內容後再手動分享。\n",
    );

    let file = File::create(&path).with_context(|| format!("無法建立診斷包 {}", path.display()))?;
    let mut writer = ZipWriter::new(file);
    let mut files = 0usize;
    let mut source_bytes = 0u64;

    add_zip_entry(&mut writer, "summary.txt", summary.as_bytes())?;
    files += 1;

    if let Some(settings) = settings_path
        && let Ok(bytes) = fs::read(settings)
    {
        add_zip_entry(&mut writer, "settings.json", &bytes)?;
        files += 1;
        source_bytes += bytes.len() as u64;
    } else {
        let bytes = serde_json::to_vec_pretty(config)?;
        add_zip_entry(&mut writer, "settings.json", &bytes)?;
        files += 1;
        source_bytes += bytes.len() as u64;
    }
    if !profile_path.as_os_str().is_empty()
        && let Ok(bytes) = fs::read(profile_path)
    {
        add_zip_entry(&mut writer, "profile.json", &bytes)?;
        files += 1;
        source_bytes += bytes.len() as u64;
    }
    if !log_notes.is_empty() {
        add_zip_entry(
            &mut writer,
            "logs/README.txt",
            log_notes.join("\n").as_bytes(),
        )?;
        files += 1;
    }
    for log in logs.values() {
        add_zip_entry(&mut writer, &format!("logs/{}", log.name), &log.data)?;
        files += 1;
        source_bytes += log.original_len;
    }
    writer.finish().context("無法完成診斷包 ZIP")?;
    let source_bytes = source_bytes.max(fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0));
    Ok(Bundle {
        path,
        files,
        source_bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Config;
    use zip::ZipArchive;

    fn write_log(path: &Path, content: &str) -> Result<()> {
        fs::create_dir_all(path.parent().unwrap())?;
        fs::write(path, content)?;
        Ok(())
    }

    #[test]
    fn creates_bundle_with_redacted_structure_and_truncated_log_tail() -> Result<()> {
        let root = tempfile::tempdir()?;
        let profile_dir = root.path().join("profile");
        fs::create_dir_all(&profile_dir)?;
        let profile_path = profile_dir.join("profile.json");
        let profile = WhpxProfile {
            disk: "disk.raw".into(),
            ..Default::default()
        };
        profile.write(&profile_path)?;
        let logs = profile_dir.join("disk.gfxstream-logs");
        write_log(
            &logs.join("launch.log"),
            "Started windows-gpu (PID 1). Logs are in C:\\demo.\n",
        )?;
        write_log(
            &logs.join("main_syslog.log"),
            "[INFO] Creating Whpx\n[INFO] Guest display size: 1280x1024\n",
        )?;
        let mut serial = String::from("Linux version 6.12 (demo)\n");
        serial.push_str("[ OK ] Started ssh.service - OpenBSD Secure Shell server.\n");
        serial.push_str("[ 1.0 ] init: starting service 'adbd'...\n");
        serial.push_str("probe-android.sh[1]: gfxstream reDroid Vulkan probe\n");
        serial.push_str("SurfaceFlinger: SurfaceFlinger is starting\n");
        serial.push_str("[ 20.0 ] init: processing action (sys.boot_completed=1)\n");
        serial.push_str(&"x".repeat(LOG_TAIL_LIMIT as usize + 1024));
        serial.push_str("SERIAL-TAIL-MARKER\n");
        write_log(&logs.join("serial.log"), &serial)?;
        let settings_path = root.path().join("settings.json");
        fs::write(&settings_path, b"{\"instance\":\"demo\"}\n")?;

        let config = Config {
            gfxstream_profile: profile_path.to_string_lossy().into_owned(),
            instance: "demo".into(),
            ..Default::default()
        };
        let state = StateInfo {
            vm: "ready",
            viewing: false,
            phase: None,
            detail: Some("Android 已就緒。".into()),
        };
        let base = root.path().join("diagnostics");
        let bundle = write_bundle(
            &base,
            &config,
            root.path(),
            &state,
            &profile_path,
            Some(&logs),
            Some(&settings_path),
        )?;
        assert!(bundle.path.is_file());
        assert!(bundle.files >= 6);
        let mut archive = ZipArchive::new(File::open(&bundle.path)?)?;
        let mut names = (0..archive.len())
            .map(|index| archive.by_index(index).map(|entry| entry.name().to_owned()))
            .collect::<Result<Vec<_>, _>>()?;
        names.sort();
        for expected in [
            "logs/launch.log",
            "logs/main_syslog.log",
            "logs/serial.log",
            "profile.json",
            "settings.json",
            "summary.txt",
        ] {
            assert!(
                names.iter().any(|name| name == expected),
                "missing {expected}: {names:?}"
            );
        }
        let mut summary = String::new();
        archive
            .by_name("summary.txt")?
            .read_to_string(&mut summary)?;
        assert!(summary.contains("開機階段診斷"));
        assert!(summary.contains("[通過] crosvm 啟動"));
        assert!(summary.contains("[通過] SSH"));
        assert!(summary.contains("[通過] ADB"));
        assert!(summary.contains("[通過] gfxstream"));
        assert!(summary.contains("[通過] Docker／reDroid"));
        assert!(summary.contains("[通過] SurfaceFlinger／Android 開機"));
        assert!(summary.contains("不會自動上傳"));
        assert!(summary.contains("僅收錄最後"));
        let mut serial_entry = String::new();
        archive
            .by_name("logs/serial.log")?
            .read_to_string(&mut serial_entry)?;
        assert!(serial_entry.ends_with("SERIAL-TAIL-MARKER\n"));
        assert!(!serial_entry.contains("Linux version 6.12"));
        let mut readme = String::new();
        archive
            .by_name("logs/README.txt")?
            .read_to_string(&mut readme)?;
        assert!(readme.contains("serial.log"));
        let mut profile_entry = String::new();
        archive
            .by_name("profile.json")?
            .read_to_string(&mut profile_entry)?;
        assert!(profile_entry.contains("\"disk\": \"disk.raw\""));
        Ok(())
    }

    #[test]
    fn diagnoses_crosvm_exit_and_stale_previous_boot_marker() -> Result<()> {
        let root = tempfile::tempdir()?;
        let profile_dir = root.path().join("profile");
        fs::create_dir_all(&profile_dir)?;
        let profile_path = profile_dir.join("profile.json");
        WhpxProfile {
            disk: "disk.raw".into(),
            ..Default::default()
        }
        .write(&profile_path)?;
        let logs = profile_dir.join("disk.gfxstream-logs");
        write_log(
            &logs.join("launch.log"),
            "crosvm exited with code -528481271.\n",
        )?;
        // Previous boot completed, latest boot stopped before Android completed.
        write_log(
            &logs.join("serial.log"),
            "Linux version old\nsys.boot_completed=1)\nLinux version new\n[ OK ] Started ssh.service\n",
        )?;
        let config = Config {
            gfxstream_profile: profile_path.to_string_lossy().into_owned(),
            ..Default::default()
        };
        let report = boot_stage_report(&config);
        assert!(report.contains("[失敗] crosvm 啟動"));
        assert!(report.contains("crosvm exited with code -528481271"));
        assert!(report.contains("[通過] SSH"));
        assert!(report.contains("[未取得] SurfaceFlinger／Android 開機"));
        assert!(!report.contains("[通過] SurfaceFlinger"));
        Ok(())
    }

    #[test]
    fn rejects_empty_profile_in_bundle_without_profile_file() -> Result<()> {
        let root = tempfile::tempdir()?;
        let config = Config::default();
        let state = StateInfo {
            vm: "unknown",
            viewing: false,
            phase: Some("檢查設定"),
            detail: Some("尚未設定 WHPX 執行環境。".into()),
        };
        let base = root.path().join("diagnostics");
        let bundle = write_bundle(
            &base,
            &config,
            root.path(),
            &state,
            Path::new(""),
            None,
            None,
        )?;
        let mut archive = ZipArchive::new(File::open(&bundle.path)?)?;
        let mut summary = String::new();
        archive
            .by_name("summary.txt")?
            .read_to_string(&mut summary)?;
        assert!(summary.contains("尚未設定 WHPX 執行環境"));
        assert!(summary.contains("[未取得] crosvm 啟動"));
        assert!(archive.by_name("profile.json").is_err());
        Ok(())
    }
}

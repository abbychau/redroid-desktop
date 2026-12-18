use crate::mirror::{MirrorWindow, find_window};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::Graphics::Gdi::{COLOR_BTNFACE, GetSysColor};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JobObjectExtendedLimitInformation, SetInformationJobObject,
};
use windows::Win32::System::Threading::{
    OpenThread, ResumeThread, SuspendThread, THREAD_SUSPEND_RESUME,
};
use windows::core::PCWSTR;

mod native;
mod util;

pub use native::WhpxProfile;

pub const DISPLAY_SCALES: [u32; 6] = [75, 85, 100, 115, 130, 150];
pub const DEFAULT_PREVIEW_MAX_SIZE: u32 = 1280;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub gfxstream_profile: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refresh_rate_hz: Option<u32>,
    pub vulkan_compositor: bool,
    pub instance: String,
    pub memory_mib: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cpus: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub whpx_storage_gib: Option<u32>,
    pub ssh_port: u16,
    pub adb_port: u16,
    pub resolution: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_scale_percent: Option<u32>,
    pub adb: String,
    pub scrcpy: String,
    pub audio: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_max_size: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview_max_fps: Option<u32>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            gfxstream_profile: String::new(),
            refresh_rate_hz: None,
            vulkan_compositor: false,
            instance: "default".into(),
            memory_mib: 3072,
            cpus: None,
            whpx_storage_gib: None,
            ssh_port: 15319,
            adb_port: 15558,
            resolution: String::new(),
            display_scale_percent: None,
            adb: String::new(),
            scrcpy: String::new(),
            audio: true,
            preview_max_size: None,
            preview_max_fps: None,
        }
    }
}

impl Config {
    pub fn has_display_settings(&self) -> bool {
        !self.resolution.is_empty() || self.display_scale_percent.is_some()
    }

    pub fn default_cpus(&self) -> u32 {
        (thread::available_parallelism().map_or(1, usize::from) / 2).clamp(1, 8) as u32
    }

    pub fn effective_cpus(&self) -> u32 {
        self.cpus.unwrap_or_else(|| self.default_cpus())
    }

    pub fn requested_storage_gib(&self) -> Option<u32> {
        self.whpx_storage_gib
    }

    pub fn current_whpx_storage_gib(&self) -> Option<u64> {
        native::disk_size(self)
            .ok()
            .map(|bytes| bytes.div_ceil(1 << 30))
    }

    pub fn set_resolution(&mut self, size: &str) -> Result<()> {
        let size = size.replace(['×', 'X'], "x").replace(' ', "");
        self.resolution = if size.is_empty() {
            "reset".into()
        } else {
            size
        };
        self.validate()
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.display_scale_percent
                .is_none_or(|scale| DISPLAY_SCALES.contains(&scale)),
            "請選用畫面選單中的可視大小。"
        );
        let profile = Path::new(&self.gfxstream_profile);
        ensure!(
            profile.is_absolute() && profile.is_file(),
            "請選擇有效的 WHPX 設定檔。"
        );
        let instance = self.instance.as_bytes();
        ensure!(
            (1..=32).contains(&instance.len())
                && instance[0].is_ascii_alphanumeric()
                && instance
                    .iter()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(byte)),
            "實例名稱需以英數字開頭，最多 32 個字元，可用英數字、連字號及底線。"
        );
        ensure!(
            (2048..=65536).contains(&self.memory_mib),
            "VM 記憶體需為 2048–65536 MiB。"
        );
        ensure!(
            self.cpus.is_none_or(|cpus| (1..=64).contains(&cpus)),
            "vCPU 數需為 1–64，或留空使用預設值。"
        );
        ensure!(
            matches!(self.refresh_rate_hz, None | Some(30 | 60)),
            "WHPX 更新率需為 30 或 60 Hz。"
        );
        ensure!(
            self.preview_max_size
                .is_none_or(|size| size == 0 || (200..=3840).contains(&size)),
            "預覽長邊需為 200–3840 像素，或輸入 0 使用 Android 原始解析度。"
        );
        ensure!(
            matches!(self.preview_max_fps, None | Some(30 | 60)),
            "預覽幀率上限需為 30 或 60 FPS。"
        );
        ensure!(
            self.whpx_storage_gib
                .is_none_or(|size| (12..=1024).contains(&size)),
            "儲存容量需為 12–1024 GiB。"
        );
        if !self.resolution.is_empty() && self.resolution != "reset" {
            ensure!(
                self.resolution
                    .split_once('x')
                    .is_some_and(|(width, height)| {
                        [width, height].into_iter().all(|value| {
                            value
                                .parse::<u16>()
                                .is_ok_and(|n| (200..=3840).contains(&n) && n.to_string() == value)
                        })
                    }),
                "Android 解析度格式為寬 x 高，例如 720x1280，每邊 200–3840。"
            );
        }
        ensure!(
            self.adb_port >= 1024 && self.ssh_port >= 1024 && self.ssh_port != self.adb_port,
            "SSH 和 ADB 需使用不同的連接埠，範圍 1024–65535。"
        );
        for (name, path) in [("adb.exe", &self.adb), ("scrcpy.exe", &self.scrcpy)] {
            if !path.is_empty() {
                let path = Path::new(path);
                ensure!(
                    path.is_absolute()
                        && path.is_file()
                        && path
                            .file_name()
                            .is_some_and(|file| file.eq_ignore_ascii_case(name)),
                    "請選擇有效的 {name} 完整路徑，或留空使用自動搜尋。"
                );
            }
        }
        Ok(())
    }
}

pub fn config_path() -> Result<PathBuf> {
    let local_app_data = env::var_os("LOCALAPPDATA").context("找不到 LOCALAPPDATA。")?;
    Ok(PathBuf::from(local_app_data)
        .join("reDroid Desktop")
        .join("settings.json"))
}

pub fn load_config() -> Result<Config> {
    let path = config_path()?;
    match fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .with_context(|| format!("無法讀取設定 {}", path.display())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(Config::default()),
        Err(error) => Err(error).with_context(|| format!("無法讀取設定 {}", path.display())),
    }
}

pub fn save_config(config: &Config) -> Result<()> {
    config.validate()?;
    let path = config_path()?;
    let parent = path.parent().context("找不到設定目錄。")?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer_pretty(&mut file, config)?;
    file.write_all(b"\n")?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

fn discover_repo(exe: &Path, cwd: &Path) -> Option<PathBuf> {
    [exe, cwd]
        .into_iter()
        .flat_map(Path::ancestors)
        .find(|path| {
            path.join("Cargo.toml").is_file() && path.join("src/backend/native.rs").is_file()
        })
        .map(Path::to_path_buf)
}

pub fn find_repo() -> Result<PathBuf> {
    let exe = env::current_exe()?;
    let cwd = env::current_dir()?;
    if let Some(repo) = discover_repo(&exe, &cwd) {
        return Ok(repo);
    }
    crate::payload::root().context("找不到專案目錄，且無法解壓內嵌的執行期資源。")
}

pub fn run_whpx_launcher(spec_path: &Path) -> Result<()> {
    native::run_launcher(spec_path)
}

#[derive(Clone, Debug)]
pub enum VmState {
    Unknown,
    Stopped,
    Booting,
    Ready {
        endpoint: String,
        renderer: String,
        refresh_rate_hz: Option<u32>,
    },
}

impl VmState {
    pub fn ready(&self) -> bool {
        matches!(self, Self::Ready { .. })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rotation {
    Auto,
    Portrait,
    Landscape,
    ReverseLandscape,
    ReversePortrait,
}

impl Rotation {
    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "自動",
            Self::Portrait => "直向",
            Self::Landscape => "橫向",
            Self::ReverseLandscape => "反向橫向",
            Self::ReversePortrait => "反向直向",
        }
    }
}

pub struct Session {
    pub vm: VmState,
    pub rotation: Option<Rotation>,
    pub gpu_failure_log: Option<String>,
}

pub struct Backend {
    pub repo: PathBuf,
    mirror: Mutex<Option<Mirror>>,
}

struct Mirror {
    child: Child,
    window: Option<MirrorWindow>,
    paused: bool,
    _job: OwnedHandle,
}

impl Mirror {
    fn start(command: &mut Command) -> Result<Self> {
        let job = unsafe { CreateJobObjectW(None, PCWSTR::null()) }
            .context("無法建立預覽程序的 Windows 工作物件。")?;
        let owner = unsafe { OwnedHandle::from_raw_handle(job.0) };
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        // Track scrcpy while letting any ADB server it starts outlive the preview.
        limits.BasicLimitInformation.LimitFlags =
            JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
        unsafe {
            SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                (&limits as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of_val(&limits) as u32,
            )
        }
        .context("無法設定預覽程序的 Windows 工作物件。")?;
        let mirror = Self {
            child: command.spawn().context("無法啟動 scrcpy。")?,
            window: None,
            paused: false,
            _job: owner,
        };
        unsafe { AssignProcessToJobObject(job, HANDLE(mirror.child.as_raw_handle())) }
            .context("無法把 scrcpy 設為由桌面程式管理。")?;
        Ok(mirror)
    }

    fn set_paused(&mut self, paused: bool) -> Result<()> {
        if self.paused == paused {
            return Ok(());
        }
        let ui_thread = self.window.map(MirrorWindow::thread_id);
        suspend_process_threads(self.child.id(), ui_thread, paused)?;
        self.paused = paused;
        Ok(())
    }
}

impl Drop for Mirror {
    fn drop(&mut self) {
        if self.paused {
            let _ = suspend_process_threads(
                self.child.id(),
                self.window.map(MirrorWindow::thread_id),
                false,
            );
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Backend {
    pub fn new(repo: PathBuf) -> Self {
        Self {
            repo,
            mirror: Mutex::new(None),
        }
    }

    pub fn disk_size(&self, config: &Config) -> Result<u64> {
        native::disk_size(config)
    }

    pub fn session(&self, config: &Config, action: &str) -> Result<Session> {
        self.session_with_progress(config, action, &mut |_| {})
    }

    pub fn session_with_progress(
        &self,
        config: &Config,
        action: &str,
        progress: &mut dyn FnMut(&'static str),
    ) -> Result<Session> {
        let session = self.vm_session(config, action, progress)?;
        if matches!(action, "up" | "restart") && config.has_display_settings() {
            progress("套用 Android 解像度與介面大小");
            self.apply_display_size(config, &session)?;
        }
        Ok(session)
    }

    pub fn adb_tool(&self, config: &Config) -> Result<PathBuf> {
        self.tool(config, "adb.exe")
    }

    pub fn scrcpy_tool(&self, config: &Config) -> Result<PathBuf> {
        self.tool(config, "scrcpy.exe")
    }

    pub fn apply_display_size(&self, config: &Config, session: &Session) -> Result<()> {
        let VmState::Ready { endpoint, .. } = &session.vm else {
            bail!("Android 尚未就緒，無法設定解析度。");
        };
        self.device(config, endpoint)?.set_display_size(
            &config.resolution,
            config.display_scale_percent.unwrap_or(100),
        )
    }

    fn vm_session(
        &self,
        config: &Config,
        action: &str,
        progress: &mut dyn FnMut(&'static str),
    ) -> Result<Session> {
        let session = native::session(self, config, action, progress)?;
        if matches!(session.vm, VmState::Stopped) {
            self.close_mirror();
        }
        Ok(session)
    }

    pub fn startup_session(
        &self,
        config: &Config,
        progress: &mut dyn FnMut(&'static str),
    ) -> Result<Session> {
        progress("檢查實例是否已啟動");
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            let session = self.session_with_progress(config, "status", progress)?;
            match session.vm {
                VmState::Stopped => return self.session_with_progress(config, "up", progress),
                VmState::Booting => {
                    progress("VM 已啟動，等待 Android 與 ADB");
                    ensure!(Instant::now() < deadline, "等待 Android 開機逾時。");
                    thread::sleep(Duration::from_secs(2));
                }
                VmState::Ready { .. } => {
                    if config.has_display_settings() {
                        progress("套用 Android 解像度與介面大小");
                        self.apply_display_size(config, &session)?;
                    }
                    return Ok(session);
                }
                _ => return Ok(session),
            }
        }
    }

    fn tool(&self, config: &Config, name: &str) -> Result<PathBuf> {
        let explicit = if name == "adb.exe" {
            &config.adb
        } else {
            &config.scrcpy
        };
        if !explicit.is_empty() {
            let path = PathBuf::from(explicit);
            ensure!(
                path.is_file() && path.is_absolute(),
                "找不到 {name}：{}",
                path.display()
            );
            return Ok(path);
        }
        let repo_tools = self.repo.join("tools");
        let exe_dir = env::current_exe()
            .ok()
            .and_then(|exe| exe.parent().map(Path::to_path_buf));
        let mut tool_roots = vec![repo_tools.clone()];
        if let Some(exe_dir) = &exe_dir {
            for root in [exe_dir.join("tools"), exe_dir.clone()] {
                if !tool_roots.contains(&root) {
                    tool_roots.push(root);
                }
            }
        }
        if !config.gfxstream_profile.trim().is_empty()
            && let Some(parent) = Path::new(&config.gfxstream_profile).parent()
            && !parent.as_os_str().is_empty()
        {
            let tools = parent.join("tools");
            if !tool_roots.contains(&tools) {
                tool_roots.push(tools);
            }
        }
        if let Ok(state) = crate::sidecar::load_state() {
            let root = state.root.trim();
            if !root.is_empty() {
                let tools = Path::new(root).join("tools");
                if !tool_roots.contains(&tools) {
                    tool_roots.push(tools);
                }
            }
        }
        let mut portable: Vec<_> = tool_roots
            .iter()
            .filter_map(|root| fs::read_dir(root).ok())
            .flat_map(|entries| entries.flatten())
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .is_some_and(|file| file.to_string_lossy().starts_with("scrcpy-win64-"))
            })
            .collect();
        portable.sort_unstable();
        portable.dedup();
        let scrcpy_dir = Path::new(&config.scrcpy)
            .parent()
            .filter(|_| !config.scrcpy.is_empty());
        let sdk_dirs = ["ANDROID_HOME", "ANDROID_SDK_ROOT", "LOCALAPPDATA"]
            .into_iter()
            .filter_map(|key| {
                if name != "adb.exe" {
                    return None;
                }
                let root = PathBuf::from(env::var_os(key)?);
                Some(if key == "LOCALAPPDATA" {
                    root.join("Android/Sdk/platform-tools")
                } else {
                    root.join("platform-tools")
                })
            });
        let platform_tools: Vec<PathBuf> = if name == "adb.exe" {
            tool_roots
                .iter()
                .map(|root| root.join("platform-tools"))
                .collect()
        } else {
            Vec::new()
        };
        scrcpy_dir
            .map(Path::to_path_buf)
            .into_iter()
            .chain(tool_roots)
            .chain(platform_tools)
            .chain(portable.into_iter().rev())
            .chain(sdk_dirs)
            .map(|dir| dir.join(name))
            .find(|path| path.is_file())
            .or_else(|| on_path(name))
            .context(format!(
                "找不到 {name}。請在桌面設定選擇執行檔、將工具解壓到 tools，或在 sidecar manifest 加入 tools 元件（REDROID_SIDECAR_TOOLS_DIR）。"
            ))
    }

    pub fn active_device(&self, config: &Config) -> Result<Device> {
        native::active_device(self, config)
    }

    pub fn adb_log(&self, config: &Config, endpoint: &str) -> Result<String> {
        self.device(config, endpoint)?
            .adb(["logcat", "-d", "-t", "400", "-v", "threadtime"])
    }

    fn device(&self, config: &Config, endpoint: &str) -> Result<Device> {
        let adb = self.tool(config, "adb.exe")?;
        let device = Device {
            adb,
            endpoint: endpoint.to_owned(),
        };
        let hardware = match device.adb(["shell", "getprop", "ro.boot.hardware"]) {
            Ok(hardware) => hardware,
            Err(_) => {
                let info = run(hidden(&device.adb).args(["connect", endpoint]))?;
                device
                    .adb(["shell", "getprop", "ro.boot.hardware"])
                    .with_context(|| format!("無法連線到 reDroid {endpoint}。{info}"))?
            }
        };
        ensure!(
            hardware == "redroid",
            "{endpoint} 上的 ADB 裝置回報了不同的 Android 硬體名稱。"
        );
        Ok(device)
    }

    fn probe_device(&self, config: &Config, endpoint: &str) -> Result<Device> {
        let adb = self.tool(config, "adb.exe")?;
        let device = Device {
            adb,
            endpoint: endpoint.to_owned(),
        };
        if let Some(hardware) = device.adb_timeout(
            ["shell", "getprop", "ro.boot.hardware"],
            Duration::from_millis(2500),
        )? {
            ensure!(
                hardware == "redroid",
                "{endpoint} 上的 ADB 裝置回報了不同的 Android 硬體名稱。"
            );
            return Ok(device);
        }
        // vhost-user/slirp forwards accept TCP before the guest service is
        // ready, leaving adb connect stuck or the transport offline. Clear the
        // stale endpoint and bound reconnects so boot polling stays responsive.
        let mut disconnect = hidden(&device.adb);
        disconnect.args(["disconnect", endpoint]);
        let _ = util::capture_command_timeout(&mut disconnect, Duration::from_millis(600))?;
        let mut connect = hidden(&device.adb);
        connect.args(["connect", endpoint]);
        let Some((connected, _)) =
            util::capture_command_timeout(&mut connect, Duration::from_millis(1200))?
        else {
            bail!("等待 reDroid {endpoint} 的 ADB 連線逾時。");
        };
        if !connected {
            bail!("無法連線到 reDroid {endpoint} 的 ADB。");
        }
        let hardware = device
            .adb_timeout(
                ["shell", "getprop", "ro.boot.hardware"],
                Duration::from_millis(2500),
            )?
            .with_context(|| format!("無法連線到 reDroid {endpoint}。"))?;
        ensure!(
            hardware == "redroid",
            "{endpoint} 上的 ADB 裝置回報了不同的 Android 硬體名稱。"
        );
        Ok(device)
    }

    pub fn open_mirror(&self, config: &Config, device: &Device) -> Result<MirrorWindow> {
        let exe = self.tool(config, "scrcpy.exe")?;
        let mut mirror = self.mirror.lock().unwrap();
        if let Some(running) = mirror.as_mut()
            && running.child.try_wait()?.is_none()
            && let Some(window) = running.window.filter(|window| window.is_open())
        {
            return Ok(window);
        }
        *mirror = None;
        let help = run(hidden(&exe).arg("--help"))?;
        let prefer_hardware = help.contains("--hwdec");
        match self.start_mirror(&mut mirror, &exe, &help, config, device, prefer_hardware) {
            Ok(window) => Ok(window),
            Err(error)
                if prefer_hardware && {
                    let text = format!("{error:#}").to_ascii_lowercase();
                    text.contains("hardware decoding") || text.contains("decoder")
                } =>
            {
                *mirror = None;
                self.start_mirror(&mut mirror, &exe, &help, config, device, false)
            }
            Err(error) => Err(error),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn start_mirror(
        &self,
        mirror: &mut Option<Mirror>,
        exe: &Path,
        help: &str,
        config: &Config,
        device: &Device,
        hardware_decode: bool,
    ) -> Result<MirrorWindow> {
        let log = tempfile::NamedTempFile::new()?;
        let title = format!("reDroid · {}", config.instance);
        let mut command = hidden(exe);
        let aspect_flag = "--no-window-aspect-ratio-lock";
        if help.contains(aspect_flag) {
            command.arg(aspect_flag);
        }
        if help.contains("--hwdec") && hardware_decode {
            command.arg("--hwdec=d3d11va");
        }
        if help.contains("--background-color") {
            let [red, green, blue, _] = unsafe { GetSysColor(COLOR_BTNFACE) }.to_le_bytes();
            command.arg(format!(
                "--background-color=#{red:02X}{green:02X}{blue:02X}"
            ));
        }
        // Deliver digits and punctuation as key events in the embedded window.
        if help.contains("--raw-key-events") {
            command.arg("--raw-key-events");
        }
        let max_size = config.preview_max_size.unwrap_or(DEFAULT_PREVIEW_MAX_SIZE);
        if max_size != 0 && help.contains("--max-size") {
            command.arg(format!("--max-size={max_size}"));
        }
        if let Some(fps) = config.preview_max_fps {
            ensure!(
                help.contains("--max-fps"),
                "目前的 scrcpy 版本不支援預覽幀率上限。"
            );
            command.arg(format!("--max-fps={fps}"));
        }
        command
            .args([
                "--serial",
                &device.endpoint,
                "--window-title",
                &title,
                "--window-borderless",
                "--window-x=-32000",
                "--window-y=-32000",
            ])
            .arg(if config.audio {
                "--require-audio"
            } else {
                "--no-audio"
            })
            .env("SDL_WINDOW_ACTIVATE_WHEN_SHOWN", "0")
            .env("ADB", &device.adb)
            .current_dir(exe.parent().context("找不到 scrcpy 目錄。")?)
            .stdout(log.as_file().try_clone()?)
            .stderr(log.as_file().try_clone()?);
        let mut started = Mirror::start(&mut command)?;
        for _ in 0..100 {
            if let Some(exit) = started.child.try_wait()? {
                bail!(
                    "scrcpy 已結束（{exit}）。\n{}",
                    String::from_utf8_lossy(&fs::read(log.path())?)
                );
            }
            if let Some(window) = find_window(started.child.id(), &title) {
                started.window = Some(window);
                *mirror = Some(started);
                return Ok(window);
            }
            thread::sleep(Duration::from_millis(75));
        }
        bail!(
            "等待 Android 畫面逾時。\n{}",
            String::from_utf8_lossy(&fs::read(log.path())?)
        );
    }

    pub fn open_session_mirror(&self, config: &Config, session: &Session) -> Result<MirrorWindow> {
        let VmState::Ready { endpoint, .. } = &session.vm else {
            bail!("reDroid 尚未就緒。請先啟動 Android。");
        };
        let device = self.device(config, endpoint)?;
        self.open_mirror(config, &device)
    }

    pub fn close_mirror(&self) {
        self.mirror.lock().unwrap().take();
    }

    pub fn set_mirror_paused(&self, paused: bool) -> Result<()> {
        let mut mirror = self.mirror.lock().unwrap();
        if let Some(running) = mirror.as_mut()
            && running.child.try_wait()?.is_none()
        {
            running.set_paused(paused)?;
        }
        Ok(())
    }

    pub fn press_android_volume_key(
        &self,
        config: &Config,
        endpoint: &str,
        up: bool,
    ) -> Result<()> {
        let key = if up {
            "KEYCODE_VOLUME_UP"
        } else {
            "KEYCODE_VOLUME_DOWN"
        };
        self.device(config, endpoint)?
            .adb(["shell", "input", "keyevent", key])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_settings_drop_removed_backend_fields() {
        let config: Config = serde_json::from_str(
            r#"{"runtime_backend":"wsl_direct","distro":"Ubuntu","gfxstream_profile":"whpx.json","wsl_refresh_rate_hz":60,"storage_gib":64}"#,
        )
        .unwrap();
        assert_eq!(config.gfxstream_profile, "whpx.json");
        assert_eq!(config.instance, "default");
        let default = Config::default();
        assert_eq!(default.memory_mib, 3072);
        assert!(default.validate().is_err());
    }

    #[test]
    fn discovers_tools_in_profile_tools_directory() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let profile_dir = temp.path().join("profile");
        let adb = profile_dir.join("tools/platform-tools/adb.exe");
        let scrcpy = profile_dir.join("tools/scrcpy-win64-test/scrcpy.exe");
        for path in [&adb, &scrcpy] {
            fs::create_dir_all(path.parent().context("parent")?)?;
            fs::write(path, b"tool")?;
        }
        let backend = Backend::new(temp.path().join("repo"));
        let config = Config {
            gfxstream_profile: profile_dir
                .join("profile.json")
                .to_string_lossy()
                .into_owned(),
            ..Config::default()
        };
        assert_eq!(backend.adb_tool(&config)?, adb);
        assert_eq!(backend.scrcpy_tool(&config)?, scrcpy);
        Ok(())
    }

    #[test]
    fn repo_discovery_requires_project_markers() {
        let temp = tempfile::tempdir().unwrap();
        let exe_dir = temp.path().join("dist");
        let cwd = temp.path().join("cwd");
        fs::create_dir_all(&exe_dir).unwrap();
        fs::create_dir_all(&cwd).unwrap();
        assert!(discover_repo(&exe_dir.join("redroid-desktop.exe"), &cwd).is_none());
        let repo = temp.path().join("repo");
        fs::create_dir_all(repo.join("src/backend")).unwrap();
        fs::write(repo.join("Cargo.toml"), "[package]\nname = \"test\"\n").unwrap();
        fs::write(repo.join("src/backend/native.rs"), "// test\n").unwrap();
        assert_eq!(
            discover_repo(&repo.join("dist/redroid-desktop.exe"), &cwd),
            Some(repo.clone())
        );
        assert_eq!(
            discover_repo(&exe_dir.join("redroid-desktop.exe"), &repo),
            Some(repo)
        );
    }
}

pub struct Device {
    adb: PathBuf,
    endpoint: String,
}

impl Device {
    pub fn adb(&self, args: impl IntoIterator<Item = impl AsRef<OsStr>>) -> Result<String> {
        run(hidden(&self.adb).args(["-s", &self.endpoint]).args(args))
    }

    pub fn clipboard_get_text(&self) -> Result<Option<String>> {
        let output = self.clipboard_helper("get", None)?;
        crate::clipboard::parse_get_output(&output)
    }

    pub fn clipboard_set_text(&self, text: &str) -> Result<()> {
        let mut input = crate::clipboard::encode_set_input(text)?;
        input.push('\n');
        let output = self.clipboard_helper("set", Some(input.as_bytes()))?;
        crate::clipboard::parse_set_output(&output)
    }

    fn clipboard_helper(&self, action: &str, input: Option<&[u8]>) -> Result<String> {
        let remote = crate::clipboard::helper_remote_path();
        let shell = crate::clipboard::helper_command(action);
        for attempt in 0..2 {
            let mut command = hidden(&self.adb);
            command.args(["-s", &self.endpoint, "shell", &shell]);
            let captured = match input {
                Some(input) => util::capture_command_timeout_input(
                    &mut command,
                    input,
                    Duration::from_secs(20),
                )?,
                None => util::capture_command_timeout(&mut command, Duration::from_secs(20))?,
            };
            let Some((success, output)) = captured else {
                bail!("Android 剪貼簿輔助程序逾時。");
            };
            if success && crate::clipboard::has_helper_response(&output) {
                return Ok(output);
            }
            if attempt == 0 {
                self.install_clipboard_helper(&remote)?;
                continue;
            }
            bail!("Android 剪貼簿輔助程序失敗。\n{output}");
        }
        unreachable!()
    }

    fn install_clipboard_helper(&self, remote: &str) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new().context("無法建立暫存剪貼簿輔助檔。")?;
        file.write_all(crate::clipboard::helper_dex())?;
        file.as_file().sync_all()?;
        let local = file.path().to_owned();
        let temporary = format!("{remote}.tmp");
        let mut push = hidden(&self.adb);
        push.args(["-s", &self.endpoint, "push"])
            .arg(&local)
            .arg(&temporary);
        let Some((success, output)) =
            util::capture_command_timeout(&mut push, Duration::from_secs(20))?
        else {
            bail!("部署 Android 剪貼簿輔助程序逾時。");
        };
        ensure!(success, "無法部署 Android 剪貼簿輔助程序。\n{output}");
        let rename = format!("mv -f {temporary} {remote}");
        let mut command = hidden(&self.adb);
        command.args(["-s", &self.endpoint, "shell", &rename]);
        let Some((success, output)) =
            util::capture_command_timeout(&mut command, Duration::from_secs(10))?
        else {
            bail!("安裝 Android 剪貼簿輔助程序逾時。");
        };
        ensure!(success, "無法安裝 Android 剪貼簿輔助程序。\n{output}");
        Ok(())
    }

    fn adb_timeout(
        &self,
        args: impl IntoIterator<Item = impl AsRef<OsStr>>,
        timeout: Duration,
    ) -> Result<Option<String>> {
        let mut command = hidden(&self.adb);
        command.args(["-s", &self.endpoint]).args(args);
        let Some((success, report)) = util::capture_command_timeout(&mut command, timeout)? else {
            return Ok(None);
        };
        Ok(success.then_some(report))
    }

    fn set_display_size(&self, size: &str, scale_percent: u32) -> Result<()> {
        let report = self.adb(["shell", "wm size && wm density"])?;
        let value = |prefix| report.lines().find_map(|line| line.strip_prefix(prefix));
        let previous_size = value("Override size: ").unwrap_or("reset");
        let previous_density = value("Override density: ").unwrap_or("reset");
        let density = if scale_percent == 100 {
            "reset".to_owned()
        } else {
            let base_density: u32 = value("Physical density: ")
                .context("無法讀取 Android 的原始 DPI。")?
                .parse()?;
            ((u64::from(base_density) * u64::from(scale_percent) + 50) / 100)
                .max(72)
                .to_string()
        };
        let changed_size = !size.is_empty() && size != previous_size;
        if changed_size {
            self.adb(["shell", "wm", "size", size])?;
        }
        if density != previous_density
            && let Err(error) = self.adb(["shell", "wm", "density", &density])
        {
            if changed_size {
                self.adb(["shell", "wm", "size", previous_size])
                    .with_context(|| format!("無法在設定 DPI 失敗後恢復原先的解析度。{error:#}"))?;
            }
            return Err(error).context("無法設定 Android DPI。");
        }
        Ok(())
    }

    pub fn screenshot(&self) -> Result<Vec<u8>> {
        let output = hidden(&self.adb)
            .args(["-s", &self.endpoint, "exec-out", "screencap", "-p"])
            .output()
            .context("無法擷取 Android 畫面。")?;
        ensure!(
            output.status.success() && output.stdout.starts_with(b"\x89PNG\r\n\x1a\n"),
            "Android 未回傳 PNG。{}",
            String::from_utf8_lossy(&output.stderr)
        );
        Ok(output.stdout)
    }

    pub fn install(&self, apks: &[PathBuf]) -> Result<()> {
        let mut args: Vec<OsString> = vec![
            if apks.len() == 1 {
                "install"
            } else {
                "install-multiple"
            }
            .into(),
            "-r".into(),
        ];
        args.extend(apks.iter().map(|path| path.as_os_str().to_owned()));
        let report = self.adb(args)?;
        ensure!(
            report.lines().any(|line| line.trim() == "Success"),
            "Android 安裝失敗。\n{report}"
        );
        Ok(())
    }

    pub fn rotation(&self) -> Result<Rotation> {
        let mode = self.adb(["shell", "cmd", "window", "user-rotation"])?;
        parse_rotation(&mode)
    }

    pub fn set_rotation(&self, rotation: Rotation) -> Result<Rotation> {
        let mut args = vec!["shell", "cmd", "window", "user-rotation"];
        args.extend(match rotation {
            Rotation::Auto => &["free"][..],
            Rotation::Portrait => &["lock", "0"],
            Rotation::Landscape => &["lock", "1"],
            Rotation::ReversePortrait => &["lock", "2"],
            Rotation::ReverseLandscape => &["lock", "3"],
        });
        self.adb(args)?;
        let actual = self.rotation()?;
        ensure!(actual == rotation, "Android 未套用所選的旋轉設定。");
        Ok(actual)
    }
}

fn parse_rotation(mode: &str) -> Result<Rotation> {
    match mode.trim() {
        "free" => Ok(Rotation::Auto),
        "lock 0" => Ok(Rotation::Portrait),
        "lock 1" => Ok(Rotation::Landscape),
        "lock 2" => Ok(Rotation::ReversePortrait),
        "lock 3" => Ok(Rotation::ReverseLandscape),
        _ => bail!("無法讀取 Android 旋轉設定：{mode}"),
    }
}

fn suspend_process_threads(
    process_id: u32,
    excluded_thread: Option<u32>,
    suspend: bool,
) -> Result<()> {
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) }
        .context("無法列舉預覽程序的執行緒。")?;
    let snapshot_raw = HANDLE(snapshot.0);
    let _snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot.0) };
    let mut entry = THREADENTRY32 {
        dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
        ..Default::default()
    };
    if unsafe { Thread32First(snapshot_raw, &mut entry) }.is_err() {
        return Ok(());
    }
    loop {
        if entry.th32OwnerProcessID == process_id
            && Some(entry.th32ThreadID) != excluded_thread
            && let Ok(thread) =
                unsafe { OpenThread(THREAD_SUSPEND_RESUME, false, entry.th32ThreadID) }
        {
            let thread = unsafe { OwnedHandle::from_raw_handle(thread.0) };
            let handle = HANDLE(thread.as_raw_handle());
            if suspend {
                unsafe {
                    SuspendThread(handle);
                }
            } else {
                unsafe {
                    ResumeThread(handle);
                }
            }
        }
        entry.dwSize = std::mem::size_of::<THREADENTRY32>() as u32;
        if unsafe { Thread32Next(snapshot_raw, &mut entry) }.is_err() {
            break;
        }
    }
    Ok(())
}

fn hidden(program: impl AsRef<OsStr>) -> Command {
    const CREATE_NO_WINDOW: u32 = 0x08000000;
    let mut command = Command::new(program);
    command
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null());
    command
}

fn on_path(name: &str) -> Option<PathBuf> {
    env::split_paths(&env::var_os("PATH")?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

fn output_text(output: &std::process::Output) -> String {
    [
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    ]
    .iter()
    .map(|stream| stream.trim())
    .filter(|stream| !stream.is_empty())
    .collect::<Vec<_>>()
    .join("\n")
}

fn run(command: &mut Command) -> Result<String> {
    let output = command
        .output()
        .with_context(|| format!("無法執行 {}", command.get_program().to_string_lossy()))?;
    let report = output_text(&output);
    ensure!(
        output.status.success(),
        "{} 失敗（{}）。\n{}",
        command.get_program().to_string_lossy(),
        output.status,
        report
    );
    Ok(report)
}

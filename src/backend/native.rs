use super::util;
use super::{Backend, Config, Device, Session, VmState, hidden, on_path, run};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::ERROR_SHARING_VIOLATION;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct WhpxProfile {
    pub crosvm: PathBuf,
    pub gfxstream_directory: PathBuf,
    pub angle_directory: PathBuf,
    pub disk: PathBuf,
    pub kernel: PathBuf,
    pub initrd: PathBuf,
    pub root_partition_id: String,
    pub guest_parameters: String,
    pub ssh_user: String,
    pub ssh_identity: PathBuf,
    pub ssh_known_hosts: PathBuf,
    pub ssh_host_key_alias: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub guest_vendor_directory: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub guest_container: String,
}

impl Default for WhpxProfile {
    fn default() -> Self {
        Self {
            crosvm: PathBuf::new(),
            gfxstream_directory: PathBuf::new(),
            angle_directory: PathBuf::new(),
            disk: PathBuf::new(),
            kernel: PathBuf::new(),
            initrd: PathBuf::new(),
            root_partition_id: String::new(),
            guest_parameters: String::new(),
            ssh_user: String::new(),
            ssh_identity: PathBuf::new(),
            ssh_known_hosts: PathBuf::new(),
            ssh_host_key_alias: String::new(),
            guest_vendor_directory: String::new(),
            guest_container: String::new(),
        }
    }
}

impl WhpxProfile {
    pub fn read(path: &Path) -> Result<Self> {
        let bytes =
            fs::read(path).with_context(|| format!("無法讀取 WHPX 設定檔 {}", path.display()))?;
        serde_json::from_slice(&bytes)
            .with_context(|| format!("無法解析 WHPX 設定檔 {}", path.display()))
    }

    pub fn write(&self, path: &Path) -> Result<()> {
        ensure!(path.is_absolute(), "WHPX 設定檔路徑需為完整路徑。");
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("無法建立 WHPX 設定目錄 {}", parent.display()))?;
        }
        let mut bytes = serde_json::to_vec_pretty(self)?;
        bytes.push(b'\n');
        fs::write(path, bytes).with_context(|| format!("無法寫入 WHPX 設定檔 {}", path.display()))
    }

    pub fn validate(&self, path: &Path) -> Result<()> {
        ensure!(path.is_absolute(), "WHPX 設定檔路徑需為完整路徑。");
        let profile = self.resolve(path)?;
        profile.validate_files()
    }

    fn resolve(&self, path: &Path) -> Result<Profile> {
        let directory = path.parent().context("找不到 WHPX 設定檔目錄。")?;
        Ok(Profile {
            crosvm: directory.join(&self.crosvm),
            gfxstream_directory: directory.join(&self.gfxstream_directory),
            angle_directory: directory.join(&self.angle_directory),
            disk: directory.join(&self.disk),
            kernel: directory.join(&self.kernel),
            initrd: directory.join(&self.initrd),
            root_partition_id: self.root_partition_id.clone(),
            guest_parameters: self.guest_parameters.clone(),
            ssh_user: self.ssh_user.clone(),
            ssh_identity: directory.join(&self.ssh_identity),
            ssh_known_hosts: directory.join(&self.ssh_known_hosts),
            ssh_host_key_alias: self.ssh_host_key_alias.clone(),
            guest_vendor_directory: self.guest_vendor_directory.clone(),
            guest_container: self.guest_container.clone(),
        })
    }
}

#[derive(Clone, Debug)]
struct Profile {
    crosvm: PathBuf,
    gfxstream_directory: PathBuf,
    angle_directory: PathBuf,
    disk: PathBuf,
    kernel: PathBuf,
    initrd: PathBuf,
    root_partition_id: String,
    guest_parameters: String,
    ssh_user: String,
    ssh_identity: PathBuf,
    ssh_known_hosts: PathBuf,
    ssh_host_key_alias: String,
    guest_vendor_directory: String,
    guest_container: String,
}

impl Profile {
    fn load(config: &Config) -> Result<Self> {
        let path = Path::new(&config.gfxstream_profile);
        WhpxProfile::read(path)?.resolve(path)
    }

    fn validate_files(&self) -> Result<()> {
        for (label, path, directory) in [
            ("crosvm.exe", &self.crosvm, false),
            ("gfxstream 目錄", &self.gfxstream_directory, true),
            ("ANGLE 目錄", &self.angle_directory, true),
            ("VM 磁碟", &self.disk, false),
            ("核心", &self.kernel, false),
            ("initrd", &self.initrd, false),
            ("SSH 私鑰", &self.ssh_identity, false),
        ] {
            if directory {
                ensure!(
                    path.is_dir(),
                    "WHPX 設定中的{label}不存在：{}",
                    path.display()
                );
            } else {
                ensure!(
                    path.is_file(),
                    "WHPX 設定中的{label}不存在：{}",
                    path.display()
                );
            }
        }
        ensure!(
            !self.ssh_known_hosts.is_dir()
                && self
                    .ssh_known_hosts
                    .parent()
                    .is_some_and(|parent| parent.is_dir()),
            "WHPX 設定中的 SSH known_hosts 路徑無效：{}",
            self.ssh_known_hosts.display()
        );
        ensure!(
            !self.root_partition_id.trim().is_empty(),
            "WHPX 設定中的 root_partition_id 不可為空。"
        );
        ensure!(
            !self.ssh_user.trim().is_empty(),
            "WHPX 設定中的 ssh_user 不可為空。"
        );
        if !self.guest_vendor_directory.is_empty() {
            ensure!(
                self.guest_vendor_directory.starts_with('/'),
                "WHPX 設定中的 guest_vendor_directory 需為客體絕對路徑。"
            );
            ensure!(
                !self.guest_vendor_directory.contains(['\r', '\n']),
                "WHPX 設定中的 guest_vendor_directory 含無效字元。"
            );
        }
        if !self.guest_container.is_empty() {
            ensure!(
                valid_container_name(&self.guest_container),
                "WHPX 設定中的 guest_container 名稱無效。"
            );
        }
        Ok(())
    }

    fn with_embedded_gfxstream(mut self, backend: &Backend) -> Self {
        if let Some(directory) = embedded_host_directory(backend) {
            self.gfxstream_directory = directory;
        }
        self
    }

    fn ssh_command(
        &self,
        port: u16,
        allow_new_host_key: bool,
        non_interactive: bool,
    ) -> Result<Command> {
        let ssh = on_path("ssh.exe")
            .or_else(|| windows_system32("OpenSSH/ssh.exe"))
            .context("找不到 Windows OpenSSH 用戶端。")?;
        let mut command = hidden(ssh);
        if non_interactive {
            command.arg("-n");
        }
        self.ssh_identity_args(&mut command, "-p", port, allow_new_host_key)?;
        Ok(command)
    }

    fn ssh_identity_args(
        &self,
        command: &mut Command,
        port_flag: &str,
        port: u16,
        allow_new_host_key: bool,
    ) -> Result<()> {
        let known_hosts_policy = if allow_new_host_key {
            "StrictHostKeyChecking=accept-new"
        } else {
            "StrictHostKeyChecking=yes"
        };
        command
            .args(["-F", "none", port_flag, &port.to_string(), "-i"])
            .arg(&self.ssh_identity)
            .args([
                "-o",
                "BatchMode=yes",
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "ConnectTimeout=5",
                "-o",
                known_hosts_policy,
                "-o",
            ])
            .arg(format!(
                "UserKnownHostsFile=\"{}\"",
                self.ssh_known_hosts.display()
            ));
        if !self.ssh_host_key_alias.is_empty() {
            command.args(["-o", &format!("HostKeyAlias={}", self.ssh_host_key_alias)]);
        }
        Ok(())
    }

    fn ssh_target(&self, port: u16, command: &str) -> Result<Command> {
        let mut ssh = self.ssh_command(port, true, true)?;
        ssh.args(["-l", &self.ssh_user, "127.0.0.1", command]);
        Ok(ssh)
    }

    fn ssh_capture(&self, port: u16, command: &str) -> Result<(bool, String)> {
        let mut ssh = self.ssh_target(port, command)?;
        util::capture_command(&mut ssh)
    }

    fn wait_ssh(&self, port: u16, deadline: Instant) -> Result<bool> {
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        loop {
            if TcpStream::connect_timeout(&address, Duration::from_millis(300)).is_ok() {
                let mut ssh = self.ssh_command(port, true, true)?;
                ssh.args(["-l", &self.ssh_user, "127.0.0.1", "true"]);
                if let Some((true, _)) =
                    util::capture_command_timeout(&mut ssh, Duration::from_millis(2500))?
                {
                    return Ok(true);
                }
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            thread::sleep(Duration::from_millis(100));
        }
    }

    fn deploy_guest_driver(
        &self,
        backend: &Backend,
        ssh_port: u16,
        progress: &mut dyn FnMut(&'static str),
    ) -> Result<()> {
        let driver = backend.repo.join("guest").join("vulkan.ranchu.so");
        if !driver.is_file() || env::var("REDROID_DISABLE_GUEST_DEPLOY").as_deref() == Ok("1") {
            return Ok(());
        }
        let vendor = if self.guest_vendor_directory.is_empty() {
            let (_, output) = self.ssh_capture(
                ssh_port,
                "sudo -n find /home /opt /srv /usr/local /vendor -maxdepth 5 \
                 -path '*/hal-compat/vulkan.ranchu.so' -print -quit 2>/dev/null || true",
            )?;
            match output
                .lines()
                .map(str::trim)
                .find(|line| line.ends_with("/hal-compat/vulkan.ranchu.so"))
            {
                Some(path) => path
                    .trim_end_matches("/hal-compat/vulkan.ranchu.so")
                    .to_owned(),
                None => {
                    progress("未偵測到 WHPX 客體的 gfxstream 目錄，略過驅動部署");
                    return Ok(());
                }
            }
        } else {
            self.guest_vendor_directory.clone()
        };
        ensure!(
            vendor.starts_with('/') && !vendor.contains(['\r', '\n']),
            "WHPX 客體的 gfxstream 目錄無效：{vendor}"
        );
        let target = format!("{vendor}/hal-compat/vulkan.ranchu.so");
        let local_hash = util::file_sha256(&driver)?;
        let (_, remote_hash) = self.ssh_capture(
            ssh_port,
            &format!(
                "sudo -n sha256sum {} 2>/dev/null | awk '{{print $1}}' || true",
                shell_quote(&target)
            ),
        )?;
        if remote_hash.trim().eq_ignore_ascii_case(&local_hash) {
            progress("WHPX 客體已使用最新內嵌 gfxstream 驅動");
            return Ok(());
        }
        progress("部署內嵌 gfxstream 驅動到 WHPX 客體");
        let scp = on_path("scp.exe")
            .or_else(|| windows_system32("OpenSSH/scp.exe"))
            .context("找不到 Windows OpenSSH scp.exe。")?;
        let remote_temp = format!("/tmp/redroid-vulkan-{}.so", &local_hash[..12]);
        let mut copy = hidden(scp);
        self.ssh_identity_args(&mut copy, "-P", ssh_port, true)?;
        copy.arg(&driver)
            .arg(format!("{}@127.0.0.1:{}", self.ssh_user, remote_temp));
        let (ok, log) = util::capture_command(&mut copy)?;
        ensure!(ok, "無法將內嵌 gfxstream 驅動複製到 WHPX 客體。\n{log}");

        let container = if self.guest_container.is_empty() {
            let (_, output) = self.ssh_capture(
                ssh_port,
                "sudo -n docker ps --format '{{.Names}}' 2>/dev/null | head -n1 || true",
            )?;
            output
                .lines()
                .next()
                .map(str::trim)
                .filter(|name| valid_container_name(name))
                .unwrap_or_default()
                .to_owned()
        } else {
            self.guest_container.clone()
        };
        let script = format!(
            "set -euo pipefail; \
             vendor={vendor}; driver={driver}; target=\"$vendor/hal-compat/vulkan.ranchu.so\"; \
             sudo -n install -d -m 0755 \"$vendor/hal-compat\"; \
             if [ -f \"$target\" ] && [ ! -f \"$target.orig\" ]; then \
               sudo -n cp -a \"$target\" \"$target.orig\"; \
             fi; \
             sudo -n install -m 0755 \"$driver\" \"$target.new.$$\"; \
             sudo -n mv -f \"$target.new.$$\" \"$target\"; \
             rm -f -- \"$driver\"; \
             container={container}; \
             if [ -n \"$container\" ] && sudo -n docker container inspect \"$container\" >/dev/null 2>&1; then \
               sudo -n docker restart \"$container\" >/dev/null; \
             fi",
            vendor = shell_quote(&vendor),
            driver = shell_quote(&remote_temp),
            container = shell_quote(&container),
        );
        let (ok, log) = self.ssh_capture(
            ssh_port,
            &format!("sudo -n bash -c {}", shell_quote(&script)),
        )?;
        ensure!(ok, "部署內嵌 gfxstream 驅動到 WHPX 客體失敗。\n{log}");
        progress("已部署內嵌 gfxstream 驅動；Android 容器重新啟動中");
        Ok(())
    }

    fn running_ports(&self) -> Result<Option<(u16, u16)>> {
        let mut state = self.disk.as_os_str().to_owned();
        state.push(".redroid.lock");
        match OpenOptions::new().write(true).open(&state) {
            Ok(_) => Ok(None),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) if error.raw_os_error() == Some(ERROR_SHARING_VIOLATION.0 as i32) => {
                // The launcher holds the disk lock for the VM's lifetime and shares reads.
                let ports = fs::read_to_string(state)?;
                if ports.is_empty() {
                    return Ok(Some((0, 0)));
                }
                let (ssh, adb) = ports.split_once(' ').context("WHPX 啟動狀態尚未寫入。")?;
                Ok(Some((ssh.parse()?, adb.parse()?)))
            }
            Err(error) => Err(error).context("無法讀取 WHPX 實例狀態。"),
        }
    }

    fn status(
        &self,
        backend: &Backend,
        config: &Config,
        progress: &mut dyn FnMut(&'static str),
    ) -> Result<Session> {
        let mut session = Session {
            vm: VmState::Stopped,
            rotation: None,
            gpu_failure_log: None,
        };
        let Some((_, port)) = self.running_ports()? else {
            return Ok(session);
        };
        session.vm = VmState::Booting;
        if port == 0 {
            progress("等待 WHPX 虛擬機提供 ADB 連接埠");
            return Ok(session);
        }
        let address = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
        if TcpStream::connect_timeout(&address, Duration::from_millis(200)).is_err() {
            progress("等待 WHPX 的 ADB 轉發埠開放");
            return Ok(session);
        }
        let endpoint = address.to_string();
        let Ok(device) = backend.probe_device(config, &endpoint) else {
            progress("ADB 轉發已就緒，等待 Android 連線");
            return Ok(session);
        };
        let booted = device
            .adb_timeout(
                ["shell", "getprop", "sys.boot_completed"],
                Duration::from_millis(2500),
            )?
            .is_some_and(|value| value == "1");
        if !booted {
            progress("ADB 已連線，等待 Android 完成開機");
            return Ok(session);
        }
        progress("Android 已開機，驗證 gfxstream Vulkan 裝置");
        let vulkan = device.adb(["shell", "cmd", "gpu", "vkjson"])?;
        let data: serde_json::Value =
            serde_json::from_str(&vulkan).context("Android 未回報有效的 Vulkan 裝置資料。")?;
        let renderer = data["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|device| device["properties"]["deviceName"].as_str())
            .find(|name| name.contains("GFXStream"))
            .context(
                "WHPX 客體沒有回報 gfxstream Vulkan 裝置。請檢查客體驅動和 Windows renderer。",
            )?;
        session.vm = VmState::Ready {
            endpoint,
            renderer: renderer.to_owned(),
            refresh_rate_hz: device
                .adb(["shell", "dumpsys", "SurfaceFlinger", "--latency"])
                .ok()
                .and_then(|report| report.lines().next()?.trim().parse::<f64>().ok())
                .filter(|period| period.is_finite() && *period > 0.0)
                .map(|period| (1_000_000_000.0 / period).round() as u32),
        };
        session.rotation = device.rotation().ok();
        Ok(session)
    }

    fn start(
        &self,
        backend: &Backend,
        config: &Config,
        progress: &mut dyn FnMut(&'static str),
    ) -> Result<Session> {
        let mut launcher = None;
        let logs = self.disk.with_extension("gfxstream-logs");
        let launch_log = logs.join("launch.log");
        if self.running_ports()?.is_none() {
            progress("檢查 WHPX 磁碟與連接埠，啟動虛擬機");
            for port in [config.adb_port, config.ssh_port] {
                TcpListener::bind((Ipv4Addr::LOCALHOST, port))
                    .with_context(|| format!("WHPX 的本機連接埠 {port} 已被使用。"))?;
            }
            fs::create_dir_all(&logs)?;
            let spec = WhpxLaunchSpec {
                crosvm: self.crosvm.clone(),
                gfxstream_directory: self.gfxstream_directory.clone(),
                angle_directory: self.angle_directory.clone(),
                disk: self.disk.clone(),
                kernel: self.kernel.clone(),
                initrd: self.initrd.clone(),
                root_partition_id: self.root_partition_id.clone(),
                name: config.instance.clone(),
                memory_mib: config.memory_mib,
                cpus: config.effective_cpus(),
                storage_gib: config.whpx_storage_gib,
                refresh_rate_hz: config.refresh_rate_hz,
                vulkan_compositor: config.vulkan_compositor,
                gles_compositor: !config.vulkan_compositor,
                adb_port: config.adb_port,
                ssh_port: config.ssh_port,
                log_directory: logs.clone(),
                guest_parameters: self.guest_parameters.clone(),
            };
            let spec_path = logs.join("launch.json");
            fs::write(&spec_path, serde_json::to_vec_pretty(&spec)?)
                .context("無法寫入 WHPX 啟動設定。")?;
            let output = File::create(&launch_log)?;
            let mut command = hidden(env::current_exe()?);
            command
                .arg("--whpx-launcher")
                .arg(&spec_path)
                .stdout(output.try_clone()?)
                .stderr(output);
            let child = command.spawn().context("無法啟動 WHPX 實例。")?;
            launcher = Some(child);
        }
        progress("等待 WHPX 客體、Android 開機及 ADB 就緒");
        if backend
            .repo
            .join("guest")
            .join("vulkan.ranchu.so")
            .is_file()
            && env::var("REDROID_DISABLE_GUEST_DEPLOY").as_deref() != Ok("1")
        {
            progress("等待 WHPX 客體 SSH 並部署內嵌 gfxstream 驅動");
            let ssh_deadline = Instant::now() + Duration::from_secs(45);
            let mut ready = false;
            while Instant::now() < ssh_deadline {
                if let Some((ssh_port, _)) = self.running_ports()?
                    && ssh_port > 0
                    && self.wait_ssh(ssh_port, ssh_deadline)?
                {
                    self.with_embed_guest_driver(backend, ssh_port, progress)?;
                    ready = true;
                    break;
                }
                thread::sleep(Duration::from_millis(300));
            }
            if !ready && !self.guest_vendor_directory.is_empty() {
                bail!("WHPX 客體的 SSH 尚未就緒，無法部署內嵌 gfxstream 驅動。");
            }
        }
        let deadline = Instant::now() + Duration::from_secs(120);
        loop {
            if let Some(child) = &mut launcher
                && let Some(exit) = child.try_wait()?
            {
                bail!(
                    "WHPX 實例在開機時結束（{exit}）。\n{}\n記錄目錄：{}",
                    fs::read_to_string(&launch_log).unwrap_or_default().trim(),
                    logs.display()
                );
            }
            let session = self.status(backend, config, progress)?;
            if session.vm.ready() {
                return Ok(session);
            }
            ensure!(
                Instant::now() < deadline,
                "等待 WHPX 的 Android／ADB 開機逾時。記錄目錄：{}",
                logs.display()
            );
            thread::sleep(Duration::from_millis(400));
        }
    }

    fn with_embed_guest_driver(
        &self,
        backend: &Backend,
        ssh_port: u16,
        progress: &mut dyn FnMut(&'static str),
    ) -> Result<()> {
        self.deploy_guest_driver(backend, ssh_port, progress)
    }

    fn stop(&self) -> Result<()> {
        let Some((ssh_port, _)) = self.running_ports()? else {
            return Ok(());
        };
        ensure!(ssh_port > 0, "WHPX 客體尚未開放 SSH。");
        let ssh = on_path("ssh.exe").context("找不到 Windows OpenSSH 用戶端。")?;
        let mut command = hidden(ssh);
        command
            .args(["-n", "-F", "none", "-p", &ssh_port.to_string(), "-i"])
            .arg(&self.ssh_identity)
            .args([
                "-o",
                "BatchMode=yes",
                "-o",
                "IdentitiesOnly=yes",
                "-o",
                "ConnectTimeout=5",
            ])
            .args(["-o", "StrictHostKeyChecking=yes", "-o"])
            .arg(format!(
                "UserKnownHostsFile=\"{}\"",
                self.ssh_known_hosts.display()
            ));
        if !self.ssh_host_key_alias.is_empty() {
            command.args(["-o", &format!("HostKeyAlias={}", self.ssh_host_key_alias)]);
        }
        let shutdown =
            run(command.args(["-l", &self.ssh_user, "127.0.0.1", "sudo -n /sbin/poweroff"]));
        let deadline = Instant::now() + Duration::from_secs(25);
        while self.running_ports()?.is_some() {
            if Instant::now() >= deadline {
                shutdown?;
                bail!("WHPX 客體尚未完成關機。");
            }
            thread::sleep(Duration::from_millis(500));
        }
        Ok(())
    }

    fn device(&self, backend: &Backend, config: &Config) -> Result<Device> {
        let (_, adb_port) = self.running_ports()?.context("WHPX 實例尚未啟動。")?;
        backend.device(config, &format!("127.0.0.1:{adb_port}"))
    }
}

fn windows_system32(relative: &str) -> Option<PathBuf> {
    let root = env::var_os("SystemRoot")?;
    let path = PathBuf::from(root)
        .join("System32")
        .join(relative.split('/').collect::<PathBuf>());
    path.is_file().then_some(path)
}

fn valid_container_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|byte| byte.is_ascii_alphanumeric())
        && name.len() <= 128
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn embedded_host_directory(backend: &Backend) -> Option<PathBuf> {
    if env::var("REDROID_USE_PROFILE_GFXSTREAM").as_deref() == Ok("1") {
        return None;
    }
    let directory = backend.repo.join("host");
    directory
        .join("gfxstream_backend.dll")
        .is_file()
        .then_some(directory)
}

pub(super) fn disk_size(config: &Config) -> Result<u64> {
    let disk = Profile::load(config)?.disk;
    ensure!(
        disk.extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("raw")),
        "WHPX 儲存擴容需要 .raw 格式的磁碟。"
    );
    let metadata = fs::metadata(&disk).context("無法讀取 WHPX 的磁碟容量。")?;
    ensure!(metadata.is_file(), "找不到 WHPX 的磁碟檔。");
    Ok(metadata.len())
}

pub(super) fn session(
    backend: &Backend,
    config: &Config,
    action: &str,
    progress: &mut dyn FnMut(&'static str),
) -> Result<Session> {
    config.validate()?;
    let profile = Profile::load(config)?.with_embedded_gfxstream(backend);
    match action {
        "up" => return profile.start(backend, config, progress),
        "restart" => {
            progress("等待 WHPX 客體正常關機");
            profile.stop()?;
            return profile.start(backend, config, progress);
        }
        "down" => {
            progress("等待 WHPX 客體正常關機");
            profile.stop()?;
        }
        "status" => progress("檢查 WHPX 與 ADB 狀態"),
        _ => bail!("WHPX 不支援實例操作 {action}。"),
    }
    profile.status(backend, config, progress)
}

pub(super) fn active_device(backend: &Backend, config: &Config) -> Result<Device> {
    Profile::load(config)?
        .with_embedded_gfxstream(backend)
        .device(backend, config)
}

#[derive(Serialize, Deserialize)]
struct WhpxLaunchSpec {
    crosvm: PathBuf,
    gfxstream_directory: PathBuf,
    angle_directory: PathBuf,
    disk: PathBuf,
    kernel: PathBuf,
    initrd: PathBuf,
    root_partition_id: String,
    name: String,
    memory_mib: u32,
    cpus: u32,
    storage_gib: Option<u32>,
    refresh_rate_hz: Option<u32>,
    vulkan_compositor: bool,
    gles_compositor: bool,
    adb_port: u16,
    ssh_port: u16,
    log_directory: PathBuf,
    guest_parameters: String,
}

pub fn run_launcher(spec_path: &Path) -> Result<()> {
    let spec: WhpxLaunchSpec = serde_json::from_slice(
        &fs::read(spec_path)
            .with_context(|| format!("無法讀取 WHPX 啟動設定 {}", spec_path.display()))?,
    )
    .context("無法解析 WHPX 啟動設定。")?;
    run_launcher_spec(&spec)
}

fn apply_vm_affinity(child: &std::process::Child, vcpus: u32) {
    if env::var("REDROID_DISABLE_CPU_AFFINITY").as_deref() == Ok("1") {
        return;
    }
    let Some(mask) = hybrid_performance_affinity_mask(vcpus) else {
        return;
    };
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::System::Threading::SetProcessAffinityMask;
    let handle = windows::Win32::Foundation::HANDLE(child.as_raw_handle());
    match unsafe { SetProcessAffinityMask(handle, mask) } {
        Ok(()) => {
            println!("WHPX crosvm restricted to hybrid performance-core threads (mask {mask:#x}).")
        }
        Err(error) => println!("無法設定 WHPX crosvm 的 CPU affinity：{error}"),
    }
}

fn hybrid_performance_affinity_mask(vcpus: u32) -> Option<usize> {
    use windows::Win32::System::SystemInformation::{
        GetLogicalProcessorInformationEx, LOGICAL_PROCESSOR_RELATIONSHIP, PROCESSOR_RELATIONSHIP,
        RelationProcessorCore,
    };
    let mut length = 0u32;
    let _ = unsafe { GetLogicalProcessorInformationEx(RelationProcessorCore, None, &mut length) };
    if length == 0 {
        return None;
    }
    let mut buffer = vec![0u8; length as usize];
    let mut returned = length;
    unsafe {
        GetLogicalProcessorInformationEx(
            RelationProcessorCore,
            Some(buffer.as_mut_ptr().cast()),
            &mut returned,
        )
    }
    .ok()?;
    let processor_size = 8 + std::mem::size_of::<PROCESSOR_RELATIONSHIP>();
    let total = returned as usize;
    let mut offset = 0usize;
    let mut cores = Vec::new();
    while offset + 8 <= total {
        let base = unsafe { buffer.as_ptr().add(offset) };
        let relationship =
            unsafe { std::ptr::read_unaligned(base as *const LOGICAL_PROCESSOR_RELATIONSHIP) };
        let size = unsafe { std::ptr::read_unaligned(base.add(4) as *const u32) } as usize;
        if size < 8 || offset + size > total {
            return None;
        }
        if relationship == RelationProcessorCore {
            if size < processor_size {
                return None;
            }
            let processor =
                unsafe { std::ptr::read_unaligned(base.add(8) as *const PROCESSOR_RELATIONSHIP) };
            if processor.GroupCount != 1 || processor.GroupMask[0].Group != 0 {
                return None;
            }
            let mask = processor.GroupMask[0].Mask;
            let mut cpus = Vec::new();
            for cpu in 0..usize::BITS as usize {
                if (mask >> cpu) & 1 != 0 {
                    cpus.push(cpu);
                }
            }
            if !cpus.is_empty() {
                cores.push(cpus);
            }
        }
        offset += size;
    }
    hybrid_performance_affinity_from_cores(&cores, vcpus)
}

fn hybrid_performance_affinity_from_cores(cores: &[Vec<usize>], vcpus: u32) -> Option<usize> {
    let has_smt = cores.iter().any(|core| core.len() > 1);
    let has_non_smt = cores.iter().any(|core| core.len() == 1);
    if !has_smt || !has_non_smt || vcpus == 0 {
        return None;
    }
    let mut p_threads = Vec::new();
    for core in cores.iter().filter(|core| core.len() > 1) {
        for &cpu in core {
            if cpu >= usize::BITS as usize - 1 {
                return None;
            }
            p_threads.push(cpu);
        }
    }
    if p_threads.len() < vcpus as usize + 2 {
        return None;
    }
    Some(
        p_threads
            .into_iter()
            .fold(0usize, |mask, cpu| mask | (1usize << cpu)),
    )
}

fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\")
        && rest.as_bytes().get(1) == Some(&b':')
    {
        return PathBuf::from(rest.to_owned());
    }
    path
}

fn resolve_existing(path: &Path) -> Result<PathBuf> {
    ensure!(
        path.is_file(),
        "Required runtime file does not exist: {}",
        path.display()
    );
    fs::canonicalize(path)
        .map(strip_verbatim)
        .with_context(|| format!("無法解析路徑：{}", path.display()))
}

fn resolve_directory(path: &Path) -> Result<PathBuf> {
    ensure!(
        path.is_dir(),
        "Required runtime directory does not exist: {}",
        path.display()
    );
    fs::canonicalize(path)
        .map(strip_verbatim)
        .with_context(|| format!("無法解析目錄：{}", path.display()))
}

fn run_launcher_spec(spec: &WhpxLaunchSpec) -> Result<()> {
    let crosvm = resolve_existing(&spec.crosvm)?;
    let renderer = resolve_directory(&spec.gfxstream_directory)?;
    let angle = resolve_directory(&spec.angle_directory)?;
    let disk = resolve_existing(&spec.disk)?;
    let kernel = resolve_existing(&spec.kernel)?;
    let initrd = resolve_existing(&spec.initrd)?;
    for file in [
        renderer.join("gfxstream_backend.dll"),
        angle.join("libEGL.dll"),
        angle.join("libGLESv2.dll"),
    ] {
        ensure!(
            file.is_file(),
            "Required runtime file does not exist: {}",
            file.display()
        );
    }
    ensure!(
        !spec.root_partition_id.trim().is_empty(),
        "WHPX root_partition_id 不可為空。"
    );
    ensure!(
        spec.adb_port == 0 || spec.adb_port != spec.ssh_port,
        "SSH and ADB need different loopback ports."
    );
    let log_string = spec.log_directory.to_string_lossy().into_owned();
    ensure!(
        !log_string.contains(','),
        "Choose a log directory without commas because crosvm uses comma-separated serial options."
    );
    let log_path = if spec.log_directory.is_absolute() {
        spec.log_directory.clone()
    } else {
        env::current_dir()?.join(&spec.log_directory)
    };
    fs::create_dir_all(&log_path).context("無法建立 WHPX 記錄目錄。")?;

    let gpu = "backend=gfxstream,vulkan=true,wsi=vk,max-num-displays=1,egl=true,gles=true,glx=false,surfaceless=false,context-types=gfxstream-vulkan:gfxstream-gles,displays=[[hidden=true]]";
    let mut kernel_args = format!(
        "root=PARTUUID={} ro rootwait console=ttyS0,115200 drm_kms_helper.fbdev_emulation=0 {}",
        spec.root_partition_id, spec.guest_parameters
    );
    // crosvm's Windows virtio-input worker busy-loops on its non-blocking StreamChannel
    // when the guest virtio_input driver binds. This frontend injects keyboard/mouse via
    // scrcpy/ADB instead, so keep the unused driver unloaded to avoid burning a host core.
    let virtio_input_blacklisted = spec
        .guest_parameters
        .split_whitespace()
        .filter_map(|arg| arg.strip_prefix("module_blacklist="))
        .flat_map(|list| list.split(','))
        .any(|module| module == "virtio_input");
    if !virtio_input_blacklisted {
        kernel_args.push_str(" module_blacklist=virtio_input");
    }
    if let Some(hz) = spec.refresh_rate_hz {
        kernel_args.push_str(&format!(" androidboot.redroid_fps={hz}"));
    }
    if spec.vulkan_compositor && spec.gles_compositor {
        bail!("Choose either Vulkan or GLES for the Android compositor.");
    }
    if spec.vulkan_compositor {
        kernel_args.push_str(" androidboot.redroid_render_engine=vulkan");
    } else if spec.gles_compositor {
        kernel_args.push_str(" androidboot.redroid_render_engine=gles");
    }
    let serial = format!(
        "hardware=serial,type=file,num=1,path={},console=true",
        log_path.join("serial.log").display()
    );
    let mut args: Vec<OsString> = vec![
        "--log-level".into(),
        "info,devices::virtio::input=off,devices::serial=off".into(),
        "run-mp".into(),
        "--logs-directory".into(),
        log_path.clone().into_os_string(),
        "--name".into(),
        spec.name.clone().into(),
        "--host-guid".into(),
        spec.name.clone().into(),
        "--hypervisor".into(),
        "whpx".into(),
        "--mem".into(),
        spec.memory_mib.to_string().into(),
        "--cpus".into(),
        spec.cpus.to_string().into(),
        "--gpu".into(),
        gpu.into(),
    ];
    if disk.to_string_lossy().contains(',') {
        // Comma is the --block key=value separator; keep the legacy flag for
        // unusual disk paths rather than failing to parse the device.
        args.push("--rwdisk".into());
        args.push(disk.clone().into_os_string());
    } else {
        args.push("--block".into());
        args.push(
            format!(
                "path={},sparse=true,block-size=512,direct=false,lock=true",
                disk.display()
            )
            .into(),
        );
    }
    args.extend([
        "--initrd".into(),
        initrd.into_os_string(),
        "--params".into(),
        kernel_args.trim().to_owned().into(),
        "--serial".into(),
        serial.into(),
        kernel.into_os_string(),
    ]);

    let mut lock_name = disk.as_os_str().to_os_string();
    lock_name.push(".redroid.lock");
    let mut lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .share_mode(1)
        .open(Path::new(&lock_name))
        .context("無法建立 WHPX 磁碟鎖定檔。")?;

    if let Some(size) = spec.storage_gib {
        ensure!(
            disk.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("raw")),
            "Storage expansion requires a .raw disk image."
        );
        let mut disk_file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&disk)
            .with_context(|| format!("無法開啟 WHPX 磁碟 {}", disk.display()))?;
        let mut magic = [0u8; 4];
        let read = disk_file.read(&mut magic)?;
        ensure!(
            !(read == 4 && magic == [0x51, 0x46, 0x49, 0xfb]),
            "Storage expansion does not support QCOW disk images."
        );
        let requested = u64::from(size) * 1024 * 1024 * 1024;
        let current = disk_file.metadata()?.len();
        ensure!(
            requested >= current,
            "The requested storage capacity is smaller than the current disk image."
        );
        if requested > current {
            disk_file.set_len(requested)?;
            disk_file.sync_all()?;
            println!("WHPX raw disk expanded to {size} GiB.");
        }
    }

    lock.set_len(0)?;
    lock.seek(SeekFrom::Start(0))?;
    write!(lock, "{} {}", spec.ssh_port, spec.adb_port)?;
    lock.flush()?;

    let mut command = hidden(&crosvm);
    // The RT-capable Mesa gfxstream guest uses standard synchronous Vulkan replies,
    // so leave ANDROID_GFXSTREAM_IKA_261116 unset for this guest ABI.
    command
        .current_dir(crosvm.parent().context("找不到 crosvm 目錄。")?)
        .envs([
            ("ANDROID_GFXSTREAM_EGL", "1"),
            ("ANGLE_DEFAULT_PLATFORM", "vulkan"),
        ]);
    let mut path = OsString::new();
    path.push(renderer.as_os_str());
    path.push(";");
    path.push(angle.as_os_str());
    path.push(";");
    if let Some(existing) = env::var_os("PATH") {
        path.push(existing);
    }
    command.env("PATH", path);
    if spec.adb_port != 0 {
        command.env("REDROID_ADB_FORWARD_PORT", spec.adb_port.to_string());
    } else {
        command.env_remove("REDROID_ADB_FORWARD_PORT");
    }
    if spec.ssh_port != 0 {
        command.env("REDROID_SSH_FORWARD_PORT", spec.ssh_port.to_string());
    } else {
        command.env_remove("REDROID_SSH_FORWARD_PORT");
    }
    command.args(&args);
    let mut child = command.spawn().context("無法啟動 crosvm。")?;
    apply_vm_affinity(&child, spec.cpus);
    println!(
        "Started {} (PID {}). Logs are in {}.",
        spec.name,
        child.id(),
        log_path.display()
    );
    let status = child.wait().context("等待 crosvm 結束失敗。")?;
    ensure!(
        status.success(),
        "crosvm exited with code {}.",
        status.code().unwrap_or(-1)
    );
    drop(lock);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whpx_profile_roundtrip_and_validation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let profile_path = dir.path().join("profile.json");
        for name in [
            "crosvm.exe",
            "disk.raw",
            "kernel",
            "initrd",
            "key",
            "known_hosts",
        ] {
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
            root_partition_id: "partition-id".into(),
            guest_parameters: "debug=1".into(),
            ssh_user: "redroid".into(),
            ssh_identity: "key".into(),
            ssh_known_hosts: "known_hosts".into(),
            ssh_host_key_alias: "[127.0.0.1]:15729".into(),
            guest_vendor_directory: "/opt/gfxstream-vendor".into(),
            guest_container: "redroid".into(),
        };
        profile.write(&profile_path)?;
        let read = WhpxProfile::read(&profile_path)?;
        assert_eq!(read.disk, profile.disk);
        assert_eq!(read.guest_vendor_directory, "/opt/gfxstream-vendor");
        read.validate(&profile_path)?;
        let resolved = read.resolve(&profile_path)?;
        assert_eq!(resolved.disk, dir.path().join("disk.raw"));
        assert_eq!(resolved.guest_container, "redroid");
        let mut bad = read.clone();
        bad.guest_container = "bad name".into();
        assert!(bad.validate(&profile_path).is_err());
        Ok(())
    }

    #[test]
    fn quotes_shell_values_and_validates_container_names() {
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
        assert!(valid_container_name("redroid-gfxstream.minigbm_1"));
        assert!(!valid_container_name(""));
        assert!(!valid_container_name("-bad"));
        assert!(!valid_container_name("bad name"));
    }

    #[test]
    fn selects_smt_performance_cores_only_on_hybrid_cpus() {
        let hybrid = [vec![0, 1], vec![2, 3], vec![4], vec![5]];
        assert_eq!(
            hybrid_performance_affinity_from_cores(&hybrid, 2),
            Some(0b1111)
        );
        // Require two spare threads for renderer/device workers.
        assert_eq!(hybrid_performance_affinity_from_cores(&hybrid, 3), None);
        let homogeneous_smt = [vec![0, 1], vec![2, 3]];
        assert_eq!(homogeneous_smt.len(), 2);
        assert_eq!(
            hybrid_performance_affinity_from_cores(&homogeneous_smt, 1),
            None
        );
        let homogeneous_cores = [vec![0], vec![1], vec![2], vec![3]];
        assert_eq!(
            hybrid_performance_affinity_from_cores(&homogeneous_cores, 1),
            None
        );
    }
}

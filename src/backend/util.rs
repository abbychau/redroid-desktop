use super::on_path;
use anyhow::{Context, Result, bail, ensure};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

pub(super) fn decode_output(bytes: &[u8]) -> String {
    let utf16 = bytes.starts_with(&[0xff, 0xfe])
        || bytes
            .iter()
            .skip(1)
            .step_by(2)
            .filter(|&&byte| byte == 0)
            .count()
            > bytes.len() / 8;
    if utf16 {
        let start = if bytes.starts_with(&[0xff, 0xfe]) {
            2
        } else {
            0
        };
        let mut units = Vec::with_capacity((bytes.len() - start) / 2);
        let mut index = start;
        while index + 1 < bytes.len() {
            units.push(u16::from_le_bytes([bytes[index], bytes[index + 1]]));
            index += 2;
        }
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

pub(super) fn capture_command(command: &mut Command) -> Result<(bool, String)> {
    // Descendants can inherit redirected pipes and keep them open after the
    // command exits, so capture through a regular temporary file.
    let mut output = tempfile::tempfile().context("無法建立命令輸出檔。")?;
    let status = command
        .stdout(output.try_clone()?)
        .stderr(output.try_clone()?)
        .status()
        .with_context(|| format!("無法啟動 {}。", command.get_program().to_string_lossy()))?;
    output.seek(SeekFrom::Start(0))?;
    let mut bytes = Vec::new();
    output.read_to_end(&mut bytes)?;
    Ok((status.success(), decode_output(&bytes).trim().to_owned()))
}

pub(super) fn capture_command_timeout(
    command: &mut Command,
    timeout: Duration,
) -> Result<Option<(bool, String)>> {
    capture_command_timeout_with_input(command, None, timeout)
}

pub(super) fn capture_command_timeout_input(
    command: &mut Command,
    input: &[u8],
    timeout: Duration,
) -> Result<Option<(bool, String)>> {
    capture_command_timeout_with_input(command, Some(input), timeout)
}

fn capture_command_timeout_with_input(
    command: &mut Command,
    input: Option<&[u8]>,
    timeout: Duration,
) -> Result<Option<(bool, String)>> {
    // vhost-user/slirp forwards accept TCP before the guest service is
    // ready, which can leave ssh/adb clients waiting on a handshake for seconds.
    // Bound probes so a caller can retry instead of stalling boot detection.
    let mut output = tempfile::tempfile().context("無法建立命令輸出檔。")?;
    if let Some(input) = input {
        let mut stdin = tempfile::tempfile().context("無法建立命令輸入檔。")?;
        stdin.write_all(input)?;
        stdin.seek(SeekFrom::Start(0))?;
        command.stdin(Stdio::from(stdin));
    }
    let mut child = command
        .stdout(output.try_clone()?)
        .stderr(output.try_clone()?)
        .spawn()
        .with_context(|| format!("無法啟動 {}。", command.get_program().to_string_lossy()))?;
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(status) = child.try_wait()? {
            output.seek(SeekFrom::Start(0))?;
            let mut bytes = Vec::new();
            output.read_to_end(&mut bytes)?;
            return Ok(Some((
                status.success(),
                decode_output(&bytes).trim().to_owned(),
            )));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Ok(None);
        }
        thread::sleep(Duration::from_millis(20));
    }
}

fn certutil_exe() -> Result<PathBuf> {
    if let Some(root) = std::env::var_os("SystemRoot") {
        let path = PathBuf::from(root).join("System32").join("certutil.exe");
        if path.is_file() {
            return Ok(path);
        }
    }
    on_path("certutil.exe").context("找不到 Windows 內建的 certutil.exe。")
}

pub(super) fn file_sha256(path: &Path) -> Result<String> {
    let mut command = super::hidden(certutil_exe()?);
    command.args(["-hashfile"]).arg(path).arg("SHA256");
    let (ok, log) = capture_command(&mut command)?;
    ensure!(ok, "certutil 無法計算 SHA-256。\n{log}");
    for line in log.lines() {
        let token: String = line.chars().filter(|c| !c.is_whitespace()).collect();
        if token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Ok(token.to_ascii_lowercase());
        }
    }
    bail!("無法解析 certutil 的 SHA-256 輸出。\n{log}");
}

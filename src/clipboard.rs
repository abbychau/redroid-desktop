use anyhow::{Context, Result, bail, ensure};
use std::ptr;
use std::thread;
use std::time::Duration;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::System::Ole::CF_UNICODETEXT;

const HELPER_DEX: &[u8] = include_bytes!("../assets/redroid-clipboard.dex");
pub const MAX_TEXT_BYTES: usize = 256 * 1024;

pub fn helper_dex() -> &'static [u8] {
    HELPER_DEX
}

pub fn helper_remote_path() -> String {
    format!(
        "/data/local/tmp/redroid-clipboard-{:016x}.dex",
        fnv1a64(HELPER_DEX)
    )
}

pub fn helper_command(action: &str) -> String {
    format!(
        "CLASSPATH={} app_process /system/bin ClipboardTool {}",
        helper_remote_path(),
        action
    )
}

pub fn has_helper_response(output: &str) -> bool {
    output.lines().map(str::trim).any(|line| {
        ["CLIPGET:", "CLIPNONE", "CLIPERR:", "CLIPSET:"]
            .iter()
            .any(|prefix| line.starts_with(prefix))
    })
}

pub fn encode_set_input(text: &str) -> Result<String> {
    ensure!(!text.is_empty(), "沒有可傳送的剪貼簿文字。");
    ensure!(
        text.len() <= MAX_TEXT_BYTES,
        "剪貼簿文字太大（{} 位元組，上限 {} 位元組）。",
        text.len(),
        MAX_TEXT_BYTES
    );
    Ok(encode_base64(text.as_bytes()))
}

pub fn parse_get_output(output: &str) -> Result<Option<String>> {
    for line in output.lines().map(str::trim) {
        if let Some(error) = line.strip_prefix("CLIPERR:") {
            bail!("Android 剪貼簿輔助程序回報錯誤：{}", error.trim());
        }
        if line == "CLIPNONE" {
            return Ok(None);
        }
        if let Some(payload) = line.strip_prefix("CLIPGET:") {
            let bytes =
                decode_base64(payload.trim()).context("Android 剪貼簿回傳的 base64 無效。")?;
            let text = String::from_utf8(bytes).context("Android 剪貼簿文字不是有效的 UTF-8。")?;
            return Ok(Some(text));
        }
    }
    bail!("Android 剪貼簿輔助程序未回傳結果。\n{}", output.trim())
}

pub fn parse_set_output(output: &str) -> Result<()> {
    for line in output.lines().map(str::trim) {
        if let Some(error) = line.strip_prefix("CLIPERR:") {
            bail!("Android 剪貼簿輔助程序回報錯誤：{}", error.trim());
        }
        if line == "CLIPSET:1" {
            return Ok(());
        }
        if line == "CLIPSET:0" {
            bail!("Android 未接受剪貼簿內容。");
        }
    }
    bail!("Android 剪貼簿輔助程序未確認寫入結果。\n{}", output.trim())
}

pub fn read_windows_text(owner: HWND) -> Result<Option<String>> {
    let _clipboard = open_clipboard(owner)?;
    if unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32) }.is_err() {
        return Ok(None);
    }
    let handle = unsafe { GetClipboardData(CF_UNICODETEXT.0 as u32) }
        .context("無法讀取 Windows 剪貼簿文字。")?;
    let memory = HGLOBAL(handle.0);
    let pointer = unsafe { GlobalLock(memory) } as *const u16;
    if pointer.is_null() {
        bail!("無法鎖定 Windows 剪貼簿記憶體。");
    }
    let capacity = unsafe { GlobalSize(memory) } / 2;
    let mut units = Vec::new();
    if capacity > 0 {
        unsafe {
            for index in 0..capacity {
                let unit = *pointer.add(index);
                if unit == 0 {
                    break;
                }
                units.push(unit);
            }
        }
    }
    let _ = unsafe { GlobalUnlock(memory) };
    Ok(Some(String::from_utf16_lossy(&units)))
}

pub fn write_windows_text(owner: HWND, text: &str) -> Result<()> {
    ensure!(!text.is_empty(), "沒有可寫入 Windows 剪貼簿的文字。");
    ensure!(
        text.len() <= MAX_TEXT_BYTES,
        "剪貼簿文字太大（{} 位元組，上限 {} 位元組）。",
        text.len(),
        MAX_TEXT_BYTES
    );
    let wide: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let byte_len = wide.len() * std::mem::size_of::<u16>();
    let _clipboard = open_clipboard(owner)?;
    unsafe { EmptyClipboard() }.context("無法清空 Windows 剪貼簿。")?;
    let memory = unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_len) }
        .context("無法配置 Windows 剪貼簿記憶體。")?;
    let pointer = unsafe { GlobalLock(memory) } as *mut u16;
    if pointer.is_null() {
        let _ = unsafe { GlobalFree(Some(memory)) };
        bail!("無法鎖定 Windows 剪貼簿記憶體。");
    }
    unsafe { ptr::copy_nonoverlapping(wide.as_ptr(), pointer, wide.len()) };
    let _ = unsafe { GlobalUnlock(memory) };
    if let Err(error) = unsafe { SetClipboardData(CF_UNICODETEXT.0 as u32, Some(HANDLE(memory.0))) }
    {
        let _ = unsafe { GlobalFree(Some(memory)) };
        return Err(error).context("無法寫入 Windows 剪貼簿。");
    }
    Ok(())
}

struct ClipboardOpen;

impl Drop for ClipboardOpen {
    fn drop(&mut self) {
        let _ = unsafe { CloseClipboard() };
    }
}

fn open_clipboard(owner: HWND) -> Result<ClipboardOpen> {
    let mut last_error = None;
    for attempt in 0..10 {
        match unsafe { OpenClipboard(Some(owner)) } {
            Ok(()) => return Ok(ClipboardOpen),
            Err(error) => {
                last_error = Some(error);
                if attempt < 9 {
                    thread::sleep(Duration::from_millis(10));
                }
            }
        }
    }
    Err(last_error
        .map(anyhow::Error::from)
        .unwrap_or_else(|| anyhow::anyhow!("OpenClipboard failed"))
        .context("無法開啟 Windows 剪貼簿。"))
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in bytes {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

const BASE64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn encode_base64(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let first = chunk[0];
        let second = chunk.get(1).copied().unwrap_or(0);
        let third = chunk.get(2).copied().unwrap_or(0);
        output.push(BASE64[(first >> 2) as usize] as char);
        output.push(BASE64[(((first & 0x03) << 4) | (second >> 4)) as usize] as char);
        output.push(if chunk.len() > 1 {
            BASE64[(((second & 0x0f) << 2) | (third >> 6)) as usize] as char
        } else {
            '='
        });
        output.push(if chunk.len() > 2 {
            BASE64[(third & 0x3f) as usize] as char
        } else {
            '='
        });
    }
    output
}

pub fn decode_base64(text: &str) -> Result<Vec<u8>> {
    let bytes: Vec<u8> = text
        .bytes()
        .filter(|byte| !byte.is_ascii_whitespace())
        .collect();
    ensure!(bytes.len().is_multiple_of(4), "Base64 長度不是 4 的倍數。");
    let mut output = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let padding = chunk.iter().rev().take_while(|&&byte| byte == b'=').count();
        ensure!(padding <= 2, "Base64 填補字元無效。");
        let mut values = [0u8; 4];
        for (index, &byte) in chunk.iter().enumerate() {
            if byte == b'=' {
                ensure!(index >= 4 - padding, "Base64 填補字元位置無效。");
            } else {
                values[index] = base64_value(byte)?;
            }
        }
        output.push((values[0] << 2) | (values[1] >> 4));
        if padding < 2 {
            output.push((values[1] << 4) | (values[2] >> 2));
        }
        if padding < 1 {
            output.push((values[2] << 6) | values[3]);
        }
    }
    Ok(output)
}

fn base64_value(byte: u8) -> Result<u8> {
    match byte {
        b'A'..=b'Z' => Ok(byte - b'A'),
        b'a'..=b'z' => Ok(byte - b'a' + 26),
        b'0'..=b'9' => Ok(byte - b'0' + 52),
        b'+' => Ok(62),
        b'/' => Ok(63),
        _ => bail!("Base64 含無效字元。"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_roundtrips_known_vectors_and_unicode() -> Result<()> {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(
            encode_base64("Hello 世界 😀".as_bytes()),
            "SGVsbG8g5LiW55WMIPCfmIA="
        );
        for sample in ["", "a", "ab", "abc", "Hello 世界 😀\nline2", "\0binary?"] {
            let encoded = encode_base64(sample.as_bytes());
            let decoded = decode_base64(&encoded)?;
            assert_eq!(decoded, sample.as_bytes());
        }
        assert!(decode_base64("Zg=").is_err());
        assert!(decode_base64("Z===").is_err());
        assert!(decode_base64("Zg!!").is_err());
        Ok(())
    }

    #[test]
    fn parses_helper_get_and_set_responses() -> Result<()> {
        let text = "剪貼簿 clipboard 😀";
        let output = format!("warning\nCLIPGET:{}\n", encode_base64(text.as_bytes()));
        assert_eq!(parse_get_output(&output)?, Some(text.to_owned()));
        assert_eq!(parse_get_output("CLIPNONE\n")?, None);
        assert!(parse_get_output("CLIPERR:SecurityException: denied\n").is_err());
        assert!(parse_get_output("unexpected").is_err());
        assert!(parse_set_output("CLIPSET:1\n").is_ok());
        assert!(parse_set_output("CLIPSET:0\n").is_err());
        assert!(parse_set_output("CLIPERR:denied\n").is_err());
        assert!(has_helper_response("CLIPGET:QQ=="));
        assert!(has_helper_response("CLIPERR:denied"));
        assert!(!has_helper_response("Error: Unable to open class file"));
        Ok(())
    }

    #[test]
    fn set_input_validates_size_and_encodes() -> Result<()> {
        assert!(encode_set_input("").is_err());
        let oversize = "x".repeat(MAX_TEXT_BYTES + 1);
        assert!(encode_set_input(&oversize).is_err());
        let encoded = encode_set_input("Hello 世界")?;
        assert_eq!(decode_base64(&encoded)?, "Hello 世界".as_bytes());
        let path = helper_remote_path();
        assert!(path.starts_with("/data/local/tmp/redroid-clipboard-"));
        assert!(path.ends_with(".dex"));
        assert!(helper_dex().len() > 1024);
        Ok(())
    }
}

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod backend;
mod clipboard;
mod desktop;
mod diagnostics;
mod instances;
mod mirror;
mod package;
mod payload;
mod sidecar;

use anyhow::{Context, Result, bail, ensure};
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

fn main() {
    let mut args = std::env::args_os();
    let _program = args.next();
    match args.next().as_deref() {
        Some(flag) if flag == "--whpx-launcher" => {
            let result = match args.next() {
                Some(path) => backend::run_whpx_launcher(std::path::Path::new(&path)),
                None => Err(anyhow::anyhow!("WHPX launcher 缺少設定檔路徑。")),
            };
            if let Err(error) = result {
                eprintln!("{error:#}");
                std::process::exit(1);
            }
            return;
        }
        Some(flag) if flag == "--payload-root" => {
            match payload::root() {
                Ok(path) => println!("{}", path.display()),
                Err(error) => {
                    eprintln!("{error:#}");
                    std::process::exit(1);
                }
            }
            return;
        }
        Some(flag) if flag == "--extract-payload" => {
            let Some(directory) = args.next() else {
                eprintln!("--extract-payload 需要輸出目錄。");
                std::process::exit(1);
            };
            if args.next().is_some() {
                eprintln!("--extract-payload 只能指定一個輸出目錄。");
                std::process::exit(1);
            }
            if let Err(error) = payload::extract_to(std::path::Path::new(&directory)) {
                eprintln!("{error:#}");
                std::process::exit(1);
            }
            return;
        }
        Some(flag) if flag == "--generate-sidecar-key" => {
            let result = (|| -> Result<()> {
                let prefix = args
                    .next()
                    .context("--generate-sidecar-key 需要輸出檔案前綴。")?;
                ensure!(
                    args.next().is_none(),
                    "--generate-sidecar-key 只能指定一個輸出前綴。"
                );
                generate_sidecar_key(Path::new(&prefix))
            })();
            exit_on_cli_error(result);
            return;
        }
        Some(flag) if flag == "--sign-sidecar-manifest" => {
            exit_on_cli_error(sign_sidecar_manifest_cli(args));
            return;
        }
        Some(flag) if flag == "--verify-sidecar-manifest" => {
            exit_on_cli_error(verify_sidecar_manifest_cli(args));
            return;
        }
        _ => {}
    }
    if let Err(error) = desktop::run() {
        desktop::startup_error(error);
    }
}

fn exit_on_cli_error(result: Result<()>) {
    if let Err(error) = result {
        eprintln!("{error:#}");
        std::process::exit(1);
    }
}

fn append_file_suffix(prefix: &Path, suffix: &str) -> PathBuf {
    let mut name = prefix.as_os_str().to_os_string();
    name.push(suffix);
    PathBuf::from(name)
}

fn generate_sidecar_key(prefix: &Path) -> Result<()> {
    ensure!(!prefix.as_os_str().is_empty(), "輸出檔案前綴不可為空。");
    let key_path = append_file_suffix(prefix, ".key");
    let public_path = append_file_suffix(prefix, ".pub");
    ensure!(
        !key_path.exists() && !public_path.exists(),
        "金鑰檔已存在，請選擇新的輸出路徑前綴：{}",
        prefix.display()
    );
    let (private, public) = sidecar::generate_sidecar_keypair()?;
    if let Some(parent) = key_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)
            .with_context(|| format!("無法建立金鑰目錄 {}", parent.display()))?;
    }
    let mut key_file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&key_path)
        .with_context(|| format!("無法建立私鑰檔 {}", key_path.display()))?;
    writeln!(key_file, "{private}")?;
    key_file.sync_all()?;
    let mut public_file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&public_path)
        .with_context(|| format!("無法建立公開金鑰檔 {}", public_path.display()))?;
    writeln!(public_file, "{public}")?;
    public_file.sync_all()?;
    println!("Private signing key: {}", key_path.display());
    println!("Public verification key: {}", public_path.display());
    println!("Embed public key with REDROID_SIDECAR_PUBLIC_KEY={public}");
    Ok(())
}

fn sign_sidecar_manifest_cli(mut args: impl Iterator<Item = OsString>) -> Result<()> {
    let mut manifest_path: Option<PathBuf> = None;
    let mut key_file: Option<PathBuf> = None;
    let mut key_hex: Option<String> = None;
    while let Some(arg) = args.next() {
        match arg.to_string_lossy().as_ref() {
            "--key-file" => {
                key_file = Some(PathBuf::from(
                    args.next().context("--key-file 需要私鑰檔路徑。")?,
                ));
            }
            "--key" => {
                key_hex = Some(
                    args.next()
                        .context("--key 需要十六進位私鑰。")?
                        .to_string_lossy()
                        .into_owned(),
                );
            }
            value if value.starts_with("--") => bail!("未知參數：{value}"),
            value if manifest_path.is_none() => {
                manifest_path = Some(PathBuf::from(value));
            }
            value => bail!("多餘的參數：{value}"),
        }
    }
    let manifest_path = manifest_path.context(
        "用法：--sign-sidecar-manifest <sidecars.json> (--key-file <keyfile> | --key <hex>)",
    )?;
    let private_key = match (key_file, key_hex) {
        (Some(path), None) => fs::read_to_string(&path)
            .with_context(|| format!("無法讀取私鑰檔 {}", path.display()))?
            .trim()
            .to_owned(),
        (None, Some(key)) => key,
        (Some(_), Some(_)) => bail!("--key-file 與 --key 只能擇一使用。"),
        (None, None) => bail!("需要 --key-file 或 --key 指定 Ed25519 私鑰。"),
    };
    let bytes = fs::read(&manifest_path)
        .with_context(|| format!("無法讀取 manifest {}", manifest_path.display()))?;
    let mut manifest: sidecar::SidecarManifest = serde_json::from_slice(&bytes)
        .with_context(|| format!("無法解析 manifest {}", manifest_path.display()))?;
    manifest.signature.clear();
    manifest.validate()?;
    let public = sidecar::sign_manifest(&mut manifest, &private_key)?;
    sidecar::verify_manifest_signature(&manifest, &public)?;
    let mut output = serde_json::to_vec_pretty(&manifest)?;
    output.push(b'\n');
    fs::write(&manifest_path, output)
        .with_context(|| format!("無法寫入已簽章的 manifest {}", manifest_path.display()))?;
    println!(
        "已簽署 {}（Ed25519 公開金鑰 {}）。",
        manifest_path.display(),
        public
    );
    Ok(())
}

fn verify_sidecar_manifest_cli(mut args: impl Iterator<Item = OsString>) -> Result<()> {
    let mut manifest_path: Option<PathBuf> = None;
    let mut public_key: Option<String> = None;
    let mut public_key_file: Option<PathBuf> = None;
    while let Some(arg) = args.next() {
        match arg.to_string_lossy().as_ref() {
            "--public-key" => {
                public_key = Some(
                    args.next()
                        .context("--public-key 需要十六進位公開金鑰。")?
                        .to_string_lossy()
                        .into_owned(),
                );
            }
            "--public-key-file" => {
                public_key_file = Some(PathBuf::from(
                    args.next()
                        .context("--public-key-file 需要公開金鑰檔路徑。")?,
                ));
            }
            value if value.starts_with("--") => bail!("未知參數：{value}"),
            value if manifest_path.is_none() => {
                manifest_path = Some(PathBuf::from(value));
            }
            value => bail!("多餘的參數：{value}"),
        }
    }
    let manifest_path = manifest_path.context(
        "用法：--verify-sidecar-manifest <sidecars.json> [--public-key <hex> | --public-key-file <pubfile>]",
    )?;
    let public_key = match (public_key, public_key_file) {
        (Some(key), None) => key,
        (None, Some(path)) => fs::read_to_string(&path)
            .with_context(|| format!("無法讀取公開金鑰檔 {}", path.display()))?
            .trim()
            .to_owned(),
        (Some(_), Some(_)) => bail!("--public-key 與 --public-key-file 只能擇一使用。"),
        (None, None) => sidecar::embedded_public_key()?.context(
            "此執行檔未內嵌 sidecar 公開金鑰；請提供 --public-key 或 --public-key-file。",
        )?,
    };
    let bytes = fs::read(&manifest_path)
        .with_context(|| format!("無法讀取 manifest {}", manifest_path.display()))?;
    let manifest: sidecar::SidecarManifest = serde_json::from_slice(&bytes)
        .with_context(|| format!("無法解析 manifest {}", manifest_path.display()))?;
    manifest.validate()?;
    sidecar::verify_manifest_signature(&manifest, &public_key)?;
    println!("簽章有效：{}", manifest_path.display());
    Ok(())
}

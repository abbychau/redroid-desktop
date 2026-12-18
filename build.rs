use std::collections::BTreeMap;
use std::env;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

const REQUIRED_ARTIFACTS: &[&str] = &[
    "host/gfxstream_backend.dll",
    "guest/vulkan.ranchu.so",
    "guest/gfxstream-rt-probe",
];

fn main() {
    if let Err(error) = run() {
        panic!("無法建立內嵌執行期 payload：{error}");
    }
}

fn add_file(
    files: &mut BTreeMap<String, PathBuf>,
    name: String,
    path: PathBuf,
) -> Result<(), String> {
    if files.insert(name.clone(), path).is_some() {
        return Err(format!("payload 檔名重複：{name}"));
    }
    Ok(())
}

fn collect_recursive(
    dir: &Path,
    prefix: &str,
    files: &mut BTreeMap<String, PathBuf>,
) -> Result<(), String> {
    println!("cargo:rerun-if-changed={}", dir.display());
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|error| format!("無法讀取 {}：{error}", dir.display()))?
        .map(|entry| entry.map_err(|error| format!("無法讀取 {}：{error}", dir.display())))
        .collect::<Result<_, _>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == ".DS_Store" || name.ends_with(".orig") {
            continue;
        }
        let metadata =
            fs::metadata(&path).map_err(|error| format!("無法讀取 {}：{error}", path.display()))?;
        let entry_name = if prefix.is_empty() {
            name.into_owned()
        } else {
            format!("{prefix}/{name}")
        };
        if metadata.is_dir() {
            collect_recursive(&path, &entry_name, files)?;
        } else if metadata.is_file() {
            println!("cargo:rerun-if-changed={}", path.display());
            add_file(files, entry_name, path)?;
        }
    }
    Ok(())
}

fn file_options() -> SimpleFileOptions {
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .last_modified_time(zip::DateTime::from_date_and_time(1980, 1, 1, 0, 0, 0).unwrap())
        .unix_permissions(0o644)
}

fn hash_bytes(hash: &mut u64, bytes: &[u8]) {
    for &byte in bytes {
        *hash ^= u64::from(byte);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

fn run() -> Result<(), String> {
    println!("cargo:rerun-if-changed=assets/redroid.rc");
    println!("cargo:rerun-if-changed=assets/redroid.ico");
    println!("cargo:rerun-if-changed=assets/redroid.manifest");
    embed_resource::compile_for_everything("assets/redroid.rc", embed_resource::NONE)
        .manifest_required()
        .map_err(|error| format!("無法嵌入 reDroid 圖示與 manifest：{error}"))?;
    println!("cargo:rerun-if-env-changed=REDROID_PAYLOAD_DIR");
    println!("cargo:rerun-if-env-changed=REDROID_ALLOW_INCOMPLETE_PAYLOAD");
    println!("cargo:rerun-if-env-changed=REDROID_SIDECAR_MANIFEST_URL");
    println!("cargo:rerun-if-env-changed=REDROID_SIDECAR_PUBLIC_KEY");
    println!("cargo:rerun-if-env-changed=REDROID_SIDECAR_PUBLIC_KEY_FILE");
    let mut public_key = env::var("REDROID_SIDECAR_PUBLIC_KEY").ok();
    if public_key.is_none()
        && let Some(path) = env::var_os("REDROID_SIDECAR_PUBLIC_KEY_FILE")
    {
        println!("cargo:rerun-if-changed={}", Path::new(&path).display());
        public_key = Some(
            fs::read_to_string(&path)
                .map_err(|error| {
                    format!(
                        "無法讀取 sidecar 公開金鑰檔 {}：{error}",
                        Path::new(&path).display()
                    )
                })?
                .trim()
                .to_owned(),
        );
    }
    if let Some(key) = public_key {
        let key = key.trim().to_ascii_lowercase();
        if !key.is_empty() {
            if key.len() != 64 || !key.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err(
                    "REDROID_SIDECAR_PUBLIC_KEY 格式無效：需為 64 個十六進位字元（Ed25519 公開金鑰）。"
                        .into(),
                );
            }
            println!("cargo:rustc-env=REDROID_SIDECAR_PUBLIC_KEY={key}");
        }
    }

    let manifest_dir =
        PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").ok_or("找不到 CARGO_MANIFEST_DIR")?);
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").ok_or("找不到 OUT_DIR")?);
    let mut files = BTreeMap::new();

    let payload_dir = env::var_os("REDROID_PAYLOAD_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest_dir.join("payload"));
    println!("cargo:rerun-if-changed={}", payload_dir.display());
    if payload_dir.is_dir() {
        collect_recursive(&payload_dir, "", &mut files)?;
    } else {
        println!(
            "cargo:warning=找不到 {}，分發程式將沒有內嵌 WHPX host／guest 成品；請先執行 scripts/build-runtime-payload.sh。",
            payload_dir.display()
        );
    }

    let missing: Vec<_> = REQUIRED_ARTIFACTS
        .iter()
        .copied()
        .filter(|name| !files.contains_key(*name))
        .collect();
    if !missing.is_empty() {
        let message = format!(
            "payload 缺少預編譯的二進位檔：{}。請在 WSL2 執行 scripts/build-runtime-payload.sh，或設定 REDROID_PAYLOAD_DIR。",
            missing.join(", ")
        );
        if env::var("PROFILE").as_deref() == Ok("release")
            && env::var_os("REDROID_ALLOW_INCOMPLETE_PAYLOAD").is_none()
        {
            return Err(message);
        }
        println!("cargo:warning={message}");
    }

    let zip_path = out_dir.join("payload.zip");
    let file = File::create(&zip_path)
        .map_err(|error| format!("無法建立 {}：{error}", zip_path.display()))?;
    let mut writer = ZipWriter::new(file);
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for (name, path) in &files {
        let bytes =
            fs::read(path).map_err(|error| format!("無法讀取 {}：{error}", path.display()))?;
        hash_bytes(&mut hash, name.as_bytes());
        hash_bytes(&mut hash, &[0]);
        hash_bytes(&mut hash, &bytes);
        writer
            .start_file(name.as_str(), file_options())
            .map_err(|error| format!("無法寫入 payload.zip（{name}）：{error}"))?;
        writer
            .write_all(&bytes)
            .map_err(|error| format!("無法寫入 payload.zip（{name}）：{error}"))?;
    }
    writer
        .finish()
        .map_err(|error| format!("無法完成 payload.zip：{error}"))?;

    let package_version = env::var("CARGO_PKG_VERSION").map_err(|error| error.to_string())?;
    println!("cargo:rustc-env=REDROID_PAYLOAD_VERSION={package_version}-{hash:016x}");
    Ok(())
}

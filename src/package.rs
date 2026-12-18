use crate::backend::Device;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::fs::File;
use std::io::{Read, Seek, copy};
use std::path::{Path, PathBuf};
use zip::ZipArchive;

const ANDROID_ABIS: &[&str] = &[
    "x86_64",
    "x86",
    "arm64_v8a",
    "armeabi_v7a",
    "armeabi",
    "riscv64",
];

#[derive(Default, Deserialize)]
#[serde(default)]
struct Manifest {
    package_name: String,
    split_apks: Vec<Split>,
}

#[derive(Deserialize)]
struct Split {
    id: String,
    file: String,
}

struct Entry {
    index: usize,
    name: String,
}

struct Package {
    apks: Vec<Entry>,
    obbs: Vec<Entry>,
    obb_package: Option<String>,
}

pub fn install(device: &Device, path: &Path) -> Result<String> {
    ensure!(path.is_file(), "請選擇本機的 APK 或 XAPK 檔案。");
    let name = path.file_name().context("找不到檔名。")?.to_string_lossy();
    match path
        .extension()
        .and_then(|extension| extension.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "apk" => {
            device.install(&[path.to_owned()])?;
            Ok(format!("已安裝 {name}。"))
        }
        "xapk" => {
            let abis = device.adb(["shell", "getprop", "ro.product.cpu.abilist"])?;
            let mut archive =
                ZipArchive::new(File::open(path)?).context("無法開啟 XAPK 壓縮檔。")?;
            let package = inspect(&mut archive, &abis)?;
            let stage = tempfile::tempdir().context("無法建立 XAPK 暫存目錄。")?;
            let apks = package
                .apks
                .iter()
                .map(|entry| {
                    let local = stage.path().join(format!("{}.apk", entry.index));
                    extract(&mut archive, entry, &local)?;
                    Ok(local)
                })
                .collect::<Result<Vec<PathBuf>>>()?;
            for entry in &package.obbs {
                extract(&mut archive, entry, &stage.path().join(&entry.name))?;
            }
            device.install(&apks)?;
            if let Some(package_name) = package.obb_package {
                let remote_dir = format!("/sdcard/Android/obb/{package_name}");
                copy_obb_files(device, stage.path(), &remote_dir, &package.obbs)
                    .context("APK 已安裝，OBB 資料未完整寫入。可用同一個 XAPK 重試。")?;
            }
            Ok(format!(
                "已安裝 {name}（{} 個 APK、{} 個 OBB）。",
                apks.len(),
                package.obbs.len()
            ))
        }
        _ => bail!("支援的檔案副檔名為 .apk 或 .xapk。"),
    }
}

fn inspect(archive: &mut ZipArchive<impl Read + Seek>, abi_list: &str) -> Result<Package> {
    let mut manifest = Manifest::default();
    let mut manifest_seen = false;
    let mut apks = Vec::new();
    let mut obbs = Vec::new();
    let mut seen_names = HashSet::new();
    for index in 0..archive.len() {
        let file = archive.by_index(index)?;
        let path = file.enclosed_name().context("XAPK 內含無效的檔案路徑。")?;
        if !file.is_file() || file.is_symlink() {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .context("XAPK 檔名無效。")?;
        let lower = name.to_ascii_lowercase();
        if lower == "manifest.json" && path.components().count() == 1 {
            ensure!(!manifest_seen, "XAPK 內有重複的 manifest.json。");
            const MANIFEST_LIMIT: u64 = 1024 * 1024;
            ensure!(
                file.size() <= MANIFEST_LIMIT,
                "XAPK manifest.json 超過容量限制。"
            );
            manifest = serde_json::from_reader(file.take(MANIFEST_LIMIT))
                .context("無法讀取 XAPK manifest.json。")?;
            manifest_seen = true;
        } else if lower.ends_with(".apk") || lower.ends_with(".obb") {
            ensure!(
                seen_names.insert(lower.clone()),
                "XAPK 內有重複的檔名：{name}"
            );
            let entry = Entry {
                index,
                name: name.to_owned(),
            };
            if lower.ends_with(".apk") {
                apks.push(entry);
            } else {
                obbs.push(entry);
            }
        }
    }
    ensure!(!apks.is_empty(), "XAPK 內沒有 APK。");
    let split_ids: HashMap<_, _> = manifest
        .split_apks
        .iter()
        .map(|split| (split.file.as_str(), split.id.as_str()))
        .collect();
    if !split_ids.is_empty() {
        ensure!(
            split_ids.len() == manifest.split_apks.len(),
            "XAPK manifest 內有重複的分割 APK。"
        );
        for file in split_ids.keys() {
            ensure!(
                apks.iter().any(|entry| entry.name == *file),
                "XAPK 缺少 manifest 指定的 APK：{file}"
            );
        }
        apks.retain(|entry| split_ids.contains_key(entry.name.as_str()));
    }

    let base_index = apks
        .iter()
        .position(|entry| split_ids.get(entry.name.as_str()) == Some(&"base"))
        .or_else(|| {
            apks.iter()
                .position(|entry| entry.name.eq_ignore_ascii_case("base.apk"))
        })
        .or_else(|| {
            apks.iter().position(|entry| {
                entry
                    .name
                    .eq_ignore_ascii_case(&format!("{}.apk", manifest.package_name))
            })
        })
        .or_else(|| {
            let mut base_candidates = apks.iter().enumerate().filter(|(_, entry)| {
                let name = entry.name.to_ascii_lowercase();
                !name.starts_with("split_") && !name.starts_with("config.")
            });
            let (index, _) = base_candidates.next()?;
            base_candidates.next().is_none().then_some(index)
        })
        .context("無法辨識 XAPK 的主 APK。")?;
    let base = apks.remove(base_index);

    let device_abis: Vec<_> = abi_list
        .split(',')
        .map(|abi| abi.trim().replace('-', "_"))
        .collect();
    let mut selected = vec![base];
    let mut abi_groups: HashMap<String, Option<(usize, Entry)>> = HashMap::new();
    for entry in apks {
        let id = split_ids
            .get(entry.name.as_str())
            .copied()
            .unwrap_or(&entry.name);
        if let Some((group, abi)) = split_abi(id) {
            let best = abi_groups.entry(group.into()).or_default();
            if let Some(rank) = device_abis.iter().position(|supported| *supported == abi) {
                if best.as_ref().is_none_or(|(current, _)| rank < *current) {
                    *best = Some((rank, entry));
                }
            }
        } else {
            selected.push(entry);
        }
    }
    for (group, best) in abi_groups {
        let (_, entry) = best.with_context(|| {
            format!("XAPK 的 {group} 分割 APK 沒有符合裝置 ABI（{abi_list}）的版本。")
        })?;
        selected.push(entry);
    }
    selected[1..].sort_unstable_by_key(|entry| entry.index);

    let mut obb_package = None;
    for entry in &obbs {
        let package = obb_package_name(&entry.name)?;
        ensure!(
            manifest.package_name.is_empty() || manifest.package_name == package,
            "OBB 檔名的套件與 XAPK manifest 不符。\n{}",
            entry.name
        );
        ensure!(
            obb_package
                .as_deref()
                .is_none_or(|expected| expected == package),
            "XAPK 包含不同套件的 OBB 資料。"
        );
        obb_package = Some(package.to_owned());
    }
    Ok(Package {
        apks: selected,
        obbs,
        obb_package,
    })
}

fn split_abi(id: &str) -> Option<(&str, String)> {
    let id = id.strip_suffix(".apk").unwrap_or(id);
    let (group, suffix) = id.rsplit_once('.')?;
    let abi = suffix.replace('-', "_");
    ANDROID_ABIS
        .contains(&abi.as_str())
        .then_some((group.strip_prefix("split_").unwrap_or(group), abi))
}

fn obb_package_name(name: &str) -> Result<&str> {
    let parsed = name.strip_suffix(".obb").and_then(|stem| {
        let mut parts = stem.splitn(3, '.');
        Some((parts.next()?, parts.next()?, parts.next()?))
    });
    if let Some((kind, version, package)) = parsed {
        if matches!(kind, "main" | "patch")
            && !version.is_empty()
            && version.bytes().all(|byte| byte.is_ascii_digit())
            && package.contains('.')
            && package.split('.').all(|part| {
                part.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
                    && part
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
            })
        {
            return Ok(package);
        }
    }
    bail!("無法從 OBB 檔名辨識有效的 Android 套件：{name}");
}

fn extract(archive: &mut ZipArchive<impl Read + Seek>, entry: &Entry, local: &Path) -> Result<()> {
    let mut source = archive.by_index(entry.index)?;
    let mut target = File::create_new(local)?;
    let bytes =
        copy(&mut source, &mut target).with_context(|| format!("無法解壓 {}", entry.name))?;
    ensure!(bytes > 0, "XAPK 內的 {} 是空檔。", entry.name);
    Ok(())
}

fn copy_obb_files(
    device: &Device,
    directory: &Path,
    remote_dir: &str,
    entries: &[Entry],
) -> Result<()> {
    device.adb(["shell", "mkdir", "-p", remote_dir])?;
    let token = directory
        .file_name()
        .and_then(|name| name.to_str())
        .context("無法取得暫存目錄名稱。")?;
    for entry in entries {
        let destination = format!("{remote_dir}/{}", entry.name);
        let part = format!("{destination}.{}-{token}.part", std::process::id());
        let result = device
            .adb([
                OsString::from("push"),
                directory.join(&entry.name).into_os_string(),
                OsString::from(&part),
            ])
            .and_then(|_| device.adb(["shell", "mv", "-f", &part, &destination]));
        if result.is_err() {
            let _ = device.adb(["shell", "rm", "-f", &part]);
        }
        result.with_context(|| format!("無法寫入 {}", entry.name))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use zip::{ZipWriter, write::SimpleFileOptions};

    fn archive(files: &[(&str, &str)]) -> ZipArchive<Cursor<Vec<u8>>> {
        let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
        for (path, contents) in files {
            zip.start_file(*path, SimpleFileOptions::default()).unwrap();
            zip.write_all(contents.as_bytes()).unwrap();
        }
        ZipArchive::new(zip.finish().unwrap()).unwrap()
    }

    #[test]
    fn selects_preferred_abi_and_preserves_base_resources_and_obb() {
        let mut xapk = archive(&[
            ("config.arm64_v8a.apk", "arm"),
            ("com.example.game.apk", "base"),
            ("config.x86_64.apk", "x86"),
            ("config.zh.apk", "language"),
            (
                "Android/obb/com.example.game/main.7.com.example.game.obb",
                "expansion",
            ),
            (
                "manifest.json",
                r#"{"package_name":"com.example.game","split_apks":[{"id":"base","file":"com.example.game.apk"},{"id":"config.arm64_v8a","file":"config.arm64_v8a.apk"},{"id":"config.x86_64","file":"config.x86_64.apk"},{"id":"config.zh","file":"config.zh.apk"}]}"#,
            ),
        ]);
        let package = inspect(&mut xapk, "x86_64,arm64-v8a").unwrap();
        let files: Vec<_> = package
            .apks
            .iter()
            .map(|entry| entry.name.as_str())
            .collect();
        assert_eq!(
            files,
            ["com.example.game.apk", "config.x86_64.apk", "config.zh.apk"]
        );
        assert_eq!(package.obb_package.as_deref(), Some("com.example.game"));
        assert_eq!(package.obbs[0].name, "main.7.com.example.game.obb");
    }

    #[test]
    fn reports_no_compatible_split_abi() {
        let mut xapk = archive(&[
            ("base.apk", "base"),
            ("split_config.armeabi_v7a.apk", "arm"),
        ]);
        let result = inspect(&mut xapk, "x86_64,arm64-v8a");
        assert!(
            result
                .err()
                .unwrap()
                .to_string()
                .contains("沒有符合裝置 ABI")
        );
    }

    #[test]
    fn rejects_traversal_and_obb_for_different_package() {
        let mut traversal = archive(&[("../base.apk", "base")]);
        assert!(inspect(&mut traversal, "x86_64").is_err());
        let mut wrong_package = archive(&[
            ("base.apk", "base"),
            ("main.10.com.other.app.obb", "expansion"),
            ("manifest.json", r#"{"package_name":"com.example.game"}"#),
        ]);
        assert!(inspect(&mut wrong_package, "x86_64").is_err());
    }
}

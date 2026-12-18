# WHPX guest 開機服務精簡範本

此目錄保存 WHPX 客體映像使用的開機服務設定範本，避免實驗驗證服務拖慢桌面模式連線：

- `redroid-gfxstream-network.service`：改為只需要 `docker.service`，不再 `After=`／`Requires=` 實驗驗證服務。
- `redroid-gfxstream-network`：設定 `10.0.2.15` 網路、載入 loop／dm／binder／ashmem 模組、調整裝置權限並啟動 reDroid 容器，再執行 socat 轉送 ADB。
- 客體 `/etc/systemd/system/gfxstream-lab-android.service` 與 `gfxstream-lab-probe.service` 的 `[Unit]` 區段需加入：
  `ConditionKernelCommandLine=!redroid_desktop=1`
  讓桌面模式（kernel cmdline 含 `redroid_desktop=1`）跳過實驗驗證；保留 `gfxstream_lab=1` 且不含 `redroid_desktop=1` 的實驗流程。

套用到 WHPX 客體映像時，請先備份原單元與腳本，再覆寫：

```bash
sudo tar -C / -cpf /root/redroid-desktop-boot-backup.tar \
    etc/systemd/system/gfxstream-lab-android.service \
    etc/systemd/system/gfxstream-lab-probe.service \
    etc/systemd/system/redroid-gfxstream-network.service \
    usr/local/sbin/redroid-gfxstream-network
sudo install -m 0644 redroid-gfxstream-network.service /etc/systemd/system/redroid-gfxstream-network.service
sudo install -m 0755 redroid-gfxstream-network /usr/local/sbin/redroid-gfxstream-network
sudo systemctl daemon-reload
```

套用後 guest 網路與 SSH／ADB 轉送約在開機 4.5 秒就緒；Android 容器仍需要約 17 秒完成自己的開機流程。此目錄只保存映像設定範本，桌面 App 執行時不需要 PowerShell 或 `.ps1` 控制腳本。

## 首次開機 provisioning

`redroid-desktop-provision.service`／`redroid-desktop-provision` 會安裝在精簡基礎磁碟內，開機時在 Docker 與網路服務前執行：使用 `growpart`、`partx`、`resize2fs` 將 launcher 擴大的 root 分割區與 ext4 撐滿磁碟，首次開機建立 `/var/lib/redroid-desktop/provisioned` 與空的 reDroid Docker volume 目錄，Android `/data` 由 reDroid 容器首次啟動初始化。

從既有 WHPX raw 磁碟建立精簡基礎磁碟（需 root 的 WSL2，含 `losetup`、`sfdisk`、`rsync`、`growpart`、`e2fsprogs`）：

```bash
REDROID_WHPX_SLIM_BASE_GIB=8 scripts/build-whpx-slim-base.sh \
    /path/to/redroid.raw /path/to/redroid-slim-base.raw
```

打包 sidecar 時可用 `REDROID_SIDECAR_FIRST_BOOT_STORAGE_GIB=64` 將首次開機目標容量寫入 manifest 的 `provisioning.first_boot_storage_gib`；GUI 下載 sidecar 後會自動設定儲存容量，首次啟動時 launcher 擴容 raw 磁碟並由上述服務完成分割區／檔案系統 provisioning。

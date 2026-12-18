# reDroid 16 on Windows with GPU acceleration

在 Windows 上以 WHPX／crosvm 虛擬機執行 reDroid 16，並用原生桌面介面操作 Android。reDroid Desktop 現在只保留 Windows WHPX／gfxstream 後端；WSL2 直跑、WSL2 MicroVM 與 QEMU 後端已從程式、GUI 與 release 流程移除。以下 WSL2／QEMU 段落僅保留歷史研發數據；相關 WSL2 腳本、補丁與可執行指令已自 repo 移除。

[管線架構 README](docs/architecture/README.md) 說明虛擬機、Docker、GPU、scrcpy 預覽、輸入與遠端控制之間的資料流。

## 專案目的

最初參考的是把 Android Emulator 包進 Docker 的做法。這樣可以用容器部署 AVD，而每個 AVD 仍有自己的 Android 核心。這個專案要驗證另一種架構，讓 Android 的 Bionic、ART 和 framework 在 Linux 容器裡共用宿主核心，並從 Android 端確認圖形渲染確實用到 GPU。 [HQarroum/docker-android](https://github.com/HQarroum/docker-android#running-the-container) · [AOSP 架構](https://source.android.com/docs/core/architecture)

本專案用官方 reDroid 16 映像驗證這條路。在測試的 Windows 機器上，Docker Desktop 的預設 WSL2 核心缺少 Android 所需的 Binder，WSL2 的 GPU 則透過 `/dev/dxg` 提供。QEMU microVM 提供具備 Binder 的 Linux 核心和 reDroid 能使用的 VirtIO GPU。Android 程序共用 microVM 的 Linux 核心，Docker Engine 也在該 VM 裡。 [reDroid 部署需求](https://github.com/remote-android/redroid-doc/blob/master/deploy/README.md) · [WSLg GPU 加速](https://github.com/microsoft/wslg#opengl-hardware-acceleration) · [VirtIO GPU](https://www.qemu.org/docs/master/system/devices/virtio/virtio-gpu.html)

```text
Windows → WSL2 發行版 → QEMU/KVM microVM → Linux Docker Engine → reDroid 16
Android GLES → VirGL → WSLg Mesa D3D12 → Windows GPU
```

已在 Windows 11、WSL2 和 NVIDIA GeForce RTX 5060 上驗證 Android 的 OpenGL ES 3.1。專案預設使用自行建立、與電腦原有 WSL 發行版隔離的 `reDroid-WSL` 發行版；也可用 `-Distro` 指定既有 WSL 發行版。可透過 Mesa D3D12 使用的 GPU 會自動選用或由參數指定；本文件中的分數與輸出仍是這台測試機的實測結果。 [QEMU microVM](https://www.qemu.org/docs/master/system/i386/microvm.html)

### 跨電腦使用

- 執行檔已內嵌 WHPX 所需的 gfxstream host／guest 圖形成品，第一次啟動會解壓到 `%LOCALAPPDATA%\reDroid Desktop\payload`。大型 WHPX sidecar（crosvm、核心、initrd、ANGLE、VM 磁碟等）由 GUI 的「WHPX 執行環境下載」依 manifest 下載、校驗、續傳與解壓，或從既有 WHPX 資料夾匯入。
- 所有操作都整合在 reDroid Desktop 的 GUI：啟動、關機、重新啟動、安裝 APK／XAPK、Android 解析度與可視大小、WHPX 設定、WHPX 設定管理、執行環境下載與執行期資源修復。
- 不再需要 WSL2 執行環境或 QEMU；目標電腦只需支援 Windows 11 WHPX 與虛擬化。建置 C／C++ 成品仍可使用 WSL2 作為編譯環境，但執行時期不依賴 WSL。
- WHPX 設定檔中的相對路徑以 profile.json 所在目錄為基準；封裝模式會自動使用內嵌 host DLL，並可透過 SSH／SCP 自動部署內嵌客體驅動。

## reDroid Desktop

Windows 桌面控制台使用 Rust 和原生 Win32 控制項，主視窗顯示 Android 畫面和狀態列。所有 WHPX 與 Android 操作都整合在 GUI，不需要 PowerShell 或 `.ps1` 指令碼。建置需 Rust 的 Windows MSVC 工具鏈，以及含 Windows SDK 的 Visual Studio C++ Build Tools；執行前需準備 Windows WHPX 設定檔或透過 GUI 下載／匯入 WHPX 執行環境。下載 scrcpy 的 `scrcpy-win64-*.zip`，解壓後將完整的 `scrcpy-win64-*` 目錄放進專案根目錄或執行檔旁的 `tools`，控制台就能找到其中的 `adb.exe` 和 `scrcpy.exe`。也可在「設定 → reDroid 設定」指定工具位置。發行版執行檔已內嵌 WHPX host／guest 圖形成品，可單獨複製到其他資料夾執行；`adb.exe`／`scrcpy.exe`、crosvm、核心、initrd、ANGLE 與 VM 磁碟等大型檔案由 sidecar 或外部檔案提供。 [WHPX 設定](#透過桌面程式啟動) · [scrcpy Windows 安裝](https://github.com/Genymobile/scrcpy/blob/master/doc/windows.md)

在專案根目錄執行下列指令，或建置後開啟 `target\release\redroid-desktop.exe`。

```powershell
cargo run --locked --release
```

- **啟動、重啟與關機**。開啟桌面控制台時，如果選定的實例已關機，程式會自動啟動。Android 就緒後會將 scrcpy 嵌入主視窗，可用滑鼠和鍵盤直接操作。「實例 → 重新啟動」會重啟 VM 並接回 Android 畫面。畫面中斷時可用「重新整理」重新連線。底部狀態列顯示目前操作、ADB 位址、GPU 和 OpenGL 資訊。關閉主視窗會縮到系統匣，VM 與 Android 繼續執行，預覽在背景暫停；左鍵點系統匣圖示可還原視窗，右鍵選單可結束桌面程式（VM 保留），真正結束時才會關閉該桌面程式開啟的 scrcpy。
- **ADB 連線與日誌**。開啟 Android 畫面、安裝套件和操作 Android 都使用 Windows 的 `adb.exe`。WHPX 也透過 ADB 確認 Android 開機和 Vulkan 裝置。Android 就緒後，可在「設定 → ADB 日誌」查看目前實例最近 400 行 `logcat`，並在視窗內重新整理。 [Android logcat](https://developer.android.com/tools/logcat)
- **等待進度**。啟動、重啟與連接預覽時，原生狀態列顯示目前步驟與移動進度條。操作完成後會恢復顯示 ADB、GPU 和更新率等資訊。
- **鍵盤**。內嵌畫面使用 scrcpy 的按鍵事件傳送英文字母、數字、標點和編輯鍵。 [scrcpy 鍵盤文件](https://github.com/Genymobile/scrcpy/blob/master/doc/keyboard.md)
- **安裝應用程式**。Android 就緒後，可拖放一個 `.apk` 或 `.xapk`，也可從「實例 → 安裝 APK / XAPK」選檔。XAPK 會依照裝置回報的 ABI 選擇相容的分割 APK，並將 OBB 放到 Android 對應的套件目錄。更新時沿用 Android 的簽章和版本檢查。 [ADB 安裝指令](https://developer.android.com/tools/adb) · [OBB 存放位置](https://developer.android.com/google/play/expansion-files#StorageLocation)
- **音量快捷鍵**。主視窗或內嵌 Android 畫面取得焦點時，按左 `Alt` + `↑` 或左 `Alt` + `↓`，會向 Android 傳送原生音量加鍵或減鍵。旋轉功能位於「畫面 → 畫面方向」。 [scrcpy 快捷鍵](https://github.com/Genymobile/scrcpy/blob/master/doc/shortcuts.md)
- **剪貼簿共享**。從「剪貼簿 → 將 Windows 剪貼簿傳送到 Android」(`Ctrl+Shift+V`) 或「將 Android 剪貼簿複製到 Windows」(`Ctrl+Shift+C`) 交換純文字（上限 256 KiB UTF-8，支援 Unicode、多行與空白），即使關閉預覽仍可使用。桌面透過 ADB 自動部署內嵌的 `redroid-clipboard.dex` 到客體 `/data/local/tmp/redroid-clipboard-<雜湊>.dex`，再以 shell 權限透過 `app_process` 存取 Android `ClipboardManager`；若 Android 拒絕、沒有文字或逾時會顯示明確錯誤。scrcpy 預覽原本的剪貼簿同步（例如 `Alt+V`、`Alt+C`）仍保留。輔助程式原始碼位於 `clipboard/src/org/redroid/clipboard/ClipboardTool.java`，可用 `scripts/build-clipboard-helper.sh`（設定 `ANDROID_SDK_ROOT`、`JAVA_HOME`）重建 `assets/redroid-clipboard.dex`；執行檔會以 `include_bytes!` 內嵌。
- **實例設定檔與 VM 磁碟快照**。從「設定 → 實例設定檔與 VM 快照」可將目前設定存成具名實例設定檔（`%LOCALAPPDATA%\reDroid Desktop\instances\<名稱>.json`），並可套用、重新命名或刪除；套用其他設定檔前需先關閉 VM。同一視窗可為目前實例的 `.raw` VM 磁碟建立疏鬆快照／備份（存到 `%LOCALAPPDATA%\reDroid Desktop\backups\<實例>\`，內含 `profile.json`、`disk.raw` 與 `backup.json`），還原時先寫入同目錄暫存檔再替換，支援進度與取消；建立與還原前皆需先關閉 VM，刪除快照則直接移除該目錄。疏鬆複製只搬移實際配置的範圍，避免大型稀疏磁碟膨脹。
- **桌面設定**。從「設定 → reDroid 設定」調整 WHPX 設定檔、RAM、vCPU、SSH／ADB 連接埠、WHPX 更新率與儲存容量、預覽畫質、音訊及工具路徑。設定存放在 `%LOCALAPPDATA%\reDroid Desktop\settings.json`。修改執行中實例的 VM 規格後，程式會先儲存，再詢問是否立即重啟。
- **WHPX 設定管理**。從「設定 → WHPX 設定管理」編輯或建立 WHPX profile JSON，包括 crosvm、gfxstream／ANGLE 目錄、磁碟、核心、initrd、SSH 金鑰與選用的客體 gfxstream 目錄及容器名稱；可先驗證再儲存套用。「掃描目錄」可從既有 WHPX 資料夾自動填入找到的欄位，並列出仍需手動填寫的項目。
- **WHPX 執行環境下載與匯入**。從「設定 → WHPX 執行環境下載」輸入 sidecar manifest URL／本機 JSON 後，可一鍵下載、續傳、校驗並解壓 crosvm、核心、initrd、ANGLE 與 chunked 磁碟 sidecar，自動產生 `profile.json` 並套用；chunk 會依工作量與 CPU 數自適應並行下載（最多 8 條連線），以 `.chunks.json` journal 略過中斷後已驗證 chunk 的重複雜湊，並支援 manifest 的 `mirror_bases` 鏡像 fallback 與 `notes` 變更說明。也可從既有 WHPX 資料夾匯入現成 profile，或按「驗證／修復」重新校驗並下載損壞檔案；更新版本時會以硬連結備份上一版到 `.previous`，可比較版本差異並按「回復上一版」還原。zip 磁碟 sidecar 會直接從 chunk 串流解壓，不再先產生完整暫存封存檔，並同步驗證解壓後 SHA-256；chunked zip 與 zstd sidecar 會在 chunk 下載期間重疊解壓（zip 先下載最後一個 chunk 取得中央目錄，zstd 由純 Rust `ruzstd` 依序串流解壓）。磁碟壓縮支援 `zip`、`zstd`（封裝時需 `zstd` 指令）與 `none`。
- **系統檢查與一鍵修復**。從「設定 → 系統檢查與修復」檢查 Windows WHPX、WHPX 設定檔、VM 參數與連接埠、ADB／scrcpy 工具、內嵌圖形成品、WHPX sidecar 與磁碟空間；可一鍵重新解壓內嵌成品，並依已記錄的 manifest 驗證／修復缺失或損壞的 sidecar 檔案。首次啟動尚未設定 WHPX 執行環境時，會引導開啟此視窗。
- **執行期資源**。從「設定 → 執行期資源」查看內嵌 payload 版本與解壓位置，並可重新解壓／修復。舊版本解壓目錄會在成功解壓新版本後自動清除。
- **診斷包**。從「設定 → 產生診斷包」將目前狀態、`settings.json`、`profile.json` 與各 log 尾端收進 `%LOCALAPPDATA%\reDroid Desktop\diagnostics` 的本機 ZIP；診斷包不會自動上傳，可檢視內容後手動分享。開機失敗時會自動產生診斷包，並在錯誤訊息附上 crosvm／SSH／ADB／gfxstream／Docker／SurfaceFlinger 階段診斷與檔案路徑。
- **精簡基礎磁碟與首次開機 provisioning**。`scripts/build-whpx-slim-base.sh` 可從既有 WHPX `.raw` 建立精簡基礎磁碟（預設 8 GiB 虛擬大小，只保留執行期映像與必要資料）；首次開機由客體 `redroid-desktop-provision.service` 自動擴大根分割區與 ext4、標記 provisioning 完成，Android `/data` 由 reDroid 容器首次啟動時初始化。sidecar manifest 可用 `provisioning.first_boot_storage_gib`（打包環境變數 `REDROID_SIDECAR_FIRST_BOOT_STORAGE_GIB`）指定首次開機目標容量，GUI 安裝完成套用 profile 時會一併設定儲存容量，啟動時擴容磁碟。
- **vCPU 預設值**。欄位直接顯示下次啟動時會用的數量。WHPX 預設使用 Windows 可用邏輯處理器的一半，向下取整，範圍為 1–8。輸入其他數量可指定 vCPU 數，清空可恢復預設。
- **預覽畫質與負載**。WHPX 預設的預覽長邊上限為 1280 像素（例如 1080×1920 會以 720×1280 預覽），以較低的合成與編碼負載換取流暢預覽；長邊設為 0 可取消上限，設為 1920 可按 900×1600 和 1080×1920 的原始尺寸編碼。「預覽上限 (FPS)」設為 30 可再降低預覽負載並保留編碼尺寸，留空則隨 Android 畫面更新。這兩項設定只影響 Windows 預覽，量測見[效能實測紀錄](docs/performance.md)。 [scrcpy 影像尺寸與幀率](https://github.com/Genymobile/scrcpy/blob/master/doc/video.md)
- **WHPX 更新率**。在「設定 → reDroid 設定」選擇 30 或 60 Hz，套用後重新啟動。留空沿用客體設定。狀態列和遠端 `refresh_rate_hz` 顯示 SurfaceFlinger 回報的實際更新率。勾選「WHPX Vulkan 介面合成（實驗性）」可讓 SurfaceFlinger 直接使用 Vulkan。 [客體 GPU 設定](scripts/windows-gfxstream-gpu-config.sh) · 渲染與預覽管線
- **儲存容量**。WHPX 欄位預填設定檔中 `.raw` 磁碟的容量。若已儲存擴容設定，欄位顯示下次啟動時要套用的容量。客體須支援開機時擴大分割區和檔案系統，例如使用 cloud-init 的 `growpart` 與 `resizefs`。留空沿用現有容量，磁碟只支援擴大。 [cloud-init 磁碟擴容](https://docs.cloud-init.io/en/latest/reference/modules.html#resizefs)
- **Android 解像度與可視大小**。「畫面 → Android 解析度」設定畫面的像素尺寸，例如 `900x1600`。「畫面 → 可視大小（文字與介面）」獨立調整 Android 的 DPI，100% 使用客體的原始 DPI。兩項設定都會保存。Android 轉成橫向或直向後，桌面預覽會重新貼合視窗中的畫面區。

| 快捷鍵 | 操作 |
| --- | --- |
| `Alt+I` / `Alt+V` / `Alt+S` | 開啟實例、畫面或設定選單 |
| `Ctrl+Shift+U` / `Ctrl+Shift+Q` | 啟動或關機 |
| `Ctrl+Shift+B` | 重新啟動 |
| `Ctrl+Shift+R` | 重新整理狀態 |
| `Ctrl+Shift+I` | 安裝 APK / XAPK |
| `Ctrl+Shift+D` | 自訂 Android 解析度 |
| `Ctrl+Shift+S` | 開啟 reDroid 設定 |
| `Ctrl+Shift+V` | 將 Windows 剪貼簿文字傳送到 Android |
| `Ctrl+Shift+C` | 將 Android 剪貼簿文字複製到 Windows |

> reDroid Desktop 已不再需要 PowerShell 或 `.ps1` 控制腳本；實例控制、設定、APK 安裝、畫面操作、WHPX 管理與 sidecar 下載都位於 GUI 選單與設定視窗中。

### 分發版與內嵌執行期資源

WHPX 的 C／C++ 圖形成品在開發機建置，不要求目標電腦安裝 Android NDK、Visual Studio C++ 工具鏈或保留 repo。最簡方式是在 WSL2 的 repo 根目錄執行一鍵流程：

```bash
bash scripts/build-release.sh
```

[scripts/build-release.sh](scripts/build-release.sh) 會依序重建 Windows `gfxstream_backend.dll`、Mesa gfxstream 光追客體驅動與探測程式，收集 `payload/`，執行 Rust 測試並建置 release 執行檔，最後把 `redroid-desktop.exe` 與 SHA-256 檔輸出到 `dist/`。固定版本的 gfxstream 原始碼（`ea1439d`）與 repo 補丁由 [scripts/prepare-gfxstream-source.sh](scripts/prepare-gfxstream-source.sh) 準備；Windows host 建置使用 [scripts/build-gfxstream-rt-host.sh](scripts/build-gfxstream-rt-host.sh) 下載並校驗固定版本的 llvm-mingw `clang-cl` 與 ninja，再透過 Visual Studio `vcvars64.bat` 呼叫 CMake。亦可設定 `REDROID_GFXSTREAM_SOURCE`、`REDROID_GFXSTREAM_HOST_OUTPUT`、`REDROID_GFXSTREAM_RT_OUTPUT`、`REDROID_DIST_DIR` 覆寫來源或輸出位置；`REDROID_RELEASE_SKIP_TESTS=1` 可略過測試。

建置環境需要 x86-64 WSL2（僅作為 C／C++ 編譯環境）、Visual Studio C++ Build Tools、Windows CMake、Git、curl、unzip 與網路連線。第一次建置會下載固定校驗版本的 llvm-mingw／ninja 與 Mesa／NDK 快取；host 建置快取在 `%LOCALAPPDATA%\reDroid-Desktop\build\gfxstream-host`，pin 住的 gfxstream 原始碼在 `target/release-build/gfxstream-source`。執行時期不需要 WSL2 或 QEMU。

若只要手動分段建置，流程如下：

1. 依 [Windows gfxstream 光線追蹤支援](#windows-gfxstream-光線追蹤支援2026-12-16) 建置 `gfxstream_backend.dll`，並以 [scripts/build-gfxstream-rt-guest.sh](scripts/build-gfxstream-rt-guest.sh) 建置 `vulkan.ranchu.so` 與 `gfxstream-rt-probe`。
2. 在 WSL2 執行 [scripts/build-runtime-payload.sh](scripts/build-runtime-payload.sh)，將編譯完成的二進位檔收集到 `payload/`。`REDROID_GFXSTREAM_HOST_DIR` 指向含 `gfxstream_backend.dll` 的目錄，`REDROID_GFXSTREAM_GUEST_DIR` 可覆寫預設成品位置：

   ```bash
   REDROID_GFXSTREAM_HOST_DIR=/path/to/gfxstream/host-build \
   REDROID_GFXSTREAM_GUEST_DIR="$HOME/.local/share/redroid-gfxstream-rt" \
       bash scripts/build-runtime-payload.sh
   ```

3. 以 `cargo build --locked --release` 建置。`build.rs` 會把 `payload/**` 壓成 `payload.zip` 嵌入 `redroid-desktop.exe`；release 建置若缺少必要圖形二進位會拒絕產出，開發除錯時可設 `REDROID_ALLOW_INCOMPLETE_PAYLOAD=1` 略過。`payload/` 與 `dist/` 是建置產物目錄，不納入版本控制。

執行時 `find_repo()` 會先尋找開發 repo；找不到時將內嵌封存解壓到 `%LOCALAPPDATA%\reDroid Desktop\payload\<版本>-<內容雜湊>\` 並在完成後寫入 `.ready`。成功解壓後會清除其他已完成的舊版本目錄。WHPX 在封裝模式會優先使用解壓後的 `host/gfxstream_backend.dll`，並在啟動時透過 SSH／SCP 將 `guest/vulkan.ranchu.so` 部署到客體；crosvm、核心、initrd、ANGLE 與 VM 磁碟等大型檔案不放入單一執行檔。

封存內容如下：

```text
host/gfxstream_backend.dll（及隨附執行期 DLL）
guest/vulkan.ranchu.so、guest/gfxstream-rt-probe
```

可用下列診斷參數檢查分發版，不必開啟 GUI：`redroid-desktop.exe --payload-root` 會解壓並輸出實際資源根目錄；`redroid-desktop.exe --extract-payload <目錄>` 會把封存內容解壓到指定目錄。

release 流程也會把 `redroid-desktop.exe` 與 SHA-256 檔打包成 `dist/reDroid-Desktop-<版本>-windows-x64.zip`。若設定 `REDROID_SIGN_PFX` 與 `REDROID_SIGN_PASSWORD`，會嘗試用 Windows SDK 的 `signtool.exe` 簽署產物（可用 `REDROID_SIGNTOOL` 指定路徑、`REDROID_SIGN_TIMESTAMP_URL` 指定時間戳伺服器）；沒有憑證時會跳過簽章。`.github/workflows/ci.yml` 會在 Windows runner 上執行格式檢查、shell 語法檢查、Rust 測試與不含 C 成品的 release 編譯檢查。

### WHPX 大型 sidecar 下載與發佈

執行檔本身不嵌入大型 VM sidecar。若設定 `REDROID_WHPX_SIDECAR_DIR` 指向一個含有效 `profile.json` 的既有 WHPX 執行環境目錄，`scripts/build-release.sh` 會呼叫 `scripts/package-whpx-sidecars.sh` 產生可供 GUI 下載的 `dist/sidecars/sidecars.json` 與資產檔：runtime 元件包含 crosvm／隨附 DLL、ANGLE、核心、initrd 與 SSH 金鑰；disk 元件會依 `REDROID_SIDECAR_CHUNK_SIZE_MB`（預設 512）切塊，磁碟壓縮可選 `REDROID_SIDECAR_DISK_COMPRESSION=zip|zstd|none`（預設 zip；選 zstd 時封裝環境需有 `zstd` 可執行檔）。`REDROID_SIDECAR_VERSION` 設定 manifest 版本，`REDROID_SIDECAR_BASE_URL` 可把相對 URL 轉成完整下載 URL，`REDROID_SIDECAR_MIRROR_BASE_URLS`（逗號分隔）會寫入 manifest 的 `mirror_bases` 作為下載失敗時的鏡像來源，`REDROID_SIDECAR_NOTES` 可設定 manifest 的變更說明。`REDROID_SIDECAR_FIRST_BOOT_STORAGE_GIB`（12–1024）會寫入 manifest 的 `provisioning.first_boot_storage_gib`，搭配 `scripts/build-whpx-slim-base.sh` 產生的精簡基礎磁碟即可在 GUI 安裝後首次啟動時自動擴容並 provisioning。設定 `REDROID_SIDECAR_TOOLS_DIR` 指向含 `platform-tools/adb.exe` 或 `scrcpy-win64-*` 的資料夾，會將工具打包成 manifest 的 `tools` 元件，安裝後桌面會自動從 profile 目錄與 sidecar 根目錄的 `tools` 尋找 ADB／scrcpy。設定 `REDROID_SIDECAR_UPLOAD_TAG` 時會在產生完成後呼叫 `gh release upload` 上傳到既有 GitHub Release。編譯時可設定 `REDROID_SIDECAR_MANIFEST_URL`，讓 GUI 的「WHPX 執行環境下載」預填 manifest 位置。

Sidecar manifest 支援 Ed25519 簽章。開發者可用 `redroid-desktop.exe --generate-sidecar-key <前綴>` 產生 `<前綴>.key`（私鑰）與 `<前綴>.pub`（公開金鑰）；打包時設定 `REDROID_SIDECAR_SIGNING_KEY_FILE`（或 `REDROID_SIDECAR_SIGNING_KEY`）會呼叫 `redroid-desktop.exe --sign-sidecar-manifest` 簽署 `sidecars.json`，也可用 `--verify-sidecar-manifest <sidecars.json> --public-key-file <前綴>.pub` 手動驗證。建置桌面程式時設定 `REDROID_SIDECAR_PUBLIC_KEY`（64 個十六進位字元）或 `REDROID_SIDECAR_PUBLIC_KEY_FILE`，會將公開金鑰嵌入執行檔；此版本會在載入 manifest 時要求簽章並拒絕未簽章、簽章無效或內容遭竄改的 manifest。未內嵌公開金鑰的開發版仍可載入未簽章 manifest，但下載管理器會標示簽章狀態。

manifest 的 `profile_template` 會把 profile 路徑改成 sidecar 目錄內的相對路徑；GUI 下載管理器會把檔案安裝到可設定的安裝目錄（預設 `%LOCALAPPDATA%\reDroid Desktop\sidecars\whpx`），驗證每個 chunk 與完整檔案的 SHA-256，支援中斷後續傳、chunk journal 與自適應並行下載，完成後寫出 `profile.json`、檢查 `WhpxProfile`，並在關閉視窗後儲存設定與套用 WHPX。安裝狀態記錄在 `%LOCALAPPDATA%\reDroid Desktop\sidecars\state.json`；同一 manifest 版本已安裝的元件會略過，「驗證／修復」會重新檢查本機檔案，若存在、大小與修改時間都與安裝紀錄相同就略過重複 SHA-256，其餘檔案才重新計算雜湊並下載不符的元件。從舊版更新時會把上一版檔案以硬連結備份到安裝目錄的 `.previous`（不重複佔用資料磁碟空間，直到下次更新或回復；檔案系統不支援硬連結時會略過備份），下載管理器會顯示版本差異與「回復上一版」；備份會保留佔用空間直到下一次更新覆蓋或回復後刪除。下載器支援 HTTP(S)、`file://` 與本機路徑，磁碟支援單檔、chunk 與 zip 壓縮。 [sidecar 模組](src/sidecar.rs) · [下載管理 GUI](src/desktop/sidecar_manager.rs) · [系統檢查 GUI](src/desktop/system_check.rs) · [側車打包腳本](scripts/package-whpx-sidecars.sh)

## 與其他方案比較

| 方案 | Android 跑在哪裡 | GPU 與使用情境 |
| --- | --- | --- |
| Android Studio Emulator（AVD） | 每個 AVD 啟動自己的 Android 客體系統和核心，也可以把 Emulator 包進 Docker 部署。 | 支援主機 GPU 和 VM 硬體加速。適合用 Android Studio 測不同 API 等級、裝置配置和模擬感測器。 [AVD 管理](https://developer.android.com/studio/run/managing-avds) · [Emulator 硬體加速](https://developer.android.com/studio/run/emulator-acceleration) |
| Windows Docker Desktop（WSL2 後端） | Docker Engine 由 Desktop 管理，容器共用後端的 WSL2 核心。 | 適合在 Dashboard 管理一般 Linux 容器。本機測試的預設核心缺少 Binder，要直接跑 reDroid 需補齊核心功能，硬體渲染也需要相容的 GPU 介面。 [Docker Desktop WSL2 後端](https://docs.docker.com/desktop/features/wsl/) |
| VirtualBox + Linux Docker + reDroid | 在 VirtualBox 的 Linux VM 裡跑 Docker，Android 共用該 Linux VM 的核心。 | VirtualBox 有自己的客體 3D 驅動。先前實機開機測試使用軟體渲染。 [VirtualBox 3D 加速](https://docs.oracle.com/en/virtualization/virtualbox/7.2/user/guestadditions.html#guestadd-video) |
| 原生 Linux Docker + reDroid | Android 容器直接共用 Linux 主機核心，主機需要提供 Binder。 | 可使用 reDroid 支援的 DRM render node。適合已有相容 Linux 主機及 GPU 驅動的環境。 [reDroid 部署需求](https://github.com/remote-android/redroid-doc/blob/master/deploy/README.md) · [支援的 GPU 驅動](https://github.com/remote-android/vendor_redroid/blob/master/gpu_config.sh) |
| Windows 內建 `wslc` Utility VM | Windows 啟動獨立的 Utility VM 來跑 Linux 容器。 | 本機測試可傳入 `/dev/dxg`，但 render node 是 `vgem`，且預設核心缺 Binder。同一個 reDroid 16 映像未完成開機。 [WSL 容器](https://learn.microsoft.com/en-us/windows/wsl/wsl-container) |
| 本專案（WSL2 + QEMU microVM + reDroid） | 在 WSL2 裡啟動一台精簡的 Linux VM，Android 以 Docker 容器共用該 VM 的核心。每個 `-Instance` 各有一台 microVM。 | VirtIO GPU 透過 VirGL 和 WSLg D3D12 使用 Windows GPU。適合在 Windows 用 ADB 或 scrcpy 執行與操作固定的 reDroid 16 環境。 [VirtIO GPU](https://www.qemu.org/docs/master/system/devices/virtio/virtio-gpu.html) |
| 本專案（Windows WHPX + crosvm + reDroid） | crosvm 在 Windows 啟動一台 Debian VM，Android 容器共用 Debian 客體的核心。 | VirtIO GPU 透過 gfxstream 使用 Windows GPU，提供 Vulkan 和 OpenGL ES。桌面從 WHPX 設定檔載入此後端。 [管線架構](docs/architecture/README.md) |

### VirtualBox 與 microVM 實測

2026-12-01 在同一台 Windows 11 電腦上測試，CPU 為 Intel Core i7-13700KF，GPU 為 NVIDIA GeForce RTX 5060。兩邊都使用同一個官方 reDroid 16 x86-64 映像，各配置 4 個 vCPU，Android 解析度為 720 × 1280、320 dpi。兩個實例在測試期間都已開機，未開啟 scrcpy，啟動和捲動測試交替取樣。

| 項目 | VirtualBox + reDroid | WSL2 microVM + reDroid |
| --- | ---: | ---: |
| VM 分配 RAM | 8 GiB | 3 GiB |
| Android 渲染器 | ANGLE / SwiftShader（軟體） | VirGL / D3D12（RTX 5060） |
| Android 顯示刷新率 | 15 Hz | 30 Hz |
| 設定 App 冷程序啟動到首幀，中位數 | 1,034 ms | 175 ms |
| 設定 App 捲動幀時間 P95，取各輪中位數 | 117 ms | 14 ms |
| 客體 Linux 閒置記憶體估算 | 1.42 GiB | 1.26 GiB |
| 閒置 reDroid 容器記憶體 | 0.97 GiB | 1.40 GiB |

- **啟動**用 `am start -S -W` 結束設定 App 的程序後重開，讀取 `TotalTime`。每邊暖機一次，再量 10 次。VirtualBox 的範圍是 932–1,112 ms，microVM 是 136–229 ms。 [Android App 啟動時間](https://developer.android.com/topic/performance/issues/launch-time)
- **捲動**每邊量 5 輪，每輪重設 `dumpsys gfxinfo com.android.settings` 的統計，在設定首頁做 3 次往返滑動。每次滑動在座標 (360, 990) 與 (360, 380) 之間，持續 450 ms，兩次滑動之間間隔約 350 ms。表中的數值是幀時間，顯示刷新率另列。 [Android UI 效能量測](https://developer.android.com/tools/dumpsys#ui)
- **記憶體**在回到 Android 主畫面並結束設定 App 後，各取 5 筆的中位數。客體用量採 `MemTotal − MemAvailable`，容器用量採 `docker stats --no-stream`。兩者的快取計算方式不同，Windows 與外層虛擬化的記憶體另計。 [Linux 記憶體欄位](https://docs.kernel.org/filesystems/proc.html) · [Docker stats 定義](https://docs.docker.com/reference/cli/docker/container/stats/)

microVM 在這組測試的首幀時間短約 **83%**，捲動幀時間也較短。兩邊的 RAM 配額、刷新率和渲染路徑不同，這些數字反映的是本機的兩套配置。

### Q35 與 microVM 的 QEMU 程序記憶體

在同一台 RTX 5060 電腦上，兩種 WSL2/QEMU 配置都跑了同一個 reDroid 16 映像，Android 也都回報硬體渲染。原本的 Q35 VM 分配 8 GiB RAM，QEMU 程序的 PSS 約為 **6.35 GiB**。microVM 分配 3 GiB RAM，QEMU PSS 約為 **3.59 GiB**，低約 **43%**。

兩個讀數取自不同時間，差值包含機型和 RAM 配額兩項變更。PSS 是按比例分攤共享頁面後的 QEMU 程序記憶體用量，外層 WSL2 與 Windows 的用量另計。

### Windows WHPX 單層 VM 實測

2026-12-02 在同一台 Windows 11 電腦上，直接啟動 Windows 版 QEMU 11.1.0，使用 WHPX、Q35、2 個 vCPU 和 3 GiB RAM。客體是 Debian 13.8，核心為 `6.12.118+deb13-amd64`，以 Debian 提供的 `binder_linux` 建立 `/dev/binder`、`/dev/hwbinder`、`/dev/vndbinder`。這台測試 VM 的執行路徑只有一層虛擬機。 [QEMU WHPX](https://www.qemu.org/docs/master/system/whpx.html) · [reDroid Debian 部署](https://github.com/remote-android/redroid-doc/blob/master/deploy/debian.md)

載入 `loop`、`dm_verity` 和 `erofs` 讓 Android 能掛載 APEX，再為這顆 Debian 核心編譯專案使用的 `ashmem_linux`。同一個 reDroid 16 映像在軟體和硬體渲染模式下都回報 `sys.boot_completed=1`，Windows 都能透過 ADB 開啟 Android 設定。

硬體渲染成功的配置使用 `q35,kernel-irqchip=off`、`-cpu Haswell-noTSX`、`-display sdl,gl=core` 和 `-device virtio-vga-gl`。SurfaceFlinger 回報 `virgl (NVIDIA GeForce RTX 5060/PCIe/SSE2)` 和 **OpenGL ES 3.2**。較早的 EGL headless／ANGLE 試跑出現 framebuffer 錯誤。這組數據來自獨立的 QEMU 驗證，桌面現行的 WHPX 設定使用 crosvm／gfxstream。

### AnTuTu 12 相容性

舊版未指定 WHPX 設定檔時曾使用 WSL2／VirGL（已移除）。下文的 Windows WHPX／gfxstream 完整跑分數據來自隔離 VM。要查看桌面現在用哪個後端，可看主視窗狀態列與「設定 → reDroid 設定」的後端欄位，並用狀態列的 ADB 位址執行 `adb -s <位址> shell cmd gpu vkjson` 來查詢 Android 的 Vulkan 裝置。

預設的 WSL2 直跑配置使用 VirGL 加速選定 App 的 OpenGL ES。早期以這套配置測試 AnTuTu 12.0.4 時，三個標準 3D 場景程序在 Vulkan HAL 初始化失敗後退出，UX 的 Vulkan 魚眼／模糊測試也在初始化時崩潰。另有隔離的 Venus 測試配置，已驗證 RTX 5060 上的 Vulkan 記憶體傳輸和 Android swapchain。 [Vulkan socket 測試](#vulkan-socket-測試) · [AnTuTu 3D 資源包說明](https://antutu.com/download)

在獨立的 WSL2 實例將 gralloc 從 GBM 換成 CrOS 後，Android 完整開機，SurfaceFlinger 回報同一張 RTX 5060 的 VirGL renderer，`cmd gpu vkjson` 仍回傳空的 `{}`。客體核心只列出 VirGL capset 1 和 2，並回報 `-resource_blob -host_visible`。這兩項記憶體能力是 Venus 的必要條件。 [Mesa Venus 需求](https://docs.mesa3d.org/drivers/venus.html#requirements)

目前使用的 QEMU 8.2.2 早於內建 Venus Vulkan 支援。WSL 預設 Vulkan 驅動只列出 CPU 的 llvmpipe。在獨立目錄測試 Mesa Dozen 26.3.1 時，WSL 可透過 Direct3D 12 列出 RTX 5060，但驅動未提供 Android Venus 所需的 `VK_EXT_external_memory_dma_buf` 和 `VK_EXT_image_drm_format_modifier`。reDroid 的 Vulkan HAL 也因現有的 gralloc mapper 不相容而拒絕初始化。 [QEMU 9.2 版本說明](https://www.qemu.org/2024/12/11/qemu-9-2-0/) · [Mesa Venus 需求](https://docs.mesa3d.org/drivers/venus.html#requirements)

在同一個後端單獨執行官方 3DBench Lite 12.0.4 的 x86_64 版時，Marooned 的 OpenGL ES 場景實際渲染了約 69 秒，接著 Unity 程序在切換到 Coastline 後發生 `SIGSEGV`。1920×1080 和 1280×720 的橫向測試都重現了這個崩潰。標準主程式在 Android 16 安裝了 Lite 資源包時仍要求標準資源包。將 Lite 改用 arm64-v8a 執行的測試則在載入 Unity 原生函式庫時失敗。 [AnTuTu 官方下載](https://antutu.com/)

另測官方 AnTuTu Lite 10.0.4-OB4，內建 Refinery 場景回報 RTX 5060 的 VirGL renderer，後續讀不到場景 shader 並退出，測試也沒有產生總分。

在隔離實例中，搭配 VirGL OpenGL ES 使用 SwiftShader 可列出 CPU Vulkan 裝置，但魚眼／模糊測試在圖形緩衝區配置時失敗。reDroid 的純軟體模式可跑完該子測試的計算，退出時仍記錄了 `SIGABRT`。這項實驗尚未驗證完整 UX 分數，也不代表 RTX 的 Vulkan 效能。 [reDroid 圖形模式](https://github.com/remote-android/redroid-doc#configuration)

#### Windows 單層 VM 的硬體 Vulkan 驗證

同一台 RTX 5060 電腦上，以 WINQ-EMU Alpha 10 的 QEMU 11.0.0 在 Windows 使用 WHPX 啟動 Debian 13。VirtIO GPU 開啟 `blob=true,venus=true,hostmem=4G` 後，Debian 的 Vulkan 裝置回報 `Virtio-GPU Venus (NVIDIA GeForce RTX 5060)`。此 VM 使用獨立磁碟覆疊層。 [WINQ-EMU Alpha 10](https://github.com/cmspam/winq-emu/releases/tag/alpha10) · [VirGL renderer 的 Windows Venus 實作](https://github.com/cmspam/winq-emu-virglrenderer)

將同一個 reDroid 16 映像裡的 gralloc 切到內建 `cros`，並替換為使用 Android NDK r28c 編譯的 Mesa 26.2.5 Venus HAL，Android 先後成功建立 Vulkan 1.1、1.2 和 1.3 instance，各自列出同一張 NVIDIA RTX 5060。原映像的 Mesa 24.0.8 要求跨 VirtIO 裝置共享，會在 QEMU 上回報 `required kernel param 5 is missing`。Mesa 上游已將這項能力改為選用。桌面控制台的舊版 WSL2 後端（已移除）曾使用此路徑。 [Mesa 上游修正](https://gitlab.freedesktop.org/mesa/mesa/-/merge_requests/29040) · [Mesa Android 建置說明](https://docs.mesa3d.org/android.html)

Android 原生測試以 `vkQueueSubmit` 送出緩衝區填值指令，在同一張 RTX 5060 上正確讀回 1,024 個 32 位元值。原始驅動無法匯入 VirGL 配置的 Android 視窗緩衝區，建立 Vulkan swapchain 時中止，堆疊經過 `vn_get_memory_dma_buf_properties`。AnTuTu 的 Vulkan 魚眼／模糊項目也在這裡中止，整輪測試停在 84%。

隔離 VM 的修正由兩個補丁組成（已自 repo 移除，以下僅保留紀錄）。

1. Windows VirGL renderer 補丁 套用於 WINQ-EMU renderer 的 `alpha10` 分支，基準為 `e80354b`。視窗緩衝區無法匯入時會回傳 `VK_ERROR_INVALID_EXTERNAL_HANDLE`，Vulkan context 可繼續執行。
2. Android Mesa Venus 補丁 套用於 Mesa 26.2.5，使用 Android NDK r28c 編譯為 `vulkan.virtio.so`。替代呈現路徑預設關閉。請在隔離的 reDroid 內執行 `setprop debug.mesa.venus.copy.present 1`，再啟動測試程式。遇到上述匯入錯誤時，RTX 5060 先完成 Vulkan 渲染，再經 CPU 把像素複製到 Android 視窗緩衝區。這會增加每幀的複製與同步成本。

最終補丁的 Android 原生測試在關閉替代路徑時回傳 `VK_ERROR_INVALID_EXTERNAL_HANDLE`，開啟後成功建立 swapchain 並讀回預期的紅色像素。AnTuTu 12.0.4 的兩個魚眼／模糊項目都完成渲染和計算，子程序退出時仍記錄到 Android HWUI 的 `pthread_mutex_lock called on a destroyed mutex`。

在 4 個 vCPU、8 GiB RAM、RTX 5060 的隔離 VM 上，啟用替代呈現路徑的初版完成了 AnTuTu 12.0.4 的 UX 階段，約 10 分鐘後進入結果頁。三個標準 3D 程序載入 x86_64 Unreal 函式庫後仍各在約 1–2 秒內退出，GPU 分項為 0。結果頁另顯示 root 提示及 9% 的剩餘儲存空間。

| 總分 | CPU | GPU | MEM | UX |
| --- | --- | --- | --- | --- |
| 1,266,244 | 728,917 | 0 | 316,454 | 220,873 |

##### GPU 0 分的 Vulkan 相容性

在 WINQ-EMU 的 NVIDIA Vulkan 後端追蹤 AnTuTu 12.0.4 時，三個 Unreal 程序都建立了 Vulkan 裝置，並在查詢 `VK_FORMAT_ASTC_8x8_UNORM_BLOCK` 後自行退出。退出前未觀察到建立圖形管線。Windows 的 NVIDIA 驅動及 Android 的 Venus 裝置都回報 `textureCompressionASTC_LDR=false`，ASTC 8×8 的圖像格式也沒有可用的功能旗標。這個缺口影響標準 3D 場景，先前完成的 UX 魚眼／模糊測試使用其他格式。

在隔離 VM 試過另外兩個 Vulkan 驅動。SwiftShader 提供 ASTC 8×8，但 Unreal 改在 JNI 載入 `com.epicgames.unreal.MessageBox01` 時中止。以 Ika 的 Mesa 26.3.0 補丁建置的 Windows Dozen 可在同一張 RTX 5060 上提供 ASTC 和 ETC2，Android 也能列出兩項能力。這個組合仍無法為呈現測試的 staging buffer 配置相容的 host-visible、coherent 記憶體，`vkQueuePresentKHR` 回傳 `VK_ERROR_FEATURE_NOT_PRESENT`，標準 3D 場景仍提前退出。 [Ika 的圖形後端與 Dozen 解碼](https://github.com/DesktopECHO/ika/blob/main/GRAPHICS.md)

要讓 reDroid 跑完 GPU 項目，Vulkan 後端需要實際解碼 ASTC 紋理，並讓 Android 正常上傳資源和呈現畫面。gfxstream 已有 ASTC 解碼，可作為 Windows 單層 VM 的替代後端候選。驗證條件是 AnTuTu 的 3D 場景實際渲染並產生 GPU 分數。 [gfxstream 的紋理解碼實作](https://android.googlesource.com/platform/hardware/google/gfxstream/+/b09d20f9d591c7f8b3d4a0ea85e21c629ad7a89e/host/vulkan/VkDecoderGlobalState.cpp)

##### Windows gfxstream 驗證

在同一台 RTX 5060 電腦，以官方 Android Emulator 37.4.2、WHPX、gfxstream 和 Android 16 x86_64 建立對照組。虛擬裝置使用 6 個 vCPU、8 GiB RAM 和 1080×1920 解像度。啟動時傳入 `-gpu host -feature Vulkan,VulkanAstcLdrEmulation`，Android 的 Vulkan 驅動回報 RTX 5060、`textureCompressionASTC_LDR=true` 和可用的 ASTC 8×8 格式。使用與 reDroid 驗證相同的 AnTuTu 12.0.4 主程式和 3D 資源包，場景實際呈現畫面，測試約 20 分鐘後進入結果頁。分數由 AnTuTu 的線上驗證頁顯示。 [Android Emulator 圖形加速](https://developer.android.com/studio/run/emulator-acceleration)

| 總分 | CPU | GPU | MEM | UX |
| --- | --- | --- | --- | --- |
| 2,034,204 | 1,241,163 | 171,805 | 278,558 | 342,678 |

GPU 分項中，Seasons: Cottage 為 125,463，Coastline: Stone Haven 為 46,342。Seasons: Ray Tracing 顯示不支援。當時結果頁在 CPU 1,241,163 分旁顯示「Defeated 99% of users」。後面的 reDroid 配置使用不同 Android 映像，初次由 4 個 vCPU 執行。比較 CPU 時對照原始分數和客體配置。

在 reDroid 的單層 VM 路徑上，已在 Windows 自行建置 crosvm `9596d8c` 和 gfxstream `ea1439d`。套用 [Windows VirtIO 網路佇列補丁](scripts/patches/crosvm-windows-net-queue.patch) 後，crosvm 透過 WHPX 啟動 Debian 13。GPU 參數為 `backend=gfxstream,vulkan=true,wsi=vk,egl=true,gles=false,glx=false,surfaceless=false,context-types=gfxstream-vulkan`。測試時停用客體的 DRM fbdev 模擬（`drm_kms_helper.fbdev_emulation=0`），保留 Vulkan render node。Debian 的 Mesa 26.2.5 gfxstream 驅動回報 `Virtio-GPU GFXStream (NVIDIA GeForce RTX 5060)`，並讀回全部 1,024 個透過 Vulkan 指令寫入的 32 位元值。 [crosvm](https://chromium.googlesource.com/crosvm/crosvm/+/9596d8cb7e254e9b1925679a473fc914825bebbd) · [gfxstream](https://github.com/google/gfxstream/tree/ea1439df5e8bd079248d2e5eabf18db4010aa32b)

在另一份隔離磁碟啟動 reDroid 16 時，加入 `gfxstream-gles` capset 和 `gles=true`。Android 端使用 Ika 261116 的 Cuttlefish Vulkan 和 EGL 驅動，並讓它們各自載入同版本的私有 libc++。將 reDroid 的 CrOS gralloc 以 `minigbm` 名稱提供給 gfxstream 後，Android 完成開機，Vulkan 1.1、1.2、1.3 都能列出 RTX 5060。Android 原生測試讀回 1,024 個預期值，並確認 `textureCompressionASTC_LDR=1` 及 ASTC 8×8 的 optimal tiling 功能值 `0xd401`。 [Ika 261116 發行版](https://github.com/DesktopECHO/ika/releases/tag/261116)

原始 gfxstream 後端在處理 `vkAcquireImageANDROID` 後寫回一個 4 位元組的 `VkResult`。Ika 261116 的 Android Vulkan 驅動以非同步方式送出同一個 opcode，接著直接執行下一個 Vulkan 呼叫。多出的回覆會使後續讀取錯位，原生視窗測試的 `vkCreateCommandPool` 因此收到規格外的回傳值。 [Android Vulkan 的 swapchain 實作](https://source.android.com/docs/core/graphics/implement-vulkan#acquire_image)

Ika 261116 的 guest 同樣不讀取 `vkResetFences` 和 `vkResetCommandPool` 的回覆。它只在觀察到 host 等待通知時才喚醒 host，因此 host 宣告休眠後要再檢查一次一般和大量資料的指令 ring，才能處理兩次讀取之間送達的指令。這兩項配套來自 Ika 261116 的 host 補丁。 [Ika gfxstream host 補丁](https://github.com/DesktopECHO/ika/tree/261116/src/base/cvd/build_external/gfxstream)

Ika 模式在指令 ring 暫時沒有資料時，最多多等 200 微秒才休眠，讓一批 Vulkan 指令可連續處理，減少透過 VMM 喚醒 host 的開銷。桌面操作優先沿用已連線的 ADB 通道，通道失效時會重新連線。

在 gfxstream `ea1439d` 套用 [Ika 261116 Vulkan 相容性補丁](scripts/patches/gfxstream-android-async-acquire.patch) 後，重新建置 Windows 的 `gfxstream_backend.dll`。使用 Ika 261116 驅動的 crosvm 程序須設定 `ANDROID_GFXSTREAM_IKA_261116=1`，三個指令才會使用非同步回覆格式。只設定舊的 `ANDROID_GFXSTREAM_ASYNC_ACQUIRE_IMAGE=1` 仍只會改變取圖指令。

使用同一份 Android 16 guest 做 A/B 驗證。只啟用舊的取圖相容模式時，重設 fence 後的第一次 `vkGetFenceStatus` 誤讀到 `VK_SUCCESS`。啟用完整模式後，重設 fence 和 command pool 後都讀到預期的 `VK_NOT_READY`。可用 [Vulkan 回覆回歸測試](scripts/gfxstream-wire-smoke.c) 重現。以 Android NDK 的 `x86_64-linux-android28-clang` 搭配 `-lvulkan` 編譯，再於測試客體上執行產生的程式。

完整模式也通過 Android 原生 Vulkan swapchain 提交、呈現及讀回，得到預期的紅色像素 `RGBA(255,0,0,255)`。EGL 測試也在交換緩衝區後讀到相同像素。

Android 桌面合成需要從 EGLImage 取用 Android 圖形緩衝區。Windows 端 ANGLE 使用 D3D11 時，EGLImage 紋理繫結測試失敗，Android 的桌面截圖整張透明。為 crosvm 程序設定 `ANDROID_GFXSTREAM_EGL=1` 和 `ANGLE_DEFAULT_PLATFORM=vulkan` 後，EGL 回報 RTX 5060 的 Vulkan 後端，桌面出現正常圖層，EGLImage 測試也能在 GPU 和 CPU 端讀回紫色像素 `RGBA(255,0,255,255)`。

在只啟用取圖相容模式的測試中，AnTuTu 12.0.4 曾停在 Unreal 3D 場景的黑畫面。擷取的 GameThread 堆疊顯示它在 gfxstream 的 `AddressSpaceStream` 等待 `vkGetPhysicalDeviceExternalSemaphoreProperties` 回覆。加入完整協定相容模式後，Unreal 可以建立 Vulkan 裝置並提交指令。它仍在建立圖形管線前自行退出，三個場景程序各執行約 0.7–1.5 秒。

另一個問題在 Windows 的 `VulkanAllocateHostMemory`。建立需要 shader device address 的緩衝區時，host 加入了外部 host pointer 匯入條件。這些緩衝區繫結的配置需要 `VkMemoryAllocateFlagsInfo`，gfxstream 的配置流程已經對這類配置跳過 host pointer 匯入。額外條件卻讓 NVIDIA 驅動回報的 `memoryTypeBits` 從 `0x1f` 縮成 `0x0f`，排除了 Unreal 所需的可由 CPU 存取的顯示記憶體。 [Vulkan 的緩衝區繫結規則](https://docs.vulkan.org/refpages/latest/refpages/source/vkBindBufferMemory.html)

套用 [GPU 位址緩衝區記憶體補丁](scripts/patches/gfxstream-buffer-device-address-memory.patch) 後，帶有 `VK_BUFFER_USAGE_SHADER_DEVICE_ADDRESS_BIT` 的緩衝區沿用驅動原本可用的記憶體類型。以相同的 reDroid 16 和 RTX 5060 重跑時，`memoryTypeBits` 恢復為 `0x1f`，Unreal 繼續建立 shader 和圖形管線並完成 GPU 項目。

在支援可由 CPU 存取的顯示記憶體的 GPU 上，執行 `gfxstream-wire-smoke --device-address` 可檢查帶有 GPU 位址的緩衝區能否配置、繫結、取得有效位址並映射到 CPU。

在 Windows gfxstream 原始碼目錄套用兩個補丁後，重新建置 `gfxstream_backend` 目標。

```powershell
git -C $GfxstreamSource apply "$RedroidRepo/scripts/patches/gfxstream-android-async-acquire.patch"
git -C $GfxstreamSource apply "$RedroidRepo/scripts/patches/gfxstream-buffer-device-address-memory.patch"
cmake --build $GfxstreamBuild --config Release --target gfxstream_backend
```

> 此段記錄當時的兩個補丁與驗證結果；目前支援光追的完整補丁順序見[Windows gfxstream 光線追蹤支援](#windows-gfxstream-光線追蹤支援2026-12-16)。

兩個補丁都啟用的 reDroid 16 隔離 VM 以 4 個 vCPU、8 GiB RAM、1080×1920 解像度和 RTX 5060 完成 AnTuTu 12.0.4，約 14 分半鐘到達結果頁。測試開啟了 Vulkan 指令追蹤。結果頁顯示可能有 root 權限及 7% 的剩餘儲存空間，這組數字可用於確認相容性。

| 總分 | CPU | GPU | MEM | UX |
| --- | --- | --- | --- | --- |
| 2,054,718 | 802,983 | 515,593 | 337,585 | 398,557 |

GPU renderer 為 `Virtio-GPU GFXStream (NVIDIA GeForce RTX 5060)`。Seasons: Cottage 得 432,556，Coastline: Stone Haven 得 83,037，Seasons: Ray Tracing 顯示不支援。WSL2／VirGL 實例需要切換至下面的 WHPX 設定檔才能在桌面程式中使用這個 Vulkan 後端。

##### Windows gfxstream 光線追蹤支援（2026-12-16）

AnTuTu 12.0.4 的 Seasons: Ray Tracing 需要 Android Vulkan 驅動與 Windows gfxstream renderer 同時支援 `VK_KHR_acceleration_structure`、`VK_KHR_ray_query`、`VK_KHR_ray_tracing_pipeline` 等光追命令。舊版 gfxstream `ea1439d` 的序列化程式只涵蓋一般 Vulkan 命令，客體也沒有這些擴充，因此場景顯示不支援。

這次分成 host 與 Android guest 兩部分補齊：

- Windows host 的 [gfxstream 光線追蹤補丁](scripts/patches/gfxstream-ray-tracing.patch) 以 Mesa 26.3.0 的 gfxstream Vulkan codegen 重新產生 host decoder、sub-decoder 與 cereal 序列化程式，加入光追擴充的命令與結構，並補上 `vkCreateRayTracingPipelinesKHR` 建立的 `VkPipeline` handle 包裝。`VkDeviceOrHostAddressKHR`、`VkDeviceOrHostAddressConstKHR` 與 `VkAccelerationStructureGeometryDataKHR` 三個 union 以原始位元組傳遞，避免把裝置位址當指標解參考。`ppBuildRangeInfos` 與 `ppMaxPrimitiveCounts` 的內層陣列改依每個 `pInfos[i].geometryCount` 序列化，修正多重幾何 BLAS 造成 host 讀取不足而 device lost 的問題。也為 CMake 的 MSVC 編譯選項加上保護，並讓指令 ring 在休眠前短暫輪詢的設定在標準同步回覆模式預設啟用（`ANDROID_GFXSTREAM_RING_POLL=0` 可停用），降低客體與 host renderer 往返喚醒延遲。
- Android guest 的 [Mesa gfxstream 驅動補丁](scripts/patches/mesa-gfxstream-ray-tracing.patch) 將 gfxstream Vulkan HAL 換成啟用光追的 Mesa 26.3.0 gfxstream 驅動，於 `ResourceTracker` 加入光追擴充白名單、匯出 `HMI` 與 Vulkan ICD 入口、補上 Android native window 與 AHardwareBuffer stub，並以產生的序列化程式傳遞光追結構與 pointer-to-const-pointer 參數。批次描述子更新路徑另補上 `VK_DESCRIPTOR_TYPE_ACCELERATION_STRUCTURE_KHR` 的暫存、commit 與 update template 支援，因此可重新啟用 `VulkanBatchedDescriptorSetUpdate`，避免每個指令緩衝區提交前逐一送出描述子更新。可搭配 [codegen 補丁](scripts/patches/mesa-gfxstream-ray-tracing-codegen.patch) 追蹤產生器的變更。客體驅動使用標準同步回覆，桌面啟動器因此不再設定 `ANDROID_GFXSTREAM_IKA_261116=1`；既有 Ika host 補丁仍保留，未設定該環境變數時使用標準回覆格式。
- [guest 驅動建置腳本](scripts/build-gfxstream-rt-guest.sh) 會在 WSL2 準備 Mesa 26.3.0、Meson 與 Android NDK r27c、建置 gfxstream shim 依賴、套用補丁並產出 `vulkan.ranchu.so`，同時編譯 [RT 探測程式](scripts/gfxstream-rt-probe.c)。

重新建置 Windows host 時，依序套用下列補丁後建置 `gfxstream_backend` 目標：

```powershell
git -C $GfxstreamSource apply "$RedroidRepo/scripts/patches/gfxstream-android-async-acquire.patch"
git -C $GfxstreamSource apply "$RedroidRepo/scripts/patches/gfxstream-buffer-device-address-memory.patch"
git -C $GfxstreamSource apply "$RedroidRepo/scripts/patches/gfxstream-windows-async-resize.patch"
git -C $GfxstreamSource apply "$RedroidRepo/scripts/patches/gfxstream-ray-tracing.patch"
cmake --build $GfxstreamBuild --config Release --target gfxstream_backend
```

客體驅動建置與部署：

```bash
GFXSTREAM_SOURCE=/path/to/gfxstream bash scripts/build-gfxstream-rt-guest.sh
sudo bash scripts/windows-gfxstream-rt-install.sh \
    "$HOME/.local/share/redroid-gfxstream-rt/vulkan.ranchu.so" \
    /path/to/guest/gfxstream-vendor
```

將新產生的 `gfxstream_backend.dll` 放入 WHPX 設定檔的 `host-optimized` 目錄，並以 `adb` 將 `gfxstream-rt-probe` 推送至 WHPX 客體執行。探測程式會建立 BLAS 與 TLAS，回報 `RAY_QUERY_RESULT 1.0 0.0 1.0 1.0` 與 `TRACE_RAYS_RESULT 1.0 3.0 1.0 1.0`，代表 ray query 與 ray tracing pipeline 都在 Windows GPU 上實際命中測試三角形。

以 WHPX 客體（8 vCPU、8200 MiB RAM、60 Hz、1080×1920、GLES 合成）完整執行 AnTuTu 12.0.4：測試前清除 `com.antutu.benchmark.full` 的 `*_fps` 與 `*_fps_data` 快取、force-stop 兩個 AnTuTu 套件，再以每 30 秒 ADB 輪詢前景與程序，結果頁出現後再次 force-stop `com.antutu.ABenchMark` 與 `com.antutu.benchmark.full`。GPU 分頁已列出 `Seasons: Ray Tracing` 並計入分數，不再顯示不支援。結果頁 GPU renderer 為 `Virtio-GPU GFXStream (NVIDIA GeForce RTX 5060)`。光追完成、但尚未啟用批次描述子更新與 ring 輪詢時，同設定完整跑分為總分 3,253,865、GPU 782,440；完成效能調整後：

| 項目 | 調整前 | 調整後 | 提升 |
| --- | ---: | ---: | ---: |
| 總分 | 3,253,865 | 3,925,009 | +20.6% |
| CPU | 1,319,446 | 1,392,863 | +5.6% |
| GPU | 782,440 | 1,336,974 | +70.9% |
| MEM | 446,791 | 461,375 | +3.3% |
| UX | 705,188 | 733,797 | +4.1% |

三個 GPU 場景的結果如下（皆為 offscreen，`*_on_fps` 為 0）：

| 場景 | GPU 分數 | 調整前 GPU 分數 | 平均 FPS | 最短–最長 FPS | 時間 | FPS 提升 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Seasons: Ray Tracing | 191,736 | 109,091 | 48.541 | 42.281–54.187 | 24.742 秒 | +75.8% |
| Seasons: Cottage | 834,027 | 520,155 | 52.787 | 44.335–60.396 | 22.752 秒 | +60.3% |
| Coastline: Stone Haven | 311,211 | 153,194 | 54.030 | 43.265–69.721 | 16.676 秒 | +103.1% |

調整後結果頁另顯示 root 提示、剩餘儲存空間 17%，以及「This score is abnormal」警告（表示效能超出一般 redroid 裝置指紋的預期範圍）；GPU 三場景的原始結果檔與量測值仍完整保存於 `com.antutu.benchmark.full` 資料目錄。

##### WHPX 更新率與資源配置實測

2026-12-07 在同一台 Core i7-13700KF／RTX 5060 主機查看正在運行的 `windows-gpu` 實例，SurfaceFlinger 回報 **30 Hz**（每幀約 33.33 ms）。AnTuTu 12.0.4 的既有結果頁顯示下列分項，並顯示剩餘儲存容量 **7%** 和 root 提示。這些是當時畫面上的分數。

| CPU | GPU | MEM | UX |
| --- | --- | --- | --- |
| 945,548 | 1,137,802 | 396,837 | 640,033 |

使用獨立磁碟、6 vCPU、8200 MiB RAM 和相同 Windows renderer 驗證新設定。SurfaceFlinger 回報 **60 Hz**（每幀約 16.67 ms）。Android 尺寸為 1080×1920，scrcpy 以 720×1280 預覽，Windows 使用 D3D11VA 解碼。連續捲動 Android 設定頁時，預覽的穩定區間約為 **59–60 FPS**。GLES 與 Vulkan 合成都達到這個區間，單輪捲動的 Android 設定頁幀時間 p95 分別為 17 和 18 ms，因此預設保留 GLES。此測試適用於設定頁捲動，遊戲和其他 App 的輸出依各自負載而定。

另一次測試使用 8 vCPU、8200 MiB RAM、60 Hz、Android 900×1600／400 DPI，沿用 H.264 和 Windows D3D11VA 解碼。每組交替測兩次約 10 秒的 Android 設定頁捲動。兩組的解碼紋理同為 912×1600，編碼器會對齊寬度。

| 預覽設定 | 預覽幀率中位數 | 客體 CPU 時間平均 | Windows scrcpy CPU 時間平均 |
| --- | ---: | ---: | ---: |
| 預設 | 60 FPS | 11.81 秒 | 0.61 秒 |
| 上限 30 FPS | 30 FPS | 7.85 秒 | 0.21 秒 |

限制預覽幀率後，這組捲動測試的客體 CPU 時間少了約 34%，Android 顯示器仍為 60 Hz。這組數字量的是預覽負載。 [scrcpy 影格率](https://github.com/Genymobile/scrcpy/blob/master/doc/video.md#frame-rate)

在同一個隔離實例以「WHPX 儲存」將 raw 磁碟從 32 GiB 擴為 34 GiB，重啟後 `/data` 可用空間從約 21 GiB 增至 22 GiB。另用四個並行程序讀寫共 512 MiB，分別測試預設 VirtIO block 設定和 crosvm 的 `multiple-workers`。三次測試的讀取中位數為 1757 與 1115 MiB/s，寫入中位數為 687 與 528 MiB/s，保留預設設定。這些是客體以 direct I/O 讀寫測試檔的數字，Windows 的磁碟快取仍可能影響結果。 [crosvm VirtIO block 選項](https://crosvm.dev/doc/crosvm/crosvm/cmdline/struct.RunCommand.html#structfield.block)

**WHPX 4 KiB 隨機 I/O 與 RAM 延遲**

2026-12-08 在同一顆 NVMe SSD 上測試 WHPX 隔離實例，配置為 8 vCPU、8200 MiB RAM、34 GiB raw 磁碟，測試時關閉預覽。客體每次使用同一個 512 MiB ext4 測試檔，佇列深度為 1。以 `O_DIRECT` 隨機讀取，寫入另外使用 `O_DSYNC`。依序測 Windows 檔案快取開啟的預設模式、`direct=true`、`async-executor=overlapped`，最後再測一輪預設。每輪各跑三次。原生 Windows 對照使用同一顆 SSD 上的另一個測試檔，讀取採無緩衝模式，寫入採 write-through。Windows API 與客體 ext4 的同步寫入會經過不同的快取與持久化路徑。 [Windows 檔案緩衝](https://learn.microsoft.com/windows/win32/fileio/file-buffering)

| 模式 | 讀取 p50 | 讀取 p95 | 同步寫入 p50 | 同步寫入 p95 |
| --- | ---: | ---: | ---: | ---: |
| WHPX 預設 | 118 µs | 178 µs | 158 µs | 230 µs |
| WHPX `direct=true` | 172 µs | 278 µs | 241 µs | 530 µs |
| WHPX `overlapped` | 152 µs | 246 µs | 174 µs | 232 µs |
| 原生 Windows | 47 µs | 66 µs | 13 µs | 26 µs |

表內數字為各次測量的 p50 或 p95 再取中位數。兩輪預設模式的同步寫入 p50 分別為 209 和 119 µs，顯示同一設定也會隨開機輪次波動。`direct=true` 的讀取和寫入延遲均高於兩輪預設，`overlapped` 的同步寫入落在兩輪預設之間，因此保留現有磁碟模式。

單執行緒在 256 MiB 記憶體中隨機追蹤指標。WHPX 兩輪預設的中位延遲為 148 和 111 ns，原生 Windows 為 175 ns。這次使用各平台的編譯器與配置器，數字適合觀察波動。這輪量測未重跑 AnTuTu，無法把微測試的落差換算成 MEM 分數。

**同日重測。** 使用相同實例配置和測試程式，對調 `overlapped` 與 `direct=true` 的測試順序，並在實例測試前後量測原生 Windows。WHPX 各測試期間的 Windows CPU 使用率中位數為 24–30%，可用 RAM 取樣均在 82 GiB 以上。預設模式前後兩次開機的讀取 p95 分別為 123 與 213 µs，同步寫入 p95 為 271 與 201 µs。原生 Windows 的讀取 p95 為 67 µs，接近初測的 66 µs。

| 模式 | 初測讀取 p95 | 重測讀取 p95 | 初測同步寫入 p95 | 重測同步寫入 p95 |
| --- | ---: | ---: | ---: | ---: |
| WHPX 預設 | 178 µs | 166 µs | 230 µs | 244 µs |
| WHPX `direct=true` | 278 µs | 243 µs | 530 µs | 255 µs |
| WHPX `overlapped` | 246 µs | 206 µs | 232 µs | 235 µs |

重測的 `direct=true` 同步寫入 p95 回到預設兩輪的波動範圍。兩種候選模式在兩次比較中的合併讀取 p95 均高於預設。WHPX 預設模式的 RAM 延遲中位數從 135 降到 102 ns。用與初測完全相同的 Windows 執行檔讀取 RAM，延遲中位數也從 175 降到 111 ns。初測期間未記錄相同的主機計數器，因此無法把差異歸因於某一項負載。

**VirtIO 同步寫入追蹤與 write-through 原型。** 2026-12-08 用同一個 Windows crosvm 執行檔在 8 vCPU、8200 MiB RAM 的隔離實例，以預設 write-back、write-through、預設 write-back 的順序測試。三輪共用同一個 512 MiB ext4 檔案，預覽關閉。原型以 `FILE_FLAG_WRITE_THROUGH` 打開 raw 磁碟，客體看到 write-through 模式。核心追蹤記錄到 32 次 4 KiB 同步寫入在預設模式下送出 32 次額外的 `FLUSH`，原型則送出 0 次。使用原型寫入後，正常重啟前後的檔案 SHA-256 一致。 [Windows 檔案開啟旗標](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew)

| 測試 | 預設 write-back | write-through 原型 |
| --- | ---: | ---: |
| 4 KiB 隨機讀取 p95 | 133 µs | 240 µs |
| 4 KiB 隨機同步寫入 p95 | 253 µs | 198 µs |
| 8 個程序並行 4 KiB 讀取 | 53,805 IOPS | 35,846 IOPS |
| 128 KiB 順序寫入，每 128 MiB 同步一次 | 337 MiB/s | 63 MiB/s |

測試驗證了同步寫入可少一次 VirtIO 往返。整顆磁碟採 write-through 時，每筆普通寫入也會要求持久化，這組順序寫入吞吐量下降約 81%。讀取也較慢，因此桌面啟動流程採用預設 write-back。重測 `mq-deadline` 時的讀寫優勢隨輪次改變。`packed-queue` 在 Windows `run-mp` 的 vhost-user block 前端未協商成功，客體仍使用 split queue。這組數據來自底層微測試。 [VirtIO 區塊裝置規格](https://docs.oasis-open.org/virtio/virtio/v1.3/virtio-v1.3.html)

同日用 AnTuTu 12.0.4 完整重跑，兩輪共用同一個 34 GiB raw 磁碟、8 vCPU、8200 MiB RAM，並關閉 scrcpy。預設 write-back 的 MEM 為 **389,444 分**，write-through 原型為 **368,624 分**，低 **5.35%**。每種模式各跑一次。兩輪的 MEM 欄位均無異常標記，AnTuTu 結果頁均提示裝置可能已 root，並顯示儲存剩餘 18%。

**MEM 子項與 P-core 對照。** 同一個隔離實例保留 write-back、8 vCPU、8200 MiB RAM。在 Core i7-13700KF 上把 crosvm 的 VM 工作程序暫時限制於 P-core。RAM 短測依序使用預設、P-core、P-core、預設，每輪各取三筆，隨機指標追蹤延遲中位數從 **106.02 降到 93.94 ns**，記憶體複製頻寬從 **13.92 增到 15.09 GB/s**。

| AnTuTu 12.0.4 | RAM 三項 | 儲存五項 | MEM |
| --- | ---: | ---: | ---: |
| 預設排程 | 243,842 | 145,602 | 389,444 |
| VM 工作程序限 P-core | 283,406 | 173,034 | 456,440 |

完整 AnTuTu 每種模式各跑一次，P-core 這輪 MEM 高 **17.2%**。這輪的 MEM 欄位無異常標記，CPU 和總分被 AnTuTu 標為異常。兩輪相隔一段時間，分數差也可能受主機負載影響。另讀取目前桌面實例的既有結果，MEM 為 **392,001**，其中 RAM **197,863**、儲存 **194,138**。該結果頁顯示儲存剩餘 21%，查詢當下的 Android `/data` 實際剩餘 81%，兩者應分開記錄。

以 8 個 vCPU、60 Hz 和相同的隔離磁碟重跑 AnTuTu 時，Vulkan 合成在首個 3D 場景出現黑畫面。GLES 合成可以呈現同一測試的畫面，App 仍透過 gfxstream Vulkan 使用 RTX 5060。Vulkan 合成保留為實驗選項。

Windows 的 `vulkaninfo` 在 RTX 5060 上列出 `VK_KHR_acceleration_structure`、`VK_KHR_ray_tracing_pipeline` 和 `VK_KHR_ray_query`。Android 的 `adb shell cmd gpu vkjson` 回報同一張卡的 gfxstream 裝置，但未列出這三項。這版 gfxstream 依照已產生的命令支援清單過濾客體可見的擴充。Seasons RT 需要 Windows renderer 和 Android Vulkan 驅動支援光追命令、裝置位址及同步，並以端到端渲染測試驗證。後續已由 [Windows gfxstream 光線追蹤支援](#windows-gfxstream-光線追蹤支援2026-12-16) 補齊。 [gfxstream](https://github.com/google/gfxstream) · [Khronos Vulkan 光追指南](https://github.com/KhronosGroup/Vulkan-Guide/blob/main/chapters/extensions/ray_tracing.adoc)

| 分項 | 實測與調整方向 |
| --- | --- |
| CPU | 每組交替測三次、每次兩秒。4 vCPU 的 OpenSSL 多程序 SHA-256 中位數為 9.52 GB/s，6 vCPU 為 13.69 GB/s。可先以 6 vCPU 測多執行緒提速，再以同一顆磁碟和客體設定比較 AnTuTu。 |
| MEM | 當時的 12 GiB 客體磁碟剩約 2.1 GiB，隔離測試磁碟擴為 32 GiB 後剩約 21 GiB。比較分數時應記錄當次測試的剩餘空間，並分別查看 RAM 頻寬、延遲和儲存 I/O。測試的 8200 MiB RAM 配置未使用 swap，增加 RAM 的效益要以記憶體壓力判斷。 |
| UX | 用 60 Hz 比較捲動和互動表現，保持 Android 解析度一致。若要測 Android 本身，可用桌面遠端命令 `hide` 關閉預覽，讓不同組的影像編碼負載一致。 |

**8 vCPU 完整重跑。** 繼續使用相同的隔離磁碟、8200 MiB RAM、60 Hz、1080×1920、GLES 合成和 RTX 5060，關閉預覽後跑完 AnTuTu 12.0.4，約 11 分半到達結果頁。Seasons: Cottage 得 802,766，Coastline: Stone Haven 得 345,845。結果頁把總分和 CPU 項目標記為異常，另有 root 提示，因此以下保留原始量測值供同機診斷。

| 總分 | CPU | GPU | MEM | UX |
| --- | --- | --- | --- | --- |
| 3,665,377 | 1,436,570 | 1,148,611 | 388,892 | 691,304 |

在同一台 8 vCPU 客體上用 `taskset` 限定 CPU 範圍，交替執行三次 OpenSSL SHA-256，各取兩秒。4 個工作程序中位數為 **9.80 GB/s**，8 個為 **18.49 GB/s**。這組測試獨立驗證了增加可用 vCPU 對多執行緒 CPU 工作的收益。

##### WHPX RAM 映射與寫入實測

2026-12-08 在同一台 Windows 主機上建立一個獨立的 WHPX 測試分割區。宿主先配置一頁 RAM 並映射給客體。客體執行一條 x86 store 指令後，Windows 程式從原先配置的頁面讀到被改寫的值。這與 crosvm 映射 reDroid 客體 RAM 所用的 `WHvMapGpaRange` 是同一套 API。 WHPX 記憶體路徑

再用同一份 256 MiB、單執行緒的 x86 SSE2 寫入測試交替量測，Windows 測試執行緒和 WHPX VM 工作程序均限制於 P-core。下表取中位數。

| 環境 | 一般寫入 | 非暫存寫入 |
| --- | ---: | ---: |
| Windows 原生，4 KiB 頁面 | 16.37 GB/s | 44.28 GB/s |
| WHPX／reDroid，強制 4 KiB | 15.71 GB/s | 40.04 GB/s |
| WHPX／reDroid，預設 2 MiB THP | 16.00 GB/s | 40.69 GB/s |

Android `/proc/self/smaps` 確認預設配置的 256 MiB 全由 2 MiB 透明大頁面支援。在 reDroid 內，每個 4 KiB 區段取一條快取線做隨機指標追蹤，預設延遲為 **24.06 ns**，強制 4 KiB 頁面時為 **31.59 ns**。

同一隔離實例的 ext4 磁碟使用 write-back。以另一個 512 MiB 檔案測佇列深度 1 的 4 KiB 隨機讀取，客體 p95 為 **128 µs**，同一顆 NVMe 上的 Windows 原生 p95 為 **56 µs**。RAM 寫入頻寬和儲存 I/O 延遲各自反映不同的效能成本。

##### 讀取 AnTuTu 結果

早期以獨立的 ADB 結果擷取工具從 Android UI XML 讀取 AnTuTu V12 的總分、分項與異常標記；這些效能紀錄保留作為同一測試機不同後端與補丁版本的比較依據。日常操作與裝置控制已整合在 reDroid Desktop GUI。

原生顯示補丁的隔離建置也用這個 CLI 完成 AnTuTu 12.0.4。配置為 8 vCPU、8200 MiB、60 Hz、1080×1920、GLES 合成和 RTX 5060，測試期間關閉 scrcpy。結果頁在約 11 分半後回報總分 **3,596,063**、CPU **1,303,793**、GPU **1,163,506**、MEM **453,711**、UX **675,053**。兩個 3D 場景分別為 836,860 和 326,646。結果頁顯示 root 和儲存空間提示，總分及分項皆未標記為異常。這輪驗證 Android Vulkan 測試可以在新建置上完成。 Windows 原生顯示驗證

已有準備好的 Debian／reDroid 客體磁碟時，可在 reDroid Desktop 的「設定 → reDroid 設定」選擇 WHPX 設定檔，或從「設定 → WHPX 設定管理」建立與驗證設定檔，由桌面程式直接透過 WHPX 啟動 crosvm。客體需有 Binder、VirtIO GPU、Ika 261116 的 EGL／GLES 驅動配置，以及[啟用光線追蹤的 Mesa gfxstream Vulkan HAL](scripts/patches/mesa-gfxstream-ray-tracing.patch)（見 [Windows gfxstream 光線追蹤支援](#windows-gfxstream-光線追蹤支援2026-12-16)）。主機需提供支援 WHPX 與 gfxstream 的 Windows crosvm、上面建置的 DLL，以及 ANGLE 的 DLL 目錄。

桌面程式會為 crosvm 程序設定 gfxstream 和 ANGLE，並使用設定視窗中的記憶體、vCPU、更新率、介面合成器與客體參數。在封裝模式（沒有開發 repo，使用內嵌 payload）啟動時，會直接把 `gfxstream_directory` 指向解壓後的內嵌 host DLL 目錄；若設定檔提供 `guest_vendor_directory` 或客體中可偵測到 `*/hal-compat/vulkan.ranchu.so`，桌面程式會在 SSH 就緒後以 SCP 傳送內嵌 `vulkan.ranchu.so`，備份原驅動並重新啟動設定檔指定的客體容器（`guest_container`，未指定時嘗試使用第一個執行中的容器）。可用環境變數 `REDROID_USE_PROFILE_GFXSTREAM=1` 停用內嵌 host DLL，或用 `REDROID_DISABLE_GUEST_DEPLOY=1` 停用客體驅動自動部署。開機記錄寫入虛擬磁碟旁的 `*.gfxstream-logs` 目錄（含 `launch.log` 與 `serial.log`）。由客體關機後，VM 程序會結束。

###### 透過桌面程式啟動

在 crosvm `9596d8c` 同時套用 `scripts/patches/crosvm-windows-*.patch`（Windows VirtIO 網路佇列、本機 SSH／ADB 轉發與原生顯示），重建支援 `whpx,gpu,gfxstream,gfxstream_display,net,slirp,qcow` 的 Windows 版本。轉發只監聽 Windows 的 `127.0.0.1`。在 WSL2 可直接執行 `scripts/build-crosvm-windows.sh` 自動抓取 pinned crosvm／minijail、套用補丁並建置 Release 或 LTO（`REDROID_CROSVM_PROFILE=lto` 預設，`release` 可選；`REDROID_GFXSTREAM_IMPORT_DIR` 指向含 `gfxstream_backend.lib` 的 host build 目錄，未設定時自動搜尋）。手動建置步驟如下：

```powershell
git -C $CrosvmSource apply "$RedroidRepo/scripts/patches/crosvm-windows-net-queue.patch"
git -C $CrosvmSource apply "$RedroidRepo/scripts/patches/crosvm-windows-loopback-forward.patch"
git -C $CrosvmSource apply "$RedroidRepo/scripts/patches/crosvm-windows-scanout-completion.patch"
git -C $CrosvmSource apply "$RedroidRepo/scripts/patches/crosvm-windows-scanout-window.patch"
$env:GFXSTREAM_PATH = "$GfxstreamBuild/host"
Push-Location $CrosvmSource
cargo build --release --locked --no-default-features --features balloon,gpu,gfxstream,gfxstream_display,whpx,net,slirp,qcow
Pop-Location
```

gfxstream host 解碼器的熱門 Vulkan 命令（viewport／scissor／push constants、pipeline barrier、bind pipeline／descriptor set 追蹤、descriptor 更新與提交配置）由 [decoder fast paths 補丁](scripts/patches/gfxstream-decoder-fast-paths.patch) 加速；客體 Mesa 的 descriptor 更新、update-template、push descriptor、command staging 與 queue submit 由 [descriptor fast paths 補丁](scripts/patches/mesa-gfxstream-descriptor-fast-paths.patch) 加速。`scripts/prepare-gfxstream-source.sh` 與 `scripts/build-gfxstream-rt-guest.sh` 會依序套用這些補丁；host display 隱藏或最小化時由 [hidden-present copy 補丁](scripts/patches/gfxstream-hidden-present-copy.patch) 略過 swapchain GPU 呈現複製，可見時對同尺寸同格式改用 `vkCmdCopyImage`。

WHPX launcher 以 write-back 的 `--block` 設定啟動 VirtIO 磁碟，並在混合式 P/E-core CPU 上以 `SetProcessAffinityMask` 將 crosvm 限制在 SMT 效能核心執行緒（可用 `REDROID_DISABLE_CPU_AFFINITY=1` 停用）；host gfxstream 掃描視窗預設為隱藏，scrcpy 預覽使用 D3D11VA 硬體解碼，桌面視窗最小化或被 cloaked 時會暫停 scrcpy 非 UI 執行緒（預覽音訊也會暫停），還原後自動恢復。完整量測與淘汰方案見 [效能實測紀錄](docs/performance.md)。

客體在 reDroid 容器啟動後執行 [客體網路腳本](scripts/windows-gfxstream-guest.sh)。腳本設定 VirtIO 網路的 `10.0.2.15`，並透過 `socat` 將 5555 轉給 Docker bridge 上的容器。客體的 SSH 服務接受設定檔指定的金鑰，該帳戶需能執行 `sudo -n /sbin/poweroff` 供桌面程式關機。設定檔可使用相對路徑，基準為 JSON 所在的目錄。

對於使用 Ika 和 minigbm 的 crosvm 客體，把 [客體 GPU 啟動腳本](scripts/windows-gfxstream-gpu-config.sh) 複製到 Debian，設定為可執行，並將檔案唯讀綁定到容器的 `/vendor/bin/gpu_config.sh`。reDroid 在 SurfaceFlinger 啟動前執行此腳本。若容器本身在 `/init` 參數已指定 `androidboot.redroid_fps`，移除該參數即可由 WHPX 設定提供更新率。

```json
{
  "crosvm": "host/crosvm.exe",
  "gfxstream_directory": "host",
  "angle_directory": "angle",
  "disk": "redroid.raw",
  "kernel": "vmlinuz",
  "initrd": "initrd.img",
  "root_partition_id": "9c59b48e-60ed-4f25-b1db-4229190b622f",
  "guest_parameters": "",
  "ssh_user": "redroid",
  "ssh_identity": "ssh_key",
  "ssh_known_hosts": "known_hosts",
  "ssh_host_key_alias": "",
  "guest_vendor_directory": "/opt/gfxstream-vendor",
  "guest_container": "redroid"
}
```

`guest_vendor_directory` 與 `guest_container` 可省略；省略後者時會嘗試自動偵測。也可以用 GUI 的「設定 → WHPX 設定管理」編輯上述欄位並驗證路徑。

在桌面選擇「設定 → reDroid 設定 → WHPX 設定檔」，設定本機 SSH／ADB 連接埠，例如 15729 和 15758。啟動後，狀態列應顯示 `Virtio-GPU GFXStream`，遠端狀態的 `backend` 會是 `whpx-gfxstream`。WHPX 儲存欄位擴大設定檔指定的 Windows `.raw` 映像。本程式已不支援切換到 WSL2 後端。

若變更 SSH 連接埠，在 `ssh_known_hosts` 為新連接埠放入同一把客體主機公鑰，或以 `ssh_host_key_alias` 指定檔案內既有的主機金鑰名稱。

## 啟動

reDroid Desktop 的 GUI 只支援 Windows WHPX／gfxstream 後端。請先準備 WHPX 設定檔，或從「設定 → WHPX 執行環境下載」下載／匯入執行環境；客體準備與設定方式見 [透過桌面程式啟動](#透過桌面程式啟動)。

需要 64 位元 Windows 11 與已啟用的 WHPX 虛擬化。執行 `target\release\redroid-desktop.exe` 或把 `dist\redroid-desktop.exe` 複製到其他資料夾執行；不需要安裝 WSL2 發行版、QEMU 或管理 `.wslconfig`。第一次啟動 WHPX 時會解壓內嵌圖形成品；大型 crosvm、核心、initrd、ANGLE 與 VM 磁碟由 sidecar 下載或既有資料夾匯入。

> 下列 WSL2／QEMU 段落是舊版後端的歷史研發紀錄；目前程式與 release 流程已不包含 WSL2 直跑、WSL2 MicroVM、QEMU 或 WSL 發行版管理。相關 WSL2 腳本、補丁與可執行指令已自 repo 移除，以下僅保留歷史數據與說明。

首次啟動會在客體裡安裝 Docker、編譯並載入 `ashmem`，再啟動 reDroid。完成後狀態列會顯示 ADB 位址、SurfaceFlinger renderer 與更新率。下方是測試機 RTX 5060 的驗證輸出。

```text
Android booted. ADB: 127.0.0.1:15558
GLES: Mesa, virgl (D3D12 (NVIDIA GeForce RTX 5060)), OpenGL ES 3.1 Mesa 24.0.8
```

桌面程式會直接嵌入 scrcpy 畫面。若要在外部使用 Android Platform Tools 或 scrcpy，可安裝後從終端機連到狀態列顯示的 ADB 位址。

```powershell
adb connect 127.0.0.1:15558
scrcpy --serial 127.0.0.1:15558 --require-audio
```

[Android Platform Tools](https://developer.android.com/tools/releases/platform-tools) · [scrcpy](https://github.com/Genymobile/scrcpy)

scrcpy 會把 Android 的輸出音訊透過 ADB 傳到 Windows，並使用 Windows 目前的音效輸出裝置播放。`--require-audio` 會在音訊無法初始化時回報錯誤。只想看畫面時，可以把它換成 `--no-audio`。 [scrcpy 音訊文件](https://github.com/Genymobile/scrcpy/blob/master/doc/audio.md)

QEMU 以 SDL 離屏渲染啟動。Android 開機後，可透過桌面控制台操作。客體 Linux 主控台的輸出保存在實例目錄的 `guest-serial.log`。Docker Desktop 的容器清單屬於它自己的 Docker Engine；microVM 的容器可在客體中以 `sudo docker ps` 查看。

### WSL2 直跑 reDroid

設定視窗的「WSL2 直跑（Binder）」後端使用 WSL2 utility VM 的 Linux 核心直接執行 reDroid 16 容器，省掉巢狀 QEMU。核心建置以 Microsoft WSL2-Linux-Kernel 的 x86-64 WSL 設定為基礎（測試時使用 `linux-msft-wsl-6.18.58.1`，腳本預設依目前核心版本推導對應 tag），加入 BinderFS、DMA-BUF system heap 和 EROFS。每個實例有獨立的 Binder 裝置。套件包含 reDroid 16 的軟體圖形配置器所需的 `ashmem_linux` 模組。 [Microsoft WSL 核心](https://github.com/microsoft/WSL2-Linux-Kernel) · [reDroid 的 WSL2 核心需求](https://github.com/remote-android/redroid-doc/blob/master/deploy/wsl.md)

`ashmem_linux` 透過專用的核心符號匯出連結 `shmem_zero_setup`，以符合 x86 的核心間接分支檢查。 核心補丁 · 模組補丁

舊版 WSL2 核心建置腳本已移除；以下僅保留 `.wslconfig` 設定方式與實驗紀錄。歷史腳本原本會從目前 WSL2 核心版本推導 Microsoft `linux-msft-wsl-*` tag，並可用 `--coherent` 建置 Venus 路徑使用的實驗版 `dxgkrnl`，輸出 `bzImage` 與 `modules.vhdx`。將兩個檔案複製到 Windows 本機，並將下列項目合併到 `%USERPROFILE%\.wslconfig` 的 `[wsl2]` 區段，使用實際的 Windows 絕對路徑。

```ini
[wsl2]
kernel=C:\\WSL\\reDroid\\bzImage
kernelModules=C:\\WSL\\reDroid\\modules.vhdx
```

這項核心設定套用到所有 WSL2 發行版。結束正在使用的 WSL 工作後，執行 `wsl --shutdown` 讓 WSL2 下次啟動時載入新核心。要還原時，移除這兩項設定後再關閉一次 WSL。 [WSL 核心與模組設定](https://learn.microsoft.com/en-us/windows/wsl/wsl-config)

舊版 GUI 的「設定 → WSL2 直跑核心管理」（已移除）可套用既有核心：在選定發行版的使用者家目錄尋找已建置的 `redroid-wsl-kernel` 成品，複製到 `%LOCALAPPDATA%\reDroid Desktop\wsl-binder` 並更新 `%USERPROFILE%\.wslconfig`（保留其他設定並備份為 `.wslconfig.redroid-backup`）；也可呼叫舊版核心建置腳本（已移除，可選 coherent 修補）後套用。完成後仍需執行 `wsl --shutdown` 讓新核心生效。

在「設定 → reDroid 設定」選擇「WSL2 直跑（Binder）」後端，設定實例名稱、ADB 連接埠、記憶體與 vCPU，套用後由主視窗啟動；狀態列會顯示 ADB 位址與目前圖形模式。完成核心設定並重新啟動 WSL 後再開啟桌面程式即可。

實例名稱可指定獨立的 Podman 容器和 `/data` volume；其他實例需使用不同的 ADB 連接埠。記憶體與 vCPU 設定容器的資源上限，Android 解析度由「畫面 → Android 解析度」設定。關機時會釋放容器及 Binder 裝置，後續啟動會重新掛載該實例的資料卷。

2026-12-08 在 Windows 11 的 Ubuntu WSL2 實測。reDroid 16 回報開機完成，Windows ADB 能開啟 Android 設定，重啟後 `/data` 的測試檔仍存在。Android 和 WSL2 回報同一個 `6.18.58.1-microsoft-standard-WSL2-redroid` 核心，WSL2 內未啟動 QEMU。

#### WSL2 直跑的 VirGL GPU 橋接

指定的 Android App 可透過 Unix socket 將 GLES 指令交給 WSL2 內的 `virgl_test_server`。主機 Mesa D3D12 經 `/dev/dxg` 在 Windows GPU 上渲染。顯示時，Mesa 將結果讀回 reDroid 的 Android 視窗緩衝區，再交給 SurfaceFlinger 合成。這條路徑需要一次像素讀回，SurfaceFlinger 和其他 App 繼續使用 ANGLE／SwiftShader。目前加速範圍為一般 GLES 視窗與離屏渲染，Vulkan 和依賴 EGL 原生緩衝區匯入的功能未納入。 [Mesa 原始碼](https://archive.mesa3d.org/mesa-24.0.8.tar.xz) · [Microsoft WSLg GPU 架構](https://github.com/microsoft/wslg)

從 repo 根目錄建置 Bionic 驅動。WSL2 需具備前述 Binder 核心和可用的 `/dev/dxg`。建置指令以一般使用者執行（不要加 `-u root`），讓產物放在該使用者的家目錄快取。自製 `reDroid-WSL` 已包含所需套件；若使用自備發行版，請先安裝與下方相容的開發套件。

在「設定 → reDroid 設定」選擇「WSL2 直跑（Binder）」後端，將實例命名為 `virgl`、ADB 連接埠設為 `15968`、WSL GLES 設為「VirGL」，並在「VirGL App」填入 `com.android.settings`，套用後由主視窗啟動。外部操作也可用 ADB：

```powershell
adb connect 127.0.0.1:15968
adb -s 127.0.0.1:15968 shell am force-stop com.android.settings
adb -s 127.0.0.1:15968 shell am start -a android.settings.SETTINGS
```

「VirGL App」接受逗號分隔的套件名稱，會替換該實例的 App 選擇清單；填入 `reset` 可清空清單，重新開啟 App 後生效。實例執行中的重新啟動會沿用原本的 GPU 模式；如需切回純軟體模式，在設定視窗將「WSL GLES」改為「ANGLE／SwiftShader」後重新啟動。多實例使用不同的實例名稱與 ADB 連接埠。狀態列與「設定 → WSL2 圖形日誌」會顯示目前 renderer 及啟動與重連記錄。

桌面程式的新 WSL2 直跑實例預設採用「自動」GPU 模式。第一次開機若成功啟用 VirGL，會為 Android「設定」（`com.android.settings`）開啟硬體加速。開機時先驗證 VirGL，若缺少驅動或 renderer 無法用，會使用 ANGLE。執行中 renderer 停止後，背景程序會嘗試重新啟動並驗證像素讀回。重連失敗時先以 ANGLE 服務重新開啟的 App，重連後恢復原先的 App 選擇。重新開啟受影響的 App 會建立新的圖形 context。已在隔離容器驗證這個過程，scrcpy 預覽持續連線。

使用 NVIDIA GeForce RTX 5060 實測（其他 D3D12 GPU 可在設定填入名稱片段或留空自動選取）。Android Bionic 探針回報 `virgl (D3D12 (NVIDIA GeForce RTX 5060))`，讀回 RGBA `255 0 0 255`。Android「設定」載入橋接驅動後能正常顯示，並以 CLI 擷取到 720 × 1280 畫面。此測試未測量 Vulkan、AnTuTu 分數或 FPS。

「WSL 更新率 (Hz)」可在設定視窗填入 15、30 或 60，留空沿用實例原值或客體設定。新的 WSL2 直跑實例預設為 15 Hz。狀態列會顯示 SurfaceFlinger 回報的實際更新率。

在 RTX 5060 與 720 × 1280 解析度，交替捲動 Android「設定」四輪。以下數字為每種配置兩輪的範圍。

| 顯示更新率 | App 驅動 | 每輪畫出幀數 | App 幀時間 p95 |
| ---: | --- | ---: | ---: |
| 15 Hz | ANGLE／SwiftShader | 70 | 69 ms |
| 15 Hz | VirGL／D3D12 | 69 | 21–22 ms |
| 60 Hz | ANGLE／SwiftShader | 264 | 5–6 ms |
| 60 Hz | VirGL／D3D12 | 265 | 17 ms |

60 Hz 的四輪中，每輪最後 119 個有效幀間隔的中位數都是 16.67 ms。另一次對 VirGL 捲動使用核心 uprobes 量測，共記錄 161 幀。GPU 等待與像素讀回包含的傳輸處理耗時中位數為 2.870 ms，當中的中間複製為 0.171 ms。寫入 Android 視窗緩衝區為 0.403 ms，從 VirGL 開始讀回到送出 Android 緩衝區為 3.285 ms。這些結果適用於 Android「設定」的捲動工作負載。

更新後，VirGL 的完整視窗幀由 vtest 的共享讀回區直接寫入 Android 視窗緩衝區。用同一實例重測，更新前 161 幀各有一次中間複製，該複製耗時中位數為 0.235 ms。更新後 159 幀的中間複製呼叫為零，視窗像素、旋轉與解析度切換都通過驗證。GPU 讀回和最後一次視窗複製仍在管線內。 VirGL 呈現補丁

另以相同的 720 × 1280／60 Hz 重做 CPU 對照。每種模式捲動兩輪，畫出 256–259 幀。合計 Android 容器的 cgroup CPU 時間和 WSL renderer 的 CPU 時間平均為 ANGLE／SwiftShader **8.62 秒**、VirGL **1.36 秒**，該工作負載低約 **84%**。

以實際緩衝區測試匯入路徑。Android 的 ANGLE 可將 RGBA `AHardwareBuffer` 當作 EGLImage 並讀回紅色。WSL Mesa D3D12 的 EGL 未提供 `EGL_EXT_image_dma_buf_import`，從 `/dev/dma_heap/system` 配置的 DMA-BUF 匯入時回傳 `EGL_BAD_PARAMETER`。使用相機或影片外部紋理的 App 可保留 ANGLE。WSL2 直跑的 SurfaceFlinger 回報 ANGLE／SwiftShader，`hwcomposer.redroid` 經 HWC 1.1 轉接。要讓 VirGL 匯入 Android 原生緩衝區並由 RTX 合成，還需要可共享的 gralloc 配置和跨程序同步。

##### Vulkan socket 測試

WSL2 發行版的 Mesa Dozen 26.3.0 在 RTX 5060 上正確讀回 `vkCmdFillBuffer` 寫入的 1,024 個值，並以 ASTC 8×8 紋理取樣讀回紅色。Android 透過 Venus 的 vtest socket 也會列出 RTX 5060、`textureCompressionASTC_LDR=true` 和 ASTC 8×8 optimal tiling 旗標 `0xd401`。 [Mesa Venus 的 vtest 說明](https://docs.mesa3d.org/drivers/venus.html#vtest) · [Ika 的 Dozen 補丁](https://github.com/DesktopECHO/ika/tree/f334e427b708e6710f3a9fe36142dd0d286a3bc7/src/tools/mesa)

Venus 建置腳本 會在 WSL 使用者快取建置 Dozen、virglrenderer 與 Android Vulkan HAL。測試腳本會在指定實例的私有掛載命名空間內載入 HAL。2026-12-14 在 RTX 5060 上通過三項檢查。GPU 複製後的 512 個值全部相符，Android Vulkan shader 取樣 ASTC 8×8 紋理讀回 `255,0,0,255`，三張經 Android swapchain 送出的 64 × 32 畫面通過逐像素比對。測試腳本的使用者與 GPU 名稱片段皆可省略，分別會自動使用 WSL 預設使用者與系統預設 D3D12 顯示卡；多 GPU 時可像 `NVIDIA` 或 `AMD` 一樣指定片段。 記憶體探針 · ASTC 探針 · Android swapchain 探針

舊版 Venus 建置與測試腳本已移除，以下僅保留實驗紀錄。

預設探針使用共享暫存區，由 App 呼叫 `vkFlushMappedMemoryRanges` 和 `vkInvalidateMappedMemoryRanges` 同步 CPU 與 GPU。直接匯入共享 `memfd` 時，WSL 的 D3D12 `OpenExistingHeapFromFileMapping`、`OpenExistingHeapFromAddress` 和 `OpenExistingHeapFromAddress1` 都回傳 `E_NOTIMPL`。測試 renderer 預先載入 WSL 的 `libd3d12core.so`，GPU 工作完成後也已驗證 Vulkan 裝置及實例正常銷毀。 [D3D12 共享 heap](https://learn.microsoft.com/en-us/windows/win32/direct3d12/shared-heaps)

實驗版 `dxgkrnl` 可把 renderer 已擁有的 D3D12 CPU 映射以檔案描述符交給 Android Venus。Android `vkMapMemory` 映射的是同一份 `HOST_COHERENT` GPU 配置。RTX 5060 的 Vulkan 探針已驗證 512 個數值從 Android 寫入、由 GPU 複製、再由 Android 讀回，全程未呼叫 flush 或 invalidate。WSL 的獨立程序探針也確認，釋放配置後再讀舊映射會收到 `SIGBUS`。 WSL 核心補丁 · virglrenderer 補丁

RTX 5060 亦支援 CPU 可見的 GPU upload heap。實驗性 Dozen 補丁提供對應的裝置本機 coherent 緩衝區類型，並在 Android 驗證 27,459,584 位元組配置中的 GPU 複製結果。這項功能透過 `REDROID_DZN_GPU_UPLOAD=1` 啟用，且只對硬體回報支援時提供。後續修正見[下方 WSL2 直跑的 Venus／Dozen GPU 實驗](#wsl2-直跑的-venusdozen-gpu-實驗2026-12-15)。 Dozen 補丁

額外的實驗性頂點輸入補丁可透過 `REDROID_DZN_REMAP_VERTEX_16=1` 處理特定的 `R32_UINT` 位置 16 輸入，並在有可用位置時保留其資料。Android Venus 的正反兩組測試各驗證 256 個像素。後續修正見下方實驗說明。 頂點輸入補丁

用 `--coherent` 建置核心後，將該次輸出的 `bzImage` 和 `modules.vhdx` 設為 `.wslconfig` 的 `kernel` 和 `kernelModules`，重啟 WSL2，再對執行中的 reDroid 實例測試。Android 視窗仍使用 CPU 複製來呈現。

舊版 coherent 核心與 Venus 測試指令腳本已移除。

舊版 WSL2 曾用兩個 WSL 程序驗證 GPU 圖像共享（腳本已移除）：Vulkan 在 RTX 5060 上寫入圖像，透過 Unix socket 的 `SCM_RIGHTS` 傳送 `OPAQUE_FD`，另一個 D3D12 OpenGL 程序匯入同一配置、建立 EGLImage，並讀回 512 個洋紅像素。接收程序在執行前會關閉繼承的圖像描述符。探針先在 Vulkan 端等待 GPU 完成。另測跨程序匯入 Vulkan timeline semaphore 時，D3D12 `OpenSharedHandle` 回傳 `E_INVALIDARG`，直接透過 `/dev/dxg` 的 `LX_DXOPENSYNCOBJECTFROMNTHANDLE2` 也回傳 `EINVAL`。Android 的 gralloc 緩衝區仍需要可供 D3D12 匯入的配置，以及讓 SurfaceFlinger／HWC 消費該緩衝區的同步路徑。 WSL 跨程序 EGLImage 探針

##### AnTuTu 的 WSL2 直跑測試

2026-12-14 在隔離的 WSL2 實例執行 AnTuTu 12.0.4，配置為 8 vCPU、8 GiB RAM、1080 × 1920 和 60 Hz。啟用 Venus 的 AnTuTu 主程式與三個 3D 場景程序均建立了 RTX 5060 Vulkan 裝置。場景隨即退出，Cottage 和 Coastline 的測試檔各記錄 `0.0` FPS。完整流程在 UX 魚眼／模糊子測試失敗後返回首頁，未產生結果頁。

單獨啟用 Venus 重測魚眼／模糊子測試時，Vulkan 裝置可初始化，但該子測試需要 `HOST_COHERENT` 記憶體。在找不到相容類型時，它將 `UINT32_MAX` 傳給 `vkAllocateMemory`。加上索引檢查後，重測確認驅動回傳 `VK_ERROR_OUT_OF_DEVICE_MEMORY`。AnTuTu 隨後存取配置失敗的緩衝區，仍在 App 的 `Buffer::SetData` 崩潰。 Venus 暫存區補丁

##### WSL2 直跑的 Venus／Dozen GPU 實驗（2026-12-15）

2026-12-15 在同一個隔離 WSL2 直跑容器繼續修正 Venus／Dozen 與 guest gralloc，Unreal 的 Seasons 與 Coastline 場景可以完成並寫出結果檔，AnTuTu 流程也能通過先前卡住的 1080P 影片解碼與轉檔項目。

修正內容（相關補丁與腳本已自 repo 移除，以下僅保留紀錄）：

- Dozen 主機驅動：
  - 保留 `libd3d12` 載入到程序結束，避免 WSL 的 `libd3d12core.so` 留下 pthread TSD 解構器，程序結束時在 `vkDestroyRingMESA` 跳到已解除映射的位址。 補丁
  - 對 `STORAGE_BUFFER`、`STORAGE_TEXEL_BUFFER` 與 `SHADER_DEVICE_ADDRESS` 用途的緩衝區將大小對齊 4 位元組，避免 D3D12 raw UAV `NumElements=1` 建立失敗。 補丁
  - `nir_to_dxil` 使用非致命 logger；Unreal 部分可選 compute shader 的 `@rq_initialize` 尚未實作時只回報失敗，不再觸發 `UNREACHABLE` 中止。 補丁
  - 接受 Unreal 頂點 shader 宣告但未使用的 `gl_Layer` 輸出，補上 `ShaderViewportIndexLayerEXT`、`ShaderLayer` 與 `ShaderViewportIndex` 能力。 補丁
  - 相容 UAV 補丁 在缺少有效 UAV 時改用 SRV fallback，避免建立無效 D3D12 UAV 移除裝置。
  - descriptor pool reset 補丁 只重設實際配置過的 descriptor set，不再每次 `vkResetDescriptorPool` 掃描整個 `maxSets`；Unreal 3D 場景在 Offscreen 模式下每幀會重置／配置／更新數百次 descriptor pool 與 set，這個修正降低主機端 CPU。
  - idle queue fence 補丁 只在提交包含 query signal 時才送出內部 `queue->fence` D3D12 signal，避免沒有 query 的提交多一次 signal。
  - descriptor pool 快取補丁 依 `VkDescriptorPoolCreateInfo` 快取已銷毀的 descriptor pool（最多 512 個），重用時重置配置游標與 inline uniform 資料，避免 Unreal 大量建立／銷毀 pool 時重複走 WSL D3D12 的 descriptor heap／upload buffer 配置與釋放路徑；另在 bindless buffer descriptor 加入每個 `VkBuffer` 的單筆 custom descriptor 快取，重複的 UBO range 不再每次計算 hash、加鎖查表。
  - descriptor fast paths 補丁 讓已快取的 descriptor pool 可依容量重用（不再要求 `VkDescriptorPoolCreateInfo` 的 descriptor 類型順序與數量完全相同，並預留 bindless set 對齊所需的 descriptor 空間），Unreal 場景中 `vkCreateDescriptorPool` 主機端時間約減半；對常見的 bindless 單一 descriptor 更新直接寫入 bindless map、對整段 buffer 更新走快速路徑，避免每筆 descriptor 的通用 range 疊代與重複查詢。另快取未變動的 graphics／compute sysvals root constants、以小陣列堆疊處理常見 barrier 數量（僅大量 barrier 才配置 heap），並在 bindless 模式下略過未使用的 alternate／extra descriptor offset 查詢。
- WSL2 主機 virglrenderer：
  - fast-objects 補丁 以分層陣列取代 Venus host 端物件表的 hash table 查詢（Venus object id 由 guest 單調遞增），大幅降低大量 `vkUpdateDescriptorSets`、`vkCmdBind*` 與 descriptor pool 操作時的 CPU；同時避免 ring seqno 等待者在已被喚醒後仍重複收到 `cnd_signal`。
  - vtest 共享同步補丁 將 vtest protocol 提升到版本 5：vtest server 以 `memfd` 配置 16384 個 64 位元 sync slot，透過 `SCM_RIGHTS` 傳給 guest，並在 `vtest_signal_sync` 更新共享值；guest 可直接以原子讀取查詢 fence 狀態，不必每次 `vkGetFenceStatus` 都走 socket 同步往返。舊 protocol 4 的 guest 仍可向新版 server 取得版本 4 並回退 socket 讀取。
  - vtest 共享同步 futex 喚醒補丁 在 host 每次更新共享 sync 值時遞增 memfd 第一個 slot 的 generation 並以 `FUTEX_WAKE` 喚醒等待者，讓 guest 可直接在共享記憶體上睡眠等待 fence／semaphore 而不必傳送 `VCMD_SYNC_WAIT` socket 指令與接收 eventfd。
- Android Venus HAL：
  - coherent 補丁 改用 `debug_get_bool_option` 讀取 `debug.mesa.redroid.venus.coherent`、`debug.mesa.venus.copy.present` 等 Android 屬性；先前的 `getenv` 在 App 程序中讀不到屬性，會使 Venus 沒有 advertize `ANDROID_native_buffer`，ANGLE 無法初始化圖形顯示。
  - present 快取補丁 快取 copy-present 的 staging buffer、記憶體映射、command pool、command buffer 與 fence，不再每幀建立／銷毀物件及呼叫 `QueueWaitIdle`；同寬 stride 時使用單次 `memcpy`。這對一般 Vulkan 視窗呈現有效，Offscreen 量測主要仍受 Unreal 與 Dozen 的 CPU／GPU 路徑影響。
  - buffer device address 快取補丁 在 guest 端依 `VkBuffer` 快取 `vkGetBufferDeviceAddress` 的結果，並在 `vkBindBufferMemory2` 重綁時失效。Unreal 每個世代在場景中呼叫約 29,600 次，原本每次都是同步 Venus ring 往返，實測 RenderThread 平均每次等待約 0.3–0.4 ms、整段場景累計約 8.5 秒；快取後只保留每個 buffer 第一次查詢。
  - 非同步 copy-present 補丁 將 `AHardwareBuffer` 的 CPU 回寫移至專用工作執行緒：RHI 執行緒只記錄並送出 GPU copy、建立 `sync_file` fence，隨即回傳給 Android swapchain；工作執行緒等待 GPU copy fence 後再 `memcpy` 到 AHB 並以 `SW_SYNC_IOC_INC` 觸發 fence。佇列上限為一個執行中加一個排隊中的工作，避免一次累積過多影格；`vkDestroyImage` 會等待該影像的待完成工作。若 `/dev/sw_sync` 不存在則回退到原本的同步等待路徑。
  - guest vtest 共享同步補丁 在 protocol 5 握手時接收共享 sync 記憶體映射；`vtest_sync_read` 直接讀取共享 slot，`vtest_sync_write`／reset 則同步以 release 原子寫入共享 slot 再送出原本的 host 指令，避免讀到重置前的舊 fence 值。
  - guest vtest 共享同步 futex 等待補丁 讓 `vtest_wait` 在所有等待中的 sync id 都位於共享 slot 時直接檢查共享值，未滿足時以 short timeout 的 `FUTEX_WAIT` 在共享 generation 上睡眠，由 host（或 guest 寫入 sync 時）喚醒，避免每次等待都做 socket 往返、接收 fd 與 poll eventfd；sync id 超出共享範圍或無共享映射時仍回退原本的 server 等待路徑。
  - ring size 補丁 將預設 Venus instance ring 由 128 KiB 增至 512 KiB，降低大量提交時的 ring-space 等待與 indirect command upload。相同條件下以獨立 socket A/B 測試，Seasons Offscreen 由約 **64.9 FPS** 提升到約 **69.3–69.6 FPS**。
- WSL2 `sw_sync` 核心模組：
  - WSL 實驗核心雖有 `CONFIG_SYNC_FILE=y`，但 `CONFIG_SW_SYNC` 未啟用，Android App 無法取得可延後觸發的 sync_file。新增 模組來源、建置腳本 與 部署腳本，以目前核心的 `drivers/dma-buf/sw_sync.c` 編譯外部模組 `sw_sync_mod.ko`，並註冊 `/dev/sw_sync` misc 裝置。部署腳本會把模組安裝到 `/lib/modules/$(uname -r)/updates/redroid/`、載入模組，並在指定容器中建立權限 0666 的 `/dev/sw_sync`；容器重啟後需再執行一次部署腳本建立裝置節點。
- reDroid guest gralloc：
  - 新增 gralloc 實作 與 NDK 建置腳本。模組保留原本 48 位元組的 `private_handle_t` 佈局，將格式、寬高與 stride 打包在原本未使用欄位，實作 YV12 與彈性 `YCbCr_420_888` 等的 `alloc` 與 `lock_ycbcr`。這修正了軟體 HEVC／AVC decoder 在 `C2AllocatorGralloc` 的 `lockYCbCr (err=-38)`，AnTuTu 的 1080P 影片解碼與轉檔不再卡在 Loading。
  - allocator 程序不再預先 `mmap` 每個 ashmem buffer；改由 client mapper 在 `registerBuffer`／首次 lock 時延遲映射，並在 `unregisterBuffer` 解除映射，避免每次配置洩漏一份 ashmem mapping 造成 8 GiB 容器 cgroup OOM。
- Android EGL YUV 轉接層（`mediaType=0` 影片紋理）：
  - 新增 轉接層、符號清單、NDK 建置腳本 與 容器部署腳本。轉接層取代 `/system/lib64/libEGL_angle.so`，把其餘 EGL 入口轉發到改名為 `libEGL_anglz.so` 的原始 ANGLE；只攔截 `EGL_NATIVE_BUFFER_ANDROID` 的 YV12／YCbCr 緩衝區。
  - 緩衝區優先由 ES3 shader 將 Y、U、V 平面直接轉成 RGBA 紋理（只上傳約 5.5 MiB，而非轉換後 RGBA 的 14.7 MiB），其他情況退回 SIMD／SSE2 CPU 轉換；輸出紋理依 EGL context、尺寸與格式快取重用，再以 `EGL_GL_TEXTURE_2D` 建立一般的 ANGLE EGLImage 供 SurfaceTexture 綁定。這樣繞過 guest Venus 缺少 AHardwareBuffer external-memory 擴充造成的 `eglCreateImageKHR` 0x300c 失敗，AnTuTu `mediaType=0` 場景的 EGLImage 錯誤由 2,008 次降為 0。
  - 部署腳本會把原始 `libEGL_angle.so` 備份在容器 `/data/local/tmp/egl-angle-yuv-shim/`，並以原子替換安裝轉接層與 `libEGL_anglz.so`；`--restore` 可還原。由於 zygote 會預載 `libEGL_angle.so`，部署或還原後需重啟容器（或 zygote）讓新程序載入。
- WSL2 直跑網路：
  - slirp4netns 的網路介面名稱是 `tap0`，Android 16 的 `EthernetTracker` 只追蹤 `(usb|eth)\d+`，而 `EthernetConfigStore` 讀取的是 `/data/misc/apexdata/com.android.tethering/misc/ethernet/ipconfig.txt`。新增 網路修正腳本，把介面改名為 `eth0`、寫入兩份靜態 `ipconfig.txt`（IP 10.0.2.100/24、閘道 10.0.2.2、DNS 10.0.2.3 與 8.8.8.8）並重啟 framework 讓設定生效；AnTuTu 結果頁才能連線顯示線上驗證分數。

快速 GPU 場景驗證方式（繞過完整 AnTuTu 流程；`mediaType=1` 用於純 GPU 場景快速量測，`mediaType=0` 用於驗證 YV12 SurfaceTexture／EGLImage 影片路徑，量測腳本可把 `--ei com.android.module.app.3d.mediaType` 改為 0）：

```bash
# 將 127.0.0.1:15958 換成實例的 ADB 位址。
adb -s 127.0.0.1:15958 shell am force-stop com.antutu.benchmark.full
adb -s 127.0.0.1:15958 shell am start -W -n com.antutu.benchmark.full/com.epicgames.unreal.GameActivity \
  -a com.android.module.graphics.3D_RUN \
  --ei com.android.module.app.3d.what 1 \
  --ei com.android.module.app.3d.loadType 2 \
  --ei com.android.module.app.3d.renderType 1 \
  --ei com.android.module.app.3d.mediaType 1 \
  --ei com.android.module.app.3d.loadSource 1
```

量測結果寫在組件私有目錄 `com.antutu.benchmark.full/files/UnrealGame/AnTuTuBenchmark/AnTuTuBenchmark/Saved/Results/Seasons_results_*.txt` 與 `CoastlineHD_results_*.txt`。以 RTX 5060 的 WSL2 直跑、8 vCPU、8 GiB、1080×1920、60 Hz 量測，未加 fast-objects／descriptor reset 修正前，Seasons Offscreen 平均約 **63–67 FPS**；加入 WSL2 host virglrenderer fast-objects 與 Dozen descriptor pool reset 修正並以 repo 腳本乾淨重建後，Seasons Offscreen 平均約 **70.0 FPS**（約 17.2 秒），主機 render server CPU 平均由約 37% 降至約 32%，App CPU 平均由約 48% 降至約 44%。再加入 vtest 共享同步與 512 KiB Venus ring 後，獨立 socket A/B 測試為 **64.9 → 69.3–69.6 FPS**，主 server 乾淨重建量測約 **69.3–70.0 FPS**（約 17.2–17.4 秒），App CPU 平均約 **36–37%**、render server CPU 平均約 **30–31%**。正常 AnTuTu 主程式使用 `mediaType=0` 時會經由 SurfaceTexture 為 YV12 影片緩衝區建立 EGLImage；未加 EGL YUV 轉接層前，guest ANGLE 無法對 YV12 緩衝區建立 EGLImage（實測約 2,008 次 0x300c 錯誤），影片紋理未更新。加入轉接層後 `adb -s 127.0.0.1:15958 logcat -d | grep -c "error creating EGLImage"` 為 0，`mediaType=0` 快速場景 Seasons Offscreen 約 **57.0–57.4 FPS**（約 20.9–21.1 秒，修正前約 56.5 FPS／21.3 秒），`mediaType=1` 快速場景仍可在約 **66–72 FPS** 完成（依主機負載波動，乾淨建置基準約 70 FPS／17.2 秒）。再加入 guest buffer device address 快取與非同步 copy-present（搭配 `sw_sync` fence）後，同一主機時段 A/B 兩組（正常 → 最佳化）Seasons Offscreen 為 **66.48 → 75.07 FPS** 與 **63.86 → 68.44 FPS**（約 +7–13%，依主機負載波動），乾淨建置 `mediaType=1` 快速場景常見 **68–75 FPS**；完整 AnTuTu 的 GPU 分項由 1,242,772 提升到 **1,287,962**（Seasons／Coastline Offscreen 為 **59.23／61.13 FPS**）。再加入 Dozen descriptor pool／bindless descriptor 快取與 vtest 共享同步 futex 等待後，乾淨重建的 `mediaType=1` 快速場景可達約 **76 FPS**（快速場景量測仍受主機狀態影響，常見約 72–78 FPS）；完整 AnTuTu 的 GPU 分項再提升到 **1,395,754**（Seasons／Coastline Offscreen 為 **63.83／67.22 FPS**，約 +8–10%），總分 **4,486,335**。再加入 Dozen descriptor fast paths（可重用較大容量的 descriptor pool、bindless 單筆 descriptor 直接寫入、整段 buffer descriptor 快速路徑、sysvals 快取與 stack barrier）後，乾淨重建的 `mediaType=1` 快速場景為 **77.99 FPS**（15.40 秒、`EGLImage_errors=0`）；以 host profiler 量測快速場景，`vkCreateDescriptorPool` 主機端累計時間約由 **131 ms** 降至 **37 ms**、`vkUpdateDescriptorSets` 由約 **543 ms** 降至 **503 ms**，整體目標指令時間下降約 2%。另一次完整 AnTuTu 12.0.4 驗證首次嘗試在開始約 204 秒後回到 launcher（Antutu 原生不穩定），重新啟動後第二次嘗試正常跑完，有效結果為總分 **4,325,580**、CPU **1,257,804**、GPU **1,306,083**、MEM **982,223**、UX **779,470**（Seasons／Coastline Offscreen 為 **60.10／61.88 FPS**）；此輪所有分項均受當時主機端效能狀態偏低影響（快速場景同樣常見約 72–78 FPS 波動），並非 descriptor fast paths 造成主機指令時間上升。

以同一組乾淨建置執行完整 AnTuTu 12.0.4 流程，可取得有效結果頁（裝置 root 提示仍會顯示）：

| 設定 | 總分 | CPU | GPU | MEM | UX | Seasons / Coastline Offscreen FPS |
| --- | ---: | ---: | ---: | ---: | ---: | --- |
| fast-objects／descriptor reset 修正前 | 3,953,393 | 1,271,326 | 1,171,263 | 1,061,760 | 449,044 | 54.33 / 54.31 |
| 修正後（乾淨重建） | **4,317,176** | **1,322,453** | **1,263,189** | **1,058,183** | **673,351** | **57.61 / 61.28** |
| 再加 vtest 共享同步／512 KiB ring（乾淨重建） | 4,007,786 | 1,112,352 | 1,265,874 | 958,011 | 671,549 | 57.84 / 61.12 |
| 再加 EGL YUV 轉接層（完整跑分） | 4,233,371 | 1,239,289 | 1,242,772 | **1,075,101** | 676,209 | 57.77 / 57.28 |
| 再加 BDA 快取／非同步 copy-present／`sw_sync`（完整跑分） | 4,448,882 | 1,309,172 | 1,287,962 | 1,016,822 | **834,926** | 59.23 / 61.13 |
| 再加 Dozen pool／descriptor 快取與 vtest futex 等待（完整跑分） | **4,486,335** | 1,296,789 | **1,395,754** | 994,850 | 798,942 | **63.83 / 67.22** |
| 再加 Dozen descriptor fast paths（完整跑分，主機狀態偏低輪） | 4,325,580 | 1,257,804 | 1,306,083 | 982,223 | 779,470 | 60.10 / 61.88 |

上述各輪完整流程都在約 670–702 秒完成並取得有效結果頁；加入 EGL YUV 轉接層後完整跑分的 `error creating EGLImage` 次數為 0，GPU 分項 **1,242,772** 與前兩輪接近（Seasons／Coastline Offscreen 為 57.77／57.28 FPS），總分 **4,233,371**、CPU 1,239,289、MEM 1,075,101、UX 676,209（CPU／MEM 屬於完整跑分本身的波動）。加入 BDA 快取、非同步 copy-present 與 `sw_sync` 後，完整流程約 701 秒完成，新產生 Seasons／Coastline 結果檔，GPU 分項提升至 **1,287,962**，總分 **4,448,882**（CPU 1,309,172、MEM 1,016,822、UX 834,926；CPU／MEM／UX 屬完整跑分波動）。獨立快速場景 A/B（128 KiB → 512 KiB ring）則由約 64.9 FPS 提升到 69.3–69.6 FPS。另一次使用每 10 秒 `dumpsys activity activities` 輪詢的完整跑分在約 205 秒的 CPU 子測驗重現 Antutu 原生 `libabenchmark.so` 的 null pointer crash；改成每 30 秒輪詢後完成。此崩潰位於 Antutu 自身的 `std::map` 更新路徑，與 Venus/Dozen GPU 路徑無關。另一次在快速場景測試後立即啟動完整跑分時，`ActivityScoreBench` 曾於約 1 秒後自行結束；重新啟動一次即正常進入 `GameActivity` 並於 670 秒完成。加入 Dozen pool／descriptor 快取與 vtest futex 等待後，完整流程約 758 秒完成並取得有效結果頁，新產生 Seasons／Coastline 結果檔為 **63.83／67.22 FPS**（GPU 1,395,754），此輪先前嘗試曾遇到 Antutu 原生 `libabenchmark.so` SIGSEGV 與 CPU 子測驗 worker 卡住，重新啟動後即正常完成；依使用者要求，Windows 電源計畫維持「高效能」（`8c5e7fda-e8bf-4a96-9a85-a6e23a8c635c`，不再還原為「平衡」），快速場景在不同量測時段仍會觀察到約 72–78 FPS 的主機狀態波動。加入 Dozen descriptor fast paths 後的完整流程（第二次嘗試，約 681 秒）新產生 Seasons／Coastline 結果檔為 **60.10／61.88 FPS**（GPU 1,306,083），總分 4,325,580；該次量測所有分項較前一輪最佳值低約 2–6%，與快速場景的主機狀態波動一致。

> 完整跑分前請先清除快速測試留下的 fps 快取檔：`com.antutu.benchmark.full/files/{seasons_*_fps*,coastline2_*_fps*,ray_tracing_*_fps*}`。若保留舊的快速測試結果檔，AnTuTu 主程式可能不重新啟動 3D 場景（實測 GPU 僅 483,832、Coastline 顯示 `Not Supported`）；清除後 3D 場景會正常啟動並更新 `Seasons_results_*.txt` 與 `CoastlineHD_results_*.txt`。

舊版 WSL2 Venus／Dozen 建置與部署順序（相關腳本已移除，以下僅保留歷史說明）：流程曾依序建置 Dozen、Venus HAL 與 host vtest server、`sw_sync` 核心模組、guest gralloc 與 EGL YUV 轉接層，再以舊版部署腳本設定並啟動 Venus 執行環境；該腳本原本會解析 WSL 使用者與家目錄快取，完成 `/dev/ashmem`、BinderFS 節點、`sw_sync`、Android Ethernet 設定、guest gralloc、EGL YUV 轉接層、除錯屬性、host Venus vtest server（socket 位於 `/data/local/tmp/redroid-venus/s`）以及執行期 Venus HAL bind mount。容器停止或被 WSL2 重開機後需重新執行；腳本不會把 Venus HAL 覆寫進映像 rootfs，而是在開機後才 bind mount。舊版個別部署腳本（已移除）可分別部署 `sw_sync`、EGL YUV 轉接層與 WSL 直跑網路設定。

> 共享同步依賴 WSL2 內的 host vtest server 與 Android guest HAL 一同更新；舊版建置腳本已移除，以下僅保留實驗紀錄。量測快速場景後，AnTuTu 主程式留下的 `com.antutu.ABenchMark` 結果頁可能在背景佔用 CPU；下一次量測前應同時 `am force-stop com.antutu.ABenchMark`。Venus／Dozen 路徑使用實驗版 coherent WSL 核心；若 `%USERPROFILE%\.wslconfig` 已指向該核心，請自行保留原始設定備份，並在還原時移除其中的 `kernel` 與 `kernelModules` 設定。

##### AnTuTu 的 WHPX 對照

2026-12-09 使用已有的 WHPX／gfxstream 實例執行 AnTuTu 12.0.4。配置為 8 vCPU、約 8 GiB RAM 與 1080 × 1920 的 Android 邏輯解析度。約 14 分 25 秒後，從 ADB UI XML 讀到完整分數。

| 總分 | CPU | GPU | MEM | UX |
| ---: | ---: | ---: | ---: | ---: |
| 2,717,490 | 798,289 | 996,675 | 418,185 | 504,341 |

結果頁回報 RTX 5060。Seasons: Cottage 為 714,746 分，Coastline: Stone Haven 為 281,929 分，Ray Tracing 顯示 `Not Supported`。MEM 中 RAM 三項合計 250,340，儲存五項合計 167,845。結果頁顯示 root 提示和 21% 剩餘儲存空間。

## 管理

所有管理操作都在 reDroid Desktop GUI：

- **實例選單**：「啟動」、「關機」、「重新啟動」、「重新整理」與「安裝 APK / XAPK」。
- **畫面選單**：Android 解析度、自訂解析度、畫面方向與可視大小。
- **設定選單**：reDroid 設定、系統檢查與修復、WHPX 設定管理、WHPX 執行環境下載、執行期資源與 ADB 日誌。
- **狀態列**：顯示目前操作、ADB 位址、GPU renderer 與 Android 更新率。

按「關機」會透過客體 SSH 要求正常關機；Android 的 `/data` 存在客體的 Docker volume 裡，下次啟動會繼續使用。VM 磁碟、核心、initrd、crosvm、ANGLE 與日誌由 WHPX profile 指定的目錄管理。

### 設定欄位與預設值

| 設定欄位 | 預設 |
| --- | --- |
| WHPX 設定檔 | 留空；需選擇或由「WHPX 執行環境下載」產生有效的 profile.json |
| 實例名稱 | `default`，用來選擇磁碟、資料和日誌 |
| 記憶體 (MiB) | `3072`，可設定 2048–65536 |
| vCPU | 留空時 WHPX 使用可用邏輯處理器的一半，範圍 1–8 |
| WHPX 儲存 (GiB) | 留空沿用 profile 中 `.raw` 磁碟的容量；磁碟只支援擴大 |
| SSH 連接埠 | `15319` |
| ADB 連接埠 | `15558`，不可與 SSH 連接埠相同 |
| WHPX 更新率 (Hz) | 留空沿用客體設定；可輸入 30 或 60 |
| 預覽長邊 (px) | 留空自動（上限 1280）；0 使用原始解析度 |
| 預覽上限 (FPS) | 留空跟隨 Android 畫面更新；可輸入 30 或 60 |
| ADB／scrcpy 執行檔 | 留空自動搜尋 `tools` 與 PATH |
| WHPX Vulkan 介面合成 | 未勾選（實驗性；勾選後 SurfaceFlinger 使用 Vulkan） |
| 播放音訊到 Windows | 勾選 |

修改執行中實例的 VM 規格後，桌面程式會先儲存設定，再詢問是否立即重新啟動。若要啟動第二個實例，請設定不同的實例名稱與未使用的 SSH／ADB 連接埠。擴大儲存容量需重新啟動實例；WHPX 的 `.raw` 磁碟只支援擴大。

### 排查

- 若無法啟動 VM，先確認 Windows 11 已啟用 WHPX 與硬體虛擬化，並查看實例目錄的 `*.gfxstream-logs/launch.log`、`serial.log`。狀態列會顯示啟動失敗的詳細訊息。
- 若 SSH 等不到開機，查看 `launch.log` 和 `serial.log`，確認 profile 的 crosvm、核心、initrd、磁碟、SSH 金鑰與連接埠。連接埠若被其他程式占用，可在「設定 → reDroid 設定」改用其他 SSH／ADB 連接埠。
- 若狀態列已顯示 Android 開機但 Windows 的 ADB 連不上，確認 ADB 執行檔位置與連接埠設定，並在「設定 → ADB 日誌」查看最近 400 行 `logcat`。
- 若 Android 沒有完成開機，可透過客體 SSH 查看 `sudo docker logs redroid` 和 `sudo docker exec redroid /system/bin/logcat -d -b crash`。
- 若 SurfaceFlinger 的 renderer 不是 `Virtio-GPU GFXStream`，檢查 profile 的 gfxstream／ANGLE 目錄設定，並在「設定 → 執行期資源」重新解壓／修復內嵌 host DLL 與 guest 驅動。
- 若 crosvm、核心、initrd、ANGLE 或磁碟 sidecar 校驗失敗，從「設定 → WHPX 執行環境下載」按「驗證／修復」重新校驗並下載損壞檔案；也可重新輸入 manifest URL 或匯入既有 WHPX 資料夾。

## 版本來源

- Windows host gfxstream 來源固定於 `ea1439d`，套用 [scripts/patches](scripts/patches) 中的 WHPX／gfxstream 補丁；由 `scripts/build-gfxstream-rt-host.sh` 以 llvm-mingw／clang-cl 建置。
- Android guest 使用 Mesa 26.3.0 gfxstream 光追驅動（`scripts/build-gfxstream-rt-guest.sh`）與 Ika 261116 相容的 EGL/GLES 驅動；`scripts/build-runtime-payload.sh` 收集 host／guest 成品後由 `build.rs` 嵌入執行檔。
- Windows crosvm 與 WHPX profile 所需的客體核心、initrd、ANGLE 及磁碟映像為大型 sidecar，由 `scripts/package-whpx-sidecars.sh` 產生 manifest 並透過 GUI 下載或從既有 WHPX 資料夾匯入。
- 桌面程式以 Rust 呼叫 Win32 API、`adb.exe`、`scrcpy.exe` 與 crosvm；建置 C／C++ 成品時可使用 WSL2 作為編譯環境，但執行時期不需要 WSL2、QEMU 或 PowerShell 控制腳本。
- Android 使用固定 digest 的官方 `redroid/redroid:16.0.0_64only-latest` image。若要從 AOSP 編譯自己的 Android rootfs，可參考上游的 `system.img` 和 `vendor.img` 打包流程。 [官方映像](https://hub.docker.com/r/redroid/redroid) · [AOSP 編譯與打包](https://github.com/remote-android/redroid-doc/tree/master/android-builder-docker)

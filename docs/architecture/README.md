# reDroid 管線架構

reDroid Desktop 是 Windows 上的 Rust／Win32 控制台，現在只支援 Windows WHPX／gfxstream 後端。它讀取 WHPX 設定檔、啟動 Windows crosvm、透過 ADB 確認 Android 開機，並把 scrcpy 畫面嵌進主視窗。reDroid 16 在 WHPX 客體內的 Docker 容器中執行，使用客體 Linux 核心提供的 Binder、檔案系統和 GPU 裝置。舊版 WSL2 直跑與 WSL2 MicroVM／QEMU 後端已從程式、GUI 與 release 流程移除；WSL2 現在僅作為建置 C／C++ 成品的編譯環境，執行時期不依賴 WSL。

## 執行期資源封裝

WHPX 的 C／C++ 圖形成品在 build time 打包。Windows host 的 `gfxstream_backend.dll` 由 Windows CMake／clang-cl 建置，Android guest 的 `vulkan.ranchu.so` 與探測程式由 WSL2 內的 NDK／Mesa 建置腳本編譯。`scripts/build-release.sh` 串接 pinned gfxstream `ea1439d` 來源準備、host／guest 建置、`scripts/build-runtime-payload.sh` 收集到 `payload/`、Rust 測試與 release 建置；`build.rs` 再將 `payload/**` 壓成 `payload.zip`，以 `include_bytes!` 嵌入 Rust 執行檔。 [一鍵建置腳本](../../scripts/build-release.sh) · [host 建置腳本](../../scripts/build-gfxstream-rt-host.sh) · [資源收集腳本](../../scripts/build-runtime-payload.sh) · [build.rs](../../build.rs) · [payload 模組](../../src/payload.rs)

```mermaid
flowchart LR
    CSource["C／C++ 原始碼與補丁"] --> BuildTime["build time：CMake／NDK"]
    BuildTime --> Artifacts["payload/<br/>host、guest"]
    Artifacts --> Zip["build.rs → payload.zip"]
    Zip -->|include_bytes!| Exe["redroid-desktop.exe"]
    Exe --> Extract["%LOCALAPPDATA%\\reDroid Desktop\\payload\\版本"]
    Extract --> Whpx["WHPX host／guest 圖形成品"]
```

目標電腦只需執行檔與 WHPX 大型 sidecar；若執行檔旁有開發 repo，`find_repo()` 會直接使用 repo，否則自動解壓內嵌封存到版本化目錄。完整封裝模式中，WHPX 啟動器自動改用解壓後的 host `gfxstream_backend.dll`，並透過 SSH／SCP 將內嵌客體驅動部署到設定檔指定或自動偵測的客體目錄；大型 WHPX sidecar 則由 GUI 的「WHPX 執行環境下載」依 manifest 下載、校驗、續傳與解壓到可設定的安裝目錄，並自動產生 `profile.json`。manifest 可由 `scripts/package-whpx-sidecars.sh` 從既有 WHPX profile 目錄產生，支援 chunked 磁碟與 zip／zstd／無壓縮；chunked zip 與 zstd 會在 chunk 下載期間重疊串流解壓，release pipeline 可選擇透過 `gh release upload` 發佈。 [sidecar 模組](../../src/sidecar.rs) · [下載管理 GUI](../../src/desktop/sidecar_manager.rs) · [WHPX 後端](../../src/backend/native.rs)

## 從 cargo run 到 Android

```mermaid
flowchart LR
    Desktop["cargo run<br/>reDroid Desktop"] --> Profile["WHPX profile.json"]
    Profile --> Launcher["Rust WHPX 啟動器"]
    Launcher --> Crosvm["Windows crosvm<br/>WHPX"]
    Crosvm --> Debian["Debian 客體"]
    Debian --> NativeAndroid["Docker Engine<br/>reDroid 16"]
```

| | Windows WHPX／gfxstream |
| --- | --- |
| 虛擬機 | Windows 上的 crosvm 透過 WHPX 執行一台 Debian 客體 |
| Android | reDroid 容器共用 Debian 客體的 Linux 核心 |
| 圖形 | VirtIO GPU／gfxstream 提供 Vulkan 和 OpenGL ES |
| 磁碟 | WHPX JSON 指定已準備好的客體磁碟、核心和 initrd |
| 桌面就緒條件 | 透過 ADB 確認 Android 開機並列出 gfxstream Vulkan 裝置 |

WHPX 是 Windows 的虛擬化 API，負責 VM 的虛擬 CPU 和記憶體。crosvm 提供 VirtIO GPU、磁碟和網卡。Android 的 Bionic、ART、framework 和應用程式來自 reDroid 的 OCI 映像。這些 Android 程序透過 Binder 互通，由 Docker 在客體內管理。 [Windows Hypervisor Platform](https://learn.microsoft.com/en-us/virtualization/api/#windows-hypervisor-platform) · [reDroid 部署需求](https://github.com/remote-android/redroid-doc/blob/master/deploy/README.md)

桌面從 `%LOCALAPPDATA%\reDroid Desktop\settings.json` 讀取 `gfxstream_profile`，用該設定檔指定的 Windows 程序和磁碟啟動 WHPX；或由 GUI 的「WHPX 執行環境下載」下載／匯入 sidecar 並自動產生 profile。已在運行的實例可直接重新連線，Android 就緒後會自動開啟預覽。 [桌面後端](../../src/backend.rs) · [WHPX 後端](../../src/backend/native.rs) · [啟動準備](../../README.md#透過桌面程式啟動)

WHPX 啟動器在 VM 存續期間持有磁碟旁的 `.redroid.lock`，桌面可從鎖檔得知實際使用的 SSH 和 ADB 連接埠。選單關機透過客體 SSH 執行 `poweroff`。關閉桌面主視窗會縮到 Windows 系統匣，VM、Android 與預覽程序都會保留，預覽在背景暫停；從系統匣圖示可還原視窗。只有選擇「結束桌面程式（VM 保留）」時才會結束桌面程式與它開啟的 scrcpy，VM 仍可繼續運行。容器的 `/data` 和已安裝的 App 都留在原實例的磁碟中。 [WHPX 啟動器](../../src/backend/native.rs)

## WHPX 的 RAM 與磁碟

crosvm 為客體 RAM 建立 Windows 共享記憶體，並用 `WHvMapGpaRange` 將這些宿主頁面映射成客體的實體位址。Android App 與 Debian 共用客體核心。對已映射的 RAM，CPU 先將 App 虛擬位址轉成客體實體位址，再轉成宿主實體頁面。普通讀寫直接作用於該頁面，效能仍受 TLB、CPU 排程及記憶體頻寬影響。 [Microsoft WHvMapGpaRange](https://learn.microsoft.com/en-us/virtualization/api/hypervisor-platform/funcs/whvmapgparange) · [Linux 透明大頁面](https://docs.kernel.org/admin-guide/mm/transhuge.html)

App 把資料寫入 `/data` 時，客體檔案系統會將所需的磁碟 I/O 送進 VirtIO block，再由 Windows 的 crosvm 磁碟後端讀寫 `.raw` 檔。AnTuTu 的 MEM 包含 RAM 和儲存測項，兩條路徑的延遲都會反映在分數上。 [WHPX RAM 與儲存實測](../../README.md#whpx-ram-映射與寫入實測)

## GPU 渲染

```mermaid
flowchart LR
    Vulkan["Android App<br/>Vulkan"] --> VkHal["gfxstream Vulkan HAL"]
    Gles["Android App 或系統合成<br/>OpenGL ES"] --> GlesHal["gfxstream EGL / GLES 驅動"]
    VkHal --> Virtio["客體 VirtIO GPU<br/>共享指令 ring"]
    GlesHal --> Virtio
    Virtio --> Renderer["Windows gfxstream_backend.dll"]
    Renderer -->|Vulkan| VkDriver["Windows Vulkan 驅動"]
    Renderer -->|EGL / GLES| Angle["ANGLE 的 Vulkan 後端"]
    Angle --> VkDriver
    VkDriver --> Gpu["實體 GPU"]
```

WHPX 設定提供 `gfxstream-vulkan` 和 `gfxstream-gles`。Android 的 Vulkan HAL 使用啟用光線追蹤的 Mesa 26.3.0 gfxstream 客體驅動，EGL/GLES 仍使用 Ika 261116 的相容驅動；客體以 `minigbm` 名稱載入相容的 CrOS gralloc，以配置供 Android 與 renderer 交換的畫面緩衝區。Windows renderer 解碼客體的圖形指令，再交給 Windows 驅動執行。Android 端的 SurfaceFlinger 將各 App 的畫面合成到顯示器。 [gfxstream](https://github.com/google/gfxstream) · [客體驅動與呈現驗證](../../README.md#windows-gfxstream-驗證)

開啟「WHPX Vulkan 介面合成（實驗性）」時，SurfaceFlinger 的 RenderEngine 使用 Vulkan，合成指令經由 gfxstream Vulkan 通道到 Windows 驅動，省去介面合成的 ANGLE 轉譯。使用 GLES 的 App 仍走自己的 GLES 通道。Windows 預覽從 Android 合成畫面擷取並編碼。 [Android 16 SurfaceFlinger](https://android.googlesource.com/platform/frameworks/native/+/refs/heads/android16-release/services/surfaceflinger/SurfaceFlinger.cpp) · [客體 GPU 啟動腳本](../../scripts/windows-gfxstream-gpu-config.sh)

本 repo 的 gfxstream 補丁讓 Windows 解碼器配合 Ika 261116 的非同步取圖和重設指令。指令 ring 在休眠前會再讀一次，並短暫輪詢以減少連續喚醒；標準同步模式也預設使用這項輪詢。另一個補丁保留 shader device address 緩衝區可使用的顯示記憶體類型。光線追蹤補丁再加入由 Mesa gfxstream codegen 產生的 Vulkan 加速結構與光追命令編碼，將三個光追 union 以原始位元組傳遞，並註冊 `vkCreateRayTracingPipelinesKHR` 的 pipeline handle。客體批次描述子更新補齊加速結構的暫存、提交與模板更新，因此雙方可重新啟用 `VulkanBatchedDescriptorSetUpdate`，降低每幀描述子更新流量。Mesa gfxstream 客體驅動使用標準同步回覆，因此桌面啟動器不再設定 `ANDROID_GFXSTREAM_IKA_261116=1`。 [Ika 協定補丁](../../scripts/patches/gfxstream-android-async-acquire.patch) · [GPU 位址緩衝區補丁](../../scripts/patches/gfxstream-buffer-device-address-memory.patch) · [光線追蹤補丁](../../scripts/patches/gfxstream-ray-tracing.patch) · [gfxstream 客體驅動補丁](../../scripts/patches/mesa-gfxstream-ray-tracing.patch)

WHPX／gfxstream 已用 AnTuTu 12.0.4 驗證完整的 Android GPU 渲染路徑。舊版 WSL2／VirGL 與 Venus 的測試結果僅保留在專案 README 的歷史研發紀錄中。 [WHPX 跑分](../../README.md#antutu-的-whpx-對照)

## 桌面預覽、音訊與輸入

```mermaid
flowchart LR
    Display["Android 已合成的畫面"] --> Server["Android scrcpy server<br/>擷取與編碼"]
    Server -->|影像和音訊| Client["Windows scrcpy<br/>ADB 通道"]
    Client --> Preview["內嵌的 Win32 預覽視窗"]
    Preview -->|滑鼠與鍵盤| Client
    Client -->|控制訊息| Server
    Server --> Android["Android 輸入事件"]
```

scrcpy 擷取 Android 已合成的畫面，編碼後經 ADB 通道送到 Windows。桌面透過 Win32 將 scrcpy 視窗設為自己的子視窗。啟用音訊時，scrcpy 也會將 Android 音訊送到 Windows。滑鼠和鍵盤由 scrcpy 的控制通道送回 Android，桌面的音量快捷鍵則以 ADB 傳送 Android 的音量鍵。 [scrcpy 原始架構](https://github.com/Genymobile/scrcpy/blob/master/doc/develop.md) · [Win32 內嵌](../../src/mirror.rs) · [桌面 ADB 操作](../../src/backend.rs)

Windows 以 Job Object 管理預覽程序。如果桌面程式遭強制結束，預覽也會停止，避免下次開啟時留下重複的編碼通道。ADB 服務和 crosvm 有各自的生命週期。 [Windows Job Objects](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects) · [scrcpy 程序管理](../../src/backend.rs)

「Android 解析度」設定客體的像素尺寸，「可視大小」獨立設定 Android DPI。「預覽長邊」調整 scrcpy 編碼尺寸，WHPX 預設上限為 1280 像素。「預覽上限 (FPS)」限制送往 Windows 的影格率，客體顯示器維持原更新率。ADB 原始畫面截圖依 Android 的實際尺寸輸出。Android 旋轉或影格尺寸改變時，桌面會將 scrcpy 子視窗重新貼合預覽區，scrcpy 依照影像比例繪製。 [scrcpy 顯示處理](https://github.com/Genymobile/scrcpy/blob/v5.0.1/app/src/screen.c) · [scrcpy 影像尺寸](https://github.com/Genymobile/scrcpy/blob/master/doc/video.md#size) · [scrcpy 影格率](https://github.com/Genymobile/scrcpy/blob/master/doc/video.md#frame-rate)

「WHPX 更新率」在客體啟動時設定 Android 顯示模式。桌面從 SurfaceFlinger 查詢當前更新週期，再以 Hz 顯示於狀態列及遠端 `refresh_rate_hz` 欄位。scrcpy 預覽依畫面的更新送出幀，可用 `scrcpy --print-fps` 觀察 Windows 收到的預覽幀率。 [scrcpy 幀率](https://github.com/Genymobile/scrcpy/blob/master/doc/video.md#frame-rate)

### Windows 原生顯示驗證

crosvm `9596d8c` 的公開 Windows 版在僅使用 `gfxstream_display` 時會卡在第一次設定 scanout，因為視窗執行緒沒有送回 VirtIO GPU 等待的顯示物件。視窗實作另有隱藏的 1×1 佔位視窗和 0×0 的初始投影。下列補丁補上回覆、視窗與顯示區域，並讓 Win32 重繪在 gfxstream 釋放 framebuffer 鎖之後由訊息迴圈處理。 [scanout 回覆](../../scripts/patches/crosvm-windows-scanout-completion.patch) · [Win32 視窗](../../scripts/patches/crosvm-windows-scanout-window.patch) · [gfxstream 調整尺寸](../../scripts/patches/gfxstream-windows-async-resize.patch) · [Win32 MoveWindow](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-movewindow)

用重新建置的 Windows crosvm／gfxstream 和獨立 Debian 客體，`modetest` 將 1280×1024 的 SMPTE 色條經 VirtIO GPU 顯示在 Windows。Win32 像素取樣讀到多種預期色條顏色，連續調整五次視窗尺寸後仍可回應。驗證使用 Debian 測試緩衝區。Android 的 `hwcomposer.redroid` 尚需把合成緩衝區和同步資訊提交到 VirtIO scanout，才可讓桌面程式使用這條路徑。

同一台隔離 VM 以 8 vCPU、60 Hz、1080×1920 顯示 Android 設定頁，交替測量兩次開啟及兩次關閉 scrcpy 的相同 10 秒捲動。預覽使用 720×1280、H.264、無音訊。客體的總 CPU 時間平均從關閉時的 **3.30 CPU 秒**增加至開啟時的 **9.12 CPU 秒**，Windows scrcpy 本身平均另用 **0.74 CPU 秒**。這組數字量的是整條預覽在此工作負載的代價。 [預覽長邊與硬體解碼](../../README.md#whpx-更新率與資源配置實測)

```powershell
git -C $CrosvmSource apply "$RedroidRepo/scripts/patches/crosvm-windows-scanout-completion.patch"
git -C $CrosvmSource apply "$RedroidRepo/scripts/patches/crosvm-windows-scanout-window.patch"
git -C $GfxstreamSource apply "$RedroidRepo/scripts/patches/gfxstream-windows-async-resize.patch"
```

WSL2 的 `scripts/build-crosvm-windows.sh` 會自動抓取 pinned crosvm `9596d8c`／minijail、套用全部 `scripts/patches/crosvm-windows-*.patch`，並建置 `lto`（預設）或 `release` profile 的 Release CRT Windows crosvm。手動建置時 `$env:GFXSTREAM_PATH` 指向含 `gfxstream_backend.lib` 的 gfxstream host build 目錄。

在獨立客體用 `modetest -M virtio_gpu -c` 查出已連接的 connector 與模式，再以 `modetest -M virtio_gpu -F smpte,plain -s '<connector>:<mode>@XR24'` 顯示色條。

## ADB 與遠端操作

本機 ADB 連到 Windows 的 `127.0.0.1:<ADB 連接埠>`。crosvm 的 SLiRP 轉發將流量送到 Debian 客體的 `10.0.2.15:5555`，再由 `socat` 送到 Docker bridge 上的 reDroid `adbd`。客體管理用的 SSH 獨立轉發到 Debian 的 22 埠。 [crosvm 轉發補丁](../../scripts/patches/crosvm-windows-loopback-forward.patch) · [Debian 客體網路](../../scripts/windows-gfxstream-guest.sh)

| 操作 | 路徑 |
| --- | --- |
| 啟動、關機、重新整理 | 桌面選單 → Rust WHPX 啟動器／SSH 關機 |
| 安裝 APK／XAPK、旋轉、音量、點按與滑動 | 桌面 → ADB → Android。XAPK 由桌面選擇相容的 split APK 並處理 OBB |
| 畫面截圖 | 桌面 → `adb exec-out screencap -p` → Android 原始 PNG |
| 視窗截圖 | 桌面 → Win32 視窗擷取 → Windows 應用程式的 BMP |
| 剪貼簿共享 | 桌面 → ADB → 客體 `/data/local/tmp/redroid-clipboard-<雜湊>.dex` 的 `app_process` 輔助程式 → Android `ClipboardManager` |
| 實例設定檔／VM 快照 | 桌面 → `%LOCALAPPDATA%\reDroid Desktop\instances\` 與 `backups\<實例>\`（疏鬆磁碟複製） |

桌面控制、設定、WHPX 設定管理、執行環境下載、APK 安裝與輸入操作都整合在 reDroid Desktop GUI。程式另保留只允許目前 Windows 帳戶存取的本機 named pipe 接收器供程式化控制使用。 [設定與自動化後端](../../src/desktop/remote.rs)

### 剪貼簿共享

`剪貼簿` 選單提供 Windows→Android 與 Android→Windows 的純文字交換，遠端 named pipe 也有 `clipboard_to_android`／`clipboard_to_windows` 動作。執行檔以 `include_bytes!` 內嵌 `assets/redroid-clipboard.dex`（由 `clipboard/src/org/redroid/clipboard/ClipboardTool.java` 經 `scripts/build-clipboard-helper.sh` 產生）；第一次使用時透過 ADB 部署到客體 `/data/local/tmp/redroid-clipboard-<FNV64>.dex`。輔助程式以 `app_process` 在 shell UID 2000 執行，建立類似 scrcpy 的 `com.android.shell` fake context 取得 `ClipboardManager`，以 Base64 傳輸 UTF-8 文字並回報錯誤。Windows 端使用 Win32 剪貼簿 API（`CF_UNICODETEXT`），限制 256 KiB UTF-8。與 scrcpy 內建同步互不衝突。 [剪貼簿模組](../../src/clipboard.rs) · [ADB 裝置方法](../../src/backend.rs)

### 多實例設定與 VM 磁碟快照

`設定 → 實例設定檔與 VM 快照` 將完整 `Config` 存成 `%LOCALAPPDATA%\reDroid Desktop\instances\<名稱>.json`，可套用、重新命名、刪除；套用前會確認目前 VM 鎖定檔未被持有。VM 磁碟快照存在 `%LOCALAPPDATA%\reDroid Desktop\backups\<實例>\backup-<時間>\`，包含 `profile.json`、疏鬆複製的 `disk.raw` 與 `backup.json`。疏鬆複製以 `FSCTL_QUERY_ALLOCATED_RANGES` 查詢來源配置範圍、`FSCTL_SET_SPARSE` 標記目的地，只複製實際配置的資料，不支援時退回一般完整複製；還原先寫入同目錄 `.restore-tmp`，成功後替換原磁碟。備份／還原皆以 `.redroid.lock` 共享衝突檢查拒絕執行中的 VM。 [實例與備份模組](../../src/instances.rs) · [GUI](../../src/desktop/instance_manager.rs)

## 從狀態定位問題

從主視窗狀態列、設定視窗和「設定 → ADB 日誌」查看目前實例的 ADB 位址、後端與 renderer；WHPX 就緒時會顯示 `Virtio-GPU GFXStream` 及顯卡型號。內嵌圖形成品與解壓位置可在「設定 → 執行期資源」查看或修復，WHPX 執行環境則由「設定 → WHPX 執行環境下載」下載或匯入。

本機的 `windows-gpu` 實例使用 `127.0.0.1:15758`，回報 `Virtio-GPU GFXStream (NVIDIA GeForce RTX 5060)`。其他設定可從各自的狀態輸出取得 ADB 位址。

| 觀察 | 先查看 |
| --- | --- |
| VM 尚未開機 | 實例目錄的 `*.gfxstream-logs/launch.log`、`serial.log` |
| App 需要 Vulkan | 用狀態回報的 ADB 位址執行 `adb -s <位址> shell cmd gpu vkjson`，確認裝置名稱 |
| Android 已就緒而預覽中斷 | 比對 `screenshot` 與 `window-screenshot`，分別檢查 Android 畫面及 Windows 預覽 |
| 需要調整效能 | App 渲染負載由 Android 解析度與 GPU 後端決定，桌面擷取和編碼負載可用預覽長邊調整 |

完整啟動方式、其他配置的測試紀錄和版本來源見 [專案 README](../../README.md)。

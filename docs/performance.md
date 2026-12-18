# 效能實測紀錄

本頁記錄 WHPX-only 版本的效能量測、已套用的優化與後續方向。量測使用暫存腳本（不隨 repo 發佈），固定同一台主機、同一個 WHPX profile 與同一顆磁碟；每次量測前確認沒有其他 VM 或 preview 在執行。

## 測試環境

- 主機：Intel Core i7-13700KF（24 執行緒）、NVIDIA GeForce RTX 5060、Windows WHPX。
- WHPX profile `windows-gfxstream`：8 vCPU、8200 MiB RAM、1080×1920、60 Hz、GLES 合成器（`androidboot.redroid_render_engine=gles`）、`host-optimized/crosvm.exe`。
- Guest：reDroid Android（GLES compositor）、Mesa gfxstream RT guest 驅動；桌面以 scrcpy 預覽。
- 主機 CPU 百分比以「單一邏輯核心的 100%」為單位；`crosvm` 為 `run-main` 等子程序合計。
- 建置快取與 gfxstream patch 使用 repo `scripts/patches/` 的 pinned 版本。

## 基準（優化前）

| 項目 | 量測值 |
| --- | --- |
| GUI 冷啟動到 VM ready | 33.706 s |
| 遠端啟動 VM 到 ready | 33.550 s |
| 遠端停止 VM | 15.848 s |
| 閒置、隱藏預覽 | crosvm 10.125 CPU 秒／10.001 s = **101.2% 單核**；guest 幾乎閒置 |
| Android Settings 冷啟動中位數 | **228 ms**（282、217、228、240、224 ms） |
| 12 次滑動（約 3 s）、隱藏預覽 | crosvm **140.8% 單核**；176 frames；janky 0.57%；P50/P95/P99 **17/17/17 ms**；context switches 26,923 |
| 12 次滑動（約 3 s）、顯示預覽（原始 1920×1080 寬度上限、60 fps） | crosvm **256.3% 單核**、scrcpy **3.6% 單核**；180 frames；janky 0.56%；P50/P95/P99 **17/18/20 ms**；顯示預覽 0.63 s；guest busy CPU 148.9%（隱藏時 36.5%） |

備註：基準的 `1920` 是當時預設上限；1080×1920 會以 1080 寬（原始尺寸）編碼。

## 已套用的優化與結果

### 1. 停用未使用的 virtio-input guest 驅動

**根因**：crosvm Windows 的 virtio-input worker 在 guest `virtio_input` 驅動綁定後，會對非阻塞 `StreamChannel` pipe 持續忙等（`input/mod.rs` 直接以 raw pipe handle 註冊 `WaitContext`，而非使用 `ReadNotifier`），導致 VM 即使完全閒置也燒掉約一個主機核心。桌面本身透過 ADB/scrcpy 注入鍵盤與滑鼠，不需要 virtio-input。

**修正**：`src/backend/native.rs` 的 WHPX launcher 在 kernel cmdline 自動附加 `module_blacklist=virtio_input`；若 profile 已自行指定則不重複。開機 serial log 可看到 `Module virtio_input is blacklisted`，guest `lsmod` 也沒有 `virtio_input`。

**結果**（隱藏預覽、相同 UI 滑動）：
- 閒置 crosvm：101.2% → **約 6.2% 單核**（主要剩一個 display／render 執行緒週期性喚醒；guest 幾乎沒有 busy CPU）。
- 12 次滑動：crosvm 140.8% → **33.5% 單核**；scrcpy 在隱藏時為 0；176 → 179 frames；janky 0.57% → 0.56%；P50/P95/P99 維持 **17/17/18 ms**；context switches 約 2.8 萬次。
- App 啟動中位數：228 ms → 270 ms（同批量測 252–297 ms；與前述 246 ms 舊 DLL 對照落在量測變異範圍內，沒有有意義的退化）。

### 2. 預覽長邊預設 1920 → 1280

scrcpy 預設以 `--max-size=1280` 啟動；1080×1920 會以 720×1280 預覽。使用者仍可在「設定 → 預覽長邊」輸入 0（原始解析度）、1920 或其他 200–3840 的值。

**結果**（顯示預覽、相同 12 次滑動）：

| 指標 | 基準（1920） | 優化後（1280） |
| --- | --- | --- |
| crosvm | 256.3% 單核 | **131.5% 單核** |
| scrcpy | 3.6% 單核 | **2.6% 單核** |
| frames | 180 | 182 |
| janky | 0.56% | 0.55% |
| P50/P95/P99 | 17/18/20 ms | 17/18/20 ms |
| 顯示預覽 | 0.63 s | 0.70 s |

**補充：外部 scrcpy 縮放測試**（相同 VM、無音訊，同 12 次滑動；guest busy／crosvm／scrcpy 單核百分比）：

| scrcpy 設定 | guest busy | crosvm | scrcpy |
| --- | --- | --- | --- |
| 無預覽 | 36.5% | 35.5% | 0% |
| 1920@60 | 148.9% | 160.7% | 6.3% |
| 1280@60 | 102.6% | 109.5% | 2.6% |
| 1280@30 | 74.2% | 79.5% | 4.9% |
| 1024@30 | 76.3% | 81.1% | 3.7% |
| 720@30 | 67.1% | 64.8% | 5.3% |

因此將預設設為 1280@60：保留 60 fps 的流暢度，同時明顯降低預覽合成與編碼成本；若使用者可接受 30 fps，手動設定「預覽上限 (FPS)=30」可再降低負載。

### 3. gfxstream ring polling 改為預設關閉

`gfxstream-ray-tracing.patch` 中的 `ANDROID_GFXSTREAM_RING_POLL` 由預設開啟（`!= "0"`）改為明確 opt-in（`== "1"`），避免 gfxstream ring thread 在閒置時預設輪詢；需要實驗時仍可設定環境變數 `ANDROID_GFXSTREAM_RING_POLL=1`。

### 4. 修正非 ASCII 建置路徑造成的 gfxstream 崩潰

**現象**：以含中文的路徑（本 repo 位於 `...\OneDrive\文件\...`）重建 gfxstream host DLL 後，VM 開機數秒內 crosvm 會隨機或頻繁以 `0xC0000409` 結束，事件記錄指向 `ucrtbase.dll`，但 faulting process 是 `crosvm.exe`。

**根因**：從 minidump 展開崩潰執行緒堆疊後，可看到 gfxstream renderer 執行緒在 logging 路徑中呼叫 `std::_Throw_system_error_from_std_win_error`；再往上的 frame 是 `common/logging/logging.cpp` 的 `GetBasename` → `std::filesystem::path(const char*)` → `std::filesystem::_Convert_stringoid_to_wide`。當編譯器把含中文的 `__FILE__`（UTF-8 位元組）內嵌到 DLL，`std::filesystem::path` 在 Windows 以系統 ANSI code page 轉寬字元失敗，擲出未捕獲的 `std::system_error`，最後終止 crosvm。舊 DLL 是在 ASCII 暫存路徑建置，所以沒有觸發。

**修正**：`scripts/patches/gfxstream-ray-tracing.patch` 新增 `common/logging/logging.cpp` hunk，`GetBasename` 改為直接以 `/`、`\` 切分字串，不再經過 `std::filesystem::path` 或系統 code page 轉換。重建後無論 repo 路徑是否含非 ASCII 字元都能正常開機。

### 5. 修正開機探測被 slirp 預先接受的連線卡住

**根因**：crosvm 的 Windows loopback forward 會在 VM 啟動初期就於主機端接受 `127.0.0.1:15729`（SSH）與 `:15758`（ADB）TCP 連線，即使 guest 的 `sshd`、adbd 與 slirp 轉送目標尚未就緒。原本 `wait_ssh` 的 `ssh` 檢查與 `Backend::device()` 的 `adb connect`／`adb shell` 都沒有逾時，連線會卡在握手或讓 adb server 留下 offline transport；即使 Android 已在 guest 開機約 20.6 秒完成，App 也可能到 33–36 秒才看到 ready。

**修正**：
- `src/backend/util.rs` 新增 `capture_command_timeout`：以暫存檔擷取輸出，逾時即終止探測程序，避免 ssh／adb 卡住背景執行緒。
- `src/backend/native.rs`：SSH 就緒探測改為每次 2.5 秒逾時並快速重試；狀態輪詢間隔由 750 ms 縮短為 400 ms。
- `src/backend.rs` 新增 `Backend::probe_device` 與 `Device::adb_timeout`：開機時的 `adb shell getprop` 有 2.5 秒上限；若裝置未就緒，先 `adb disconnect <endpoint>`（600 ms 上限）清掉上次殘留或 offline 的 transport，再以 1.2 秒上限 `adb connect`，逾時就等下輪重試。`sys.boot_completed` 查詢同樣有上限。完成開機後的正常 ADB 操作維持原本的阻塞式行為。

**結果**：
- Repo／dev 路徑（沒有內嵌 `guest/` 目錄、跳過 SSH 驅動部署）：ready 由 **36.35 s → 24.48 s**（冷 adb server）及 **23.63 s**（已有 stale offline ADB transport）。
- Release 內嵌 payload 路徑：修復後連續量測 **26.18 s、25.05 s、24.96 s**；修復前同一 release 曾量到 33–34 s。
- 診斷腳本以 `adb disconnect` + 1.5 秒連線逾時重試，於 **22.10 s** 首次取得 `sys.boot_completed=1`，證明 guest 實際比舊輪詢更早可用。
- Guest 本身的開機時間仍有變異（`sys.boot_completed=1` 約在 20.6–27.3 s）：guest 映像內的 `gfxstream-lab-android.service` 會執行約 16.9 秒的實驗驗證，而 `redroid-gfxstream-network.service` 以 `After=`／`Requires=` 串聯在它後面，導致 guest 網路與 SSH／ADB 轉送要到約 20 秒後才可用；這是下一步要從 guest 映像解決的瓶頸。

### 6. 降低 GUI 背景輪詢與狀態列更新成本

`src/desktop/mod.rs` 的 `PREVIEW_TIMER` 原本固定每 200 ms 醒來一次，即使 App 閒置且預覽已關閉也持續輪詢。改為事件驅動的計時器：有操作進行中時 200 ms、預覽開啟時 250 ms；操作完成且預覽關閉時呼叫 `KillTimer` 停止計時器，狀態或階段變更時才更新狀態列。`check_mirror` 僅在預覽存在時檢查幾何，`MirrorWindow::resize` 在位置與大小已吻合時直接返回，不再重複 `SetWindowPos`。閒置時 GUI 不再有週期性計時器喚醒。

### 7. Sidecar chunked zip 串流解壓

原本 chunked zip sidecar 下載完所有 chunk 後，會先順序串接成一個完整 `.archive` 暫存檔、對它計算 SHA-256，再解壓到暫存目標、重新讀取整個解壓檔計算 SHA-256 後才改名安裝。對大型磁碟 sidecar 而言，這會多佔一份完整封存檔空間並增加一輪完整讀寫。

`src/sidecar.rs` 新增跨 chunk 的 `ChunkedReader`（實作 `Read + Seek`），chunked zip 現在直接以此讀取並串流解壓到目標暫存檔；封存檔 SHA-256 改為只讀取 chunk 計算，不再寫出 `.archive`，解壓後 SHA-256 則在解壓串流中同步計算。非壓縮的 chunked 檔案仍會組合成暫存檔，但改用共用串流組裝函式。新增跨 chunk Seek/Read 與 chunked zip 安裝測試（確認不留下 `.archive`／`.redroid-part` 暫存檔）。

### 8. 簡化 WHPX guest 開機服務

Guest 映像原本的 `redroid-gfxstream-network.service` 以 `After=`／`Requires=` 串聯 `gfxstream-lab-android.service`，而後者會在開機時執行 `probe-android.sh`（約 16.9 秒的 Vulkan／EGL 實驗驗證），導致 IP 設定、socat、SSH 與 ADB 轉送都要到 guest 開機約 20 秒後才可用。桌面模式只需要模組、Docker 容器與網路／socat，不需要每次重跑實驗驗證。

**Guest 映像調整**（原始單元與腳本已備份於客體 `/root/redroid-desktop-boot-backup-*.tar`；可重複套用的設定範本與說明見 [`scripts/whpx-guest-boot/`](../scripts/whpx-guest-boot/README.md)）：
- `gfxstream-lab-android.service` 與 `gfxstream-lab-probe.service` 加入 `ConditionKernelCommandLine=!redroid_desktop=1`，在桌面模式跳過；保留 `gfxstream_lab=1` 的實驗模式行為。
- `redroid-gfxstream-network.service` 改為 `After=docker.service`／`Requires=docker.service`，不再依賴 lab service。
- `/usr/local/sbin/redroid-gfxstream-network` 先設定 `10.0.2.15`、路由與 DNS，載入 loop／dm／binder／ashmem 模組、調整裝置權限、啟動 `redroid-gfxstream-minigbm` 容器，再 exec socat 轉送 5555。

**結果**：
- `docker.service` 於 guest 約 3.3 s 啟動、`redroid-gfxstream-network.service` 約 4.45 s 啟動，容器約 4.86 s 開始執行；SSH／ADB 轉送在 guest 約 4.5 s 就緒（原本約 20 s）。
- Lab probe 不再執行；Android 容器於 guest 約 21.85 s 完成 `sys.boot_completed=1`，App ready **24.6 s**。目前開機下限主要落在 Docker 服務與 Android 容器自身約 17 秒的啟動時間。

### 9. 精簡基礎磁碟與首次開機 provisioning

- `scripts/build-whpx-slim-base.sh`：以 root 在 WSL2 從既有 `redroid.raw` 建立精簡 GPT raw 磁碟（預設 8 GiB）。保留 BIOS boot／EFI 分割區與 PARTUUID，將根分割區縮到新磁碟大小，以 `rsync` 只複製必要 rootfs（排除舊 `redroid-venus-validation` Android 使用者資料、`mesa-android-venus` 實驗原始碼、`crosvm-export`、apt/journal 快取與舊備份 tar），並安裝 `redroid-desktop-provision.service`。
- `scripts/whpx-guest-boot/redroid-desktop-provision`：每次開機在 Docker／網路服務前執行 `growpart`／`partx`／`resize2fs`，讓 launcher 擴大的 raw 磁碟被分割區與 ext4 使用；首次開機建立 `/var/lib/redroid-desktop/provisioned` 與空的 reDroid Docker volume 目錄，Android `/data` 交由 reDroid 容器首次啟動初始化。
- Sidecar manifest 新增 `provisioning.first_boot_storage_gib`（打包腳本環境變數 `REDROID_SIDECAR_FIRST_BOOT_STORAGE_GIB`）；`sidecar_manager` 安裝完成回傳此值，桌面儲存設定時一併設定 `whpx_storage_gib`，下次啟動 launcher 將 raw 磁碟擴到目標容量。GUI 會顯示首次開機 provisioning 容量。
- **實測**：從 64 GiB／實際使用 18 GiB 的既有磁碟建立 8 GiB 精簡基礎磁碟（root 實際使用 **4.1 GiB**）；以 launcher `storage_gib=64` 首次開機，`redroid-desktop-provision.service` 81 ms 完成、`/` 擴到 **63G**（使用 4.2G）、fresh `/data` 由容器自動初始化、`sys.boot_completed=1`、ADB 與 `gfxstream (NVIDIA)` Vulkan 裝置正常。打包腳本以 dummy 目錄驗證 manifest 會寫入 `"provisioning": {"first_boot_storage_gib": 64}`。

### 10. crosvm／gfxstream 深度效能評估與 logging 快路徑

- **crosvm CRT**：檢查 `host-optimized/crosvm.exe` 匯入表，使用 `VCRUNTIME140.dll` 與 `api-ms-win-crt-*`（release UCRT），不是 `vcruntime140d.dll`／`ucrtbased.dll`；`host-optimized` 目錄中的 debug CRT DLL 只被可選音訊用的 `r8Brain.dll` 匯入。Windows crosvm 原始碼（`/tmp/crosvm-src`）缺少子模組與 `install-deps` 工具鏈，未能在本輪重建 crosvm。
- **gfxstream thin LTO 實驗**：以 `clang-cl /clang:-flto=thin` + `lld-link.exe` 成功建置 `build-lto-test/gfxstream_backend.dll`（5,650,432 bytes；原 7,034,880 bytes），但同機緊接 UI 量測較差：隱藏預覽 crosvm 53.9% vs 44.4%、顯示預覽 159.8% vs 143.3% 單核，P99 18–24 ms vs 18–21 ms；不納入正式 build，保留原 `/O2` 非 LTO DLL。
- **gfxstream host logging 快路徑**：`common/logging/logging.cpp` 改為預設 callback 直接寫 stdout／stderr（不再先建 `std::string`／`stringstream`），`GetDefaultFormattedLog` 以 `std::string_view`＋`std::to_chars` 組字串，`GfxstreamLog` 使用 1024-byte stack buffer、只有超長訊息才配置 heap，消除每則 log 的雙次 `vsnprintf` 與 vector 配置；同步更新 `gfxstream-ray-tracing.patch` 並驗證全部 patch 可套用。

### 11. Sidecar 下載／解壓重疊與 zstd

- **chunked zip 串流重疊**：下載排程改為先抓最後一個 chunk 以提早取得 zip 中央目錄，之後依序分配其餘 chunk；解壓執行緒透過 `WaitingChunkReader`（`ChunkWaitState` 的 `Mutex`／`Condvar` 就緒通知）讀取各 chunk，任何 chunk 完成後即可繼續解壓，不必等全部下載結束。下載失敗、取消或解壓失敗會透過共用狀態喚醒等待中的執行緒並停止其他 worker。`WaitingChunkReader` 同時支援跨 chunk 的 `Read`／`Seek`；解壓完成後仍會驗證完整壓縮檔 SHA-256 與解壓後 SHA-256。
- **zstd sidecar**：manifest 新增 `compression: "zstd"`（原始 zstd 串流，單檔或 chunked），App 以純 Rust `ruzstd` 串流解壓；chunked zstd 依序由 chunk 0 開始等待並解壓，與下載重疊。封裝腳本 `scripts/package-whpx-sidecars.sh` 支援 `REDROID_SIDECAR_DISK_COMPRESSION=zstd`（需 `zstd` 指令）。
- **驗證**：`cargo test --locked` 新增 `WaitingChunkReader` 阻塞／錯誤喚醒測試，以及 chunked 與單檔 zstd sidecar 安裝測試；WSL 包裝腳本以 dummy 磁碟產生 zstd sidecar，下載 chunk 串接後以 `zstd -d` 還原與原始磁碟位元組一致。未用大型磁碟 sidecar 重測完整下載／解壓耗時。

### 12. 剪貼簿共享、實例設定檔與 VM 疏鬆快照

- **剪貼簿共享**：內嵌 6,284 bytes 的 `redroid-clipboard.dex`（Java 原始碼在 `clipboard/`，由 `scripts/build-clipboard-helper.sh` 以 Android SDK 36／d8 產生）；第一次使用時 ADB 自動部署到客體 `/data/local/tmp/redroid-clipboard-<FNV64>.dex`。實測安裝後以 `app_process` 存取 Android 16 `ClipboardManager` 成功，Unicode、換行、引號與 `%s` 經 Windows→Android→Windows 往返一致；關閉 scrcpy 預覽後仍可正常雙向共享。3 次 `adb shell` 輔助程式讀取在 PowerShell 量測共 3.23 秒（含 PowerShell／adb 啟動開銷，約每次 1 秒），桌面以背景操作進行並顯示狀態，不影響 GUI 閒置。
- **實例設定檔**：`%LOCALAPPDATA%\reDroid Desktop\instances\<名稱>.json` 儲存完整 `Config`，GUI 支援儲存、套用、重新命名與刪除；套用前檢查目前 VM 的 `.redroid.lock` 未被持有。
- **VM 磁碟快照**：使用 `FSCTL_QUERY_ALLOCATED_RANGES`／`FSCTL_SET_SPARSE` 只複製來源 `.raw` 磁碟的配置範圍，避免稀疏磁碟膨脹；備份存於 `%LOCALAPPDATA%\reDroid Desktop\backups\<實例>\`，包含 `profile.json`、`disk.raw` 與 `backup.json`。還原先複製到 `.restore-tmp` 再原子替換，失敗時保留原磁碟；以 `.redroid.lock` 拒絕執行中備份／還原。單元測試以 2 MiB 稀疏測試磁碟驗證配置大小小於邏輯大小、備份內容、還原與刪除；GUI 儲存設定檔對話框實測可建立 `%LOCALAPPDATA%\reDroid Desktop\instances\` 設定檔，未實際備份本機 64 GiB 磁碟以避免佔用空間。

### 13. crosvm Release CRT／LTO 重建、host decoder 與 guest descriptor 快取

- **crosvm Release CRT／LTO**：`scripts/build-crosvm-windows.sh` 從 pinned crosvm `9596d8c` 與 minijail 取得原始碼，套用全部 `scripts/patches/crosvm-windows-*.patch`，以 `--locked --no-default-features --features balloon,gpu,gfxstream,gfxstream_display,whpx,net,slirp,qcow` 建置 `release` 與 `lto`（`strip = "symbols"`, `lto = true`）版本。兩者都匯入 `VCRUNTIME140.dll`、`api-ms-win-crt-*`、`gfxstream_backend.dll` 與 `libslirp-0.dll`，沒有 debug CRT。同一 VM（原 host DLL／舊客體驅動）量測：舊 `crosvm.exe`（7,670,272 bytes）ready 23.571 s、App 啟動中位數 234 ms、隱藏／預覽 UI 滑動 crosvm 43.3%／122.8% 單核（179／182 frames，P99 18／18 ms）；重建 Release（7,675,904 bytes）ready 23.258 s、238 ms、52.8%／135.4%（178／183 frames，P99 17／21 ms）；重建 LTO（同源 A/B 建置 7,265,280 bytes，最終 script 產出 7,270,912 bytes、SHA-256 `e80174d92b85a4801e811c59a46121cd371d2be933d82b16982e6c5b3bdf4f5b`）ready **22.873 s**、239 ms、**43.3%／118.9%**（182／183 frames，P99 18／18 ms，scrcpy 3.1%）。LTO 檔案較小且量測較佳，採用 LTO profile；單次量測仍有正常執行間變異，crosvm 約在 43%／109–123% 範圍。
- **gfxstream host decoder fast paths**：`scripts/patches/gfxstream-decoder-fast-paths.patch`（套用於 `gfxstream-ray-tracing.patch` 之後）：
  - `vk_sub_decoder.cpp`：非 compute 的 `vkCmdBindPipeline` 直接派送；`vkCmdPushConstants`、`vkCmdSetViewport`／`vkCmdSetScissor` 及 `WithCount` 版本在非 snapshot 模式直接指向封包資料，省去 stack buffer＋逐元素 unmarshal；image／buffer barrier 皆為 0 的 `vkCmdPipelineBarrier`／`2` 直接派送，略過 host 端狀態追蹤。
  - `vk_decoder_global_state.cpp`：追蹤 shadowed image 數量，沒有 shadowed image 時略過 barrier 的 `stripExternalQueueFamily...`／`syncShadowImage...` 掃描；`processImageMemoryBarrierLocked`／`syncShadowImageForImageBarriersLocked` 改傳入已查得的 `CommandBufferInfo*`，避免重複 map lookup；queue submit 掃描 descriptor 時先跳過沒有 `boundColorBuffer` 的寫入再檢查 weak_ptr；descriptor commit 與 `on_vkUpdateDescriptorSetsImpl` 的暫存 vector、deep-copy 判斷改用可重用配置（沒有跨 sampler entity 時不再配置 `bool[]`）；命令緩衝的 `allDescriptorSets` 改為 vector 去重。
  - `BumpPool.h`：起始容量 4 KiB→16 KiB，fallback pointer 由 `unordered_set` 改可重用 vector。
  - 以 LTO crosvm 搭配原客體驅動實測：ready 23.283 s、App 啟動中位數 227 ms、隱藏／預覽 UI 滑動 crosvm **37.2%／117.8%** 單核、183／184 frames、janky 0.55%／0.54%、P99 18／20 ms。
- **Guest Mesa descriptor／update-template／command recording 優化**：`scripts/patches/mesa-gfxstream-descriptor-fast-paths.patch`（由 `scripts/build-gfxstream-rt-guest.sh` 接在 `mesa-gfxstream-ray-tracing.patch` 後套用）：
  - `gfxstream_vk_device.cpp`／`ResourceTracker::on_vkUpdateDescriptorSets`：只有 descriptor write 的 buffer-info 需要轉換時才建立轉換後的 write 陣列；batched 模式只複製需要過濾的 image info，其餘 write 直接寫入 reified descriptor table；image writes 的 sampler 過濾仍在鎖內完成。
  - descriptor 提交：`ReifiedDescriptorSet` 新增 `hasPendingWrites`，submit 時略過沒有 pending write／allocation 的 descriptor set，不再每幀掃描所有 bound set 的 binding table；`CommandBufferPendingDescriptorSets` 改用 vector 去重；`collectAllPendingDescriptorSetsBottomUp`／`flushCommandBufferPendingCommandsBottomUp` 改迭代走訪與可重用 scratch，`commitDescriptorSetUpdates` 的 pool／set 陣列、write 陣列與 ray-tracing 暫存改用 thread-local scratch，pool 查找改小型線性掃描。
  - update template：初始化時預先正規化各 entry 的 stride；batched `on_vkUpdateDescriptorSetWithTemplate` 直接由 `pData` 以 stride 寫入 reified descriptor table，不再先複製到模板共享的 image/buffer/inline-uniform scratch buffer；`on_vkCmdPushDescriptorSetWithTemplate2` 重用 thread-local 暫存並在展開時直接完成 sanitize，避免再次 sanitize 複製。
  - `on_vkCmdPipelineBarrier`：先掃描是否需要 Android AHB 的 `UNDEFINED`→`newLayout` 調整，不需要時直接傳入原 barrier 指標；需要時 ≤16 個 barrier 使用 stack buffer，超過才配置 vector。
  - `on_vkQueueSubmitTemplate`：沒有 sync fd、timeline semaphore、pNext 或需要移除的 semaphore 時，直接送出原始 `pSubmits`，不再每幀配置 pruned submit／semaphore 陣列或做 orphan copy 與 prune；其他情況保留原本完整處理。
  - `CommandBufferStagingStream` 自訂配置重新配置時先配置新 buffer、直接從舊 buffer 複製後才釋放舊 buffer（配置失敗才退回暫存 vector），避免成長時額外 heap 配置與第二次複製。
  - 客體驅動以新補丁重建（`mesa-gfxstream-descriptor-fast-paths.patch` 新 source hash），首次部署＋容器重啟的開機 ready 36.057 s；部署完成後乾淨重跑 ready **22.666 s**，App 啟動中位數 249 ms，隱藏／預覽 crosvm 49.0%／123.0% 單核、182／187 frames、P99 18／18 ms。

### 14. 中優先效能調校：VirtIO block、hybrid CPU affinity、hidden gfxstream present 與 scrcpy 背景暫停（2026-12-18）

量測環境同前（i7-13700KF 8P+8E／24 logical、RTX 5060、8 vCPU、8200 MiB、1080×1920@60、GLES、raw 磁碟）；每次量測重新開機並確認沒有其他 VM。UI 工作負載為 Android 設定頁 12 次滑動、每次 3 秒；除非另有註明，百分比是 crosvm／scrcpy 程序 CPU 秒數除以 wall time 的單核百分比。

#### VirtIO block 佇列、cache 與 4K 對齊

原本 launcher 使用 deprecated `--rwdisk`；crosvm Windows 預設為 write-back（`direct=false`）、512-byte logical block、單 worker、`handle` executor、16 queues（split queue）。最終改用 `--block path=...,sparse=true,block-size=512,direct=false,lock=true`，不再出現 deprecation warning，設定與原預設相同；磁碟路徑含逗號時退回 `--rwdisk`。

以 Android 原生 4 threads／NDK 編譯的 `io_bench` 在客體 `/data/local/tmp` 測試 512 MiB 檔案（`O_DIRECT`，寫入使用 `O_DSYNC` + final `fsync`；prep 寫入約 491–556 MiB/s）。開機 ready 為同一 I/O 測試流程的量測，會隨主機狀態波動。

| 設定 | 開機 ready | 128 KiB 順序讀 | 128 KiB 順序寫 | 4K 隨機讀（4 threads） | 4K 隨機寫（4 threads） |
| --- | ---: | ---: | ---: | ---: | ---: |
| 基線 `--rwdisk` 預設 | 26.712 s | 790.9 MiB/s | 554.9 MiB/s | 74,936 IOPS（p95 69.3 µs） | 10,690 IOPS（p95 212.6 µs） |
| `block-size=4096` | 無法開機 | — | — | — | — |
| `multiple-workers=true` | 22.699 s | 730.1 MiB/s | 557.2 MiB/s | 47,677 IOPS（p95 73.2 µs） | 29,281 IOPS（p95 230.4 µs） |
| `async-executor=overlapped,io-concurrency=4` | 22.857 s | 590.8 MiB/s | 450.9 MiB/s | 40,573 IOPS（p95 89.6 µs） | 30,489 IOPS（p95 161.2 µs） |
| `multiple-workers` + `overlapped` | crosvm crash | — | — | — | — |
| 最終 `--block`（512、write-back） | 26.478 s | 753.2 MiB/s | 568.7 MiB/s | 77,075 IOPS（p95 63.3 µs） | 37,789 IOPS（p95 131.4 µs） |

- **4K logical block 不相容既有分割表**：磁碟 GPT header 位於 offset 512（LBA 1），crosvm 宣告 4K logical block 後 Linux 會從 offset 4096 讀 LBA 1，因此找不到 root=PARTUUID，開機卡在 initramfs `local-block`。直接檢查 raw 磁碟 GPT：first usable LBA 2048，分割區起始 LBA 為 2048、8192、262144，實際 offset 都已 4 KiB 對齊，因此保留 512-byte logical sector。
- **multiqueue／queue 模式**：`multiple-workers` 與 `overlapped,concurrency=4` 單獨使用時順序吞吐較低，4K 隨機讀也未高於預設；兩者並用時 virtio_blk vhost-user 程序在建立 async disk 時 panic（Windows handle executor IOCP operation failed, os error 87）。因此保留預設單 worker、handle executor、write-back 與 split queue；4K 隨機寫 IOPS 受主機 writeback／快取影響，p50 約 100–117 µs，不作為主要取捨依據。

#### vCPU、拓撲、CPU affinity 與 renderer／host display 設定

| 設定 | ready | App 啟動中位數 | 隱藏預覽 crosvm | 顯示預覽 crosvm | 顯示預覽 frames | janky | P99 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 8 vCPU 預設（基線） | 22.650 s | 229 ms | 38.2% | 117.1% | 181 | 0.55% | 18 ms |
| 6 vCPU | 22.868 s | 218 ms | 38.9% | 111.7% | 181 | 0.55% | 20 ms |
| 8 vCPU `--no-smt` | 22.540 s | 227 ms | 41.5% | 122.5% | 182 | 1.10% | 22 ms |
| 8 vCPU P-core affinity（手動 mask `0xffff`） | 22.446 s | 227 ms | 37.7% | 119.5% | 180 | 0.56% | 20 ms |
| GPU `displays=[[hidden=true]]` | 22.922 s | 232 ms | 44.3% | 114.4% | 179 | 0.56% | 18 ms |
| hidden + `HostComposition:disabled`（2 次） | 26.330／22.354 s | 233／234 ms | 40.6／39.9% | 107.3／116.2% | 181／184 | 0.55／0.54% | 18／19 ms |
| `fixed-blob-mapping=true` | 無法完成開機 | — | — | — | — | — | — |
| 最終預設（自動 hybrid affinity + hidden display + 新 host DLL） | 22.786 s | 232 ms | 40.4% | 115.6% | 185 | 0.54% | 18 ms |

- **選擇 8 vCPU 與預設 SMT 拓撲**：6 vCPU 的預覽 crosvm CPU 約少 5%，App 啟動中位數也較低，但先前 CPU 多執行緒測試顯示 8 vCPU 吞吐近乎隨 vCPU 數線性增加，因此保留 8 vCPU 預設與可設定 vCPU 欄位；`--no-smt` 使 janky 與 P99 變差，不採用。
- **混合式 CPU 的 P-core affinity**：launcher 以 `GetLogicalProcessorInformationEx(RelationProcessorCore)` 讀取各 core 的 logical processors；只有在同一台機器同時存在 SMT core 與非 SMT core（混合架構）且 SMT performance-core 執行緒數至少為 vCPU 數 + 2 時，才以 `SetProcessAffinityMask` 將 crosvm 程序限制在該組執行緒（本機 8 個 P-core 的 16 個執行緒，mask `0xffff`）。先前手動限制 crosvm 於 P-core 時 AnTuTu MEM 由 389,444 提升到 456,440（+17.2%）；本次 UI 量測在變異範圍內持平。`REDROID_DISABLE_CPU_AFFINITY=1` 可停用。`launch.log` 會記錄 `WHPX crosvm restricted to hybrid performance-core threads (mask 0xffff)`。
- **rerender／hidden display**：`--gpu` 加上 `displays=[[hidden=true]]`，避免在桌面多出一個 crosvm 自己的 gfxstream 掃描視窗；`fixed-blob-mapping=true` 在 Windows 會使 VM 無法完成開機，`HostComposition:disabled` 的兩次量測沒有穩定改善，皆不採用。

#### guest↔host↔GPU 複製與 staging 評估

新增 [gfxstream-hidden-present-copy.patch](../scripts/patches/gfxstream-hidden-present-copy.patch)：

- `DisplaySurfaceVk` 在 Windows 儲存 host 視窗 HWND；`DisplayVk::shouldSkipPresentation()` 在視窗無效、不可見或最小化時回傳真。`PostWorkerVk::postImpl` 在此情況直接回傳已完成的 future，發生在 `prepareForDisplay()` 之前，因此完全略過每幀的 color buffer borrow、swapchain acquire、`vkCmdBlitImage` 與 `vkQueuePresentKHR`。最終啟動使用 hidden display 時，`main_stdout.log` 不再出現 swapchain 建立記錄，顯示路徑沒有 host GPU 呈現複製；UI frames／jank／P99 維持正常（見上表）。
- 視窗可見時仍保留原本呈現路徑；若來源 image 與 swapchain 尺寸相同且 format 相同（swapchain 為 `B8G8R8A8_UNORM`），改以 `vkCmdCopyImage` 取代需要 filter／scale 的 `vkCmdBlitImage`，其餘尺寸或格式才使用 blit。
- **GPU upload／staging 策略**：Windows host 的 `VkEmulation::setFeatures` 會自動啟用 `VulkanAllocateHostMemory`（log：`Enabling VulkanAllocateHostMemory: Ensure host allocations are aligned to avoid VMM errors when mapping.`）。guest host-visible allocation 由 host 配置對齊的 `HeapMemory`，以 `VK_EXT_external_memory_host` 匯入 host Vulkan 後透過 blob mapping 直接給客體使用，guest 的 `vkFlushMappedMemoryRanges`／`vkInvalidateMappedMemoryRanges` 只做 validation，不再多一層 guest↔host staging memcpy。`VulkanAllocateUncachedHostVisibleAsCached` 在 `VulkanAllocateHostMemory`、`ExternalBlob`、`SystemBlob` 或 `Udmabuf` 啟用時依原始碼會忽略並警告，因此沒有開啟；`fixed-blob-mapping` 則無法開機。結論是保留現有直接映射與 host allocation 策略，未新增 staging 複製；主要移除的是 host display 每幀的 GPU 呈現 copy。

#### scrcpy 硬體解碼、預覽編碼與背景暫停

- **硬體解碼**：Windows 啟動參數加入 `--hwdec=d3d11va`；若 scrcpy 啟動錯誤訊息含 hardware decoding／decoder 失敗，會自動退回 auto（不指定 hwdec）。主機 scrcpy log 確認 `Renderer: direct3d11`、`Interop: d3d11va`、`Video decoding: d3d11va`；原本 auto 在此機器也會選到 D3D11VA，現在明示並保留退回路徑。
- **客體編碼器**：`scrcpy --list-encoders` 顯示影片編碼器全為軟體：`c2.android.avc.encoder`、`c2.android.hevc.encoder`、`c2.android.av1.encoder`、`c2.android.vp8.encoder`、`c2.android.vp9.encoder`（另有 OMX 別名）。以 3 輪 × 20 次滑動（外部 host scrcpy，`--no-audio --max-size=1280`，App 預覽隱藏）量測中位數：

| 編碼設定 | 客體 busy | crosvm | scrcpy |
| --- | ---: | ---: | ---: |
| H.264 8M（預設） | 103.2% | 109.6% | 9.3% |
| H.264 4M | 103.5% | 114.5% | 6.2% |
| H.264 2M | 100.9% | 109.5% | 6.6% |
| H.264 6M | 105.0% | 115.6% | 6.9% |
| AV1 8M | 93.0% | 100.6% | 5.9% |
| H.264 `profile=1` | 108.2% | 107.7% | 7.4% |

另有單輪 H.265 8M：客體 busy 167.3%、crosvm 174.1%、scrcpy 2.6%，明顯較重。AV1 在此機器略低但仍是客體軟體編碼，且對 Windows D3D11VA 解碼與 scrcpy 版本／Android 版本相容性較窄；降低 bitrate 或 profile 沒有穩定 CPU 收益。因此保留 H.264 8M 預設、`--max-size=1280` 與可設定的 `--max-fps`，不強制其他 codec／bitrate。硬體解碼確認後，實際解碼路徑使用 D3D11VA。

- **背景暫停／降低更新**：桌面程式在 `WM_SIZE` 最小化與 250 ms timer 以 `IsIconic` 或 `DwmGetWindowAttribute(DWMWA_CLOAKED)` 判斷主視窗位於背景，透過 Toolhelp 列舉 scrcpy 執行緒並以 `SuspendThread`／`ResumeThread` 暫停／恢復（排除擁有 scrcpy 視窗的 UI 執行緒，且在恢復後才 resize／focus child window；`Mirror` drop 時也會先恢復）。暫停期間 scrcpy 程序 CPU 為 0%，預覽不再更新；還原後自動恢復並重新對齊。實測（Android 設定頁連續 swipe 迴圈，3 秒區間）：

| 狀態 | crosvm | scrcpy | 客體 busy |
| --- | ---: | ---: | ---: |
| 顯示預覽 | 116.0–124.9% | 5.2–12.5% | 103.9–127.3% |
| 最小化 2–3 秒（暫停中） | 103.7–127.6% | **0.0%** | 92.3–123.5% |
| 還原後 | 116.1–129.2% | 5.2–8.9% | 103.7–112.0% |

最初版本暫停全部 scrcpy 執行緒，會使 `ShowWindow(SW_RESTORE)`／`SetWindowPos` 等待被暫停的 child window thread 而卡住；排除視窗 UI 執行緒並把恢復放在 resize／focus 之前後，還原、`status` 遠端命令與 UI 滑動都正常。暫停對 crosvm 的立即影響受 guest 持續執行 swipe 迴圈影響，但 scrcpy CPU 立即歸零，持續暫停後 guest busy 也逐步下降。此行為同時暫停預覽音訊，適合視窗最小化或切換虛擬桌面時使用。

## 最終 release 驗證

2026-12-18 中優先效能調校後的正式 release：`dist/redroid-desktop.exe`（6,182,400 bytes，SHA-256 `fbcaa7bc9d170a1d3a4eeed59ff78a424ebe39c37a1e97115e6f7799fe303459`）、`dist/reDroid-Desktop-0.1.0-windows-x64.zip`（4,321,492 bytes，SHA-256 `44dda5d44122c2e5c81307ffb7ffd8af502207a7dfc30212ae500336e2fe9473`）。內嵌 payload 的 host `gfxstream_backend.dll` 為 7,027,200 bytes、SHA-256 `dd3b7d3dfe3ad82a860a1ece7bdec1dff2dc2f6fc19849f9a0c552953551bed3`（含 decoder fast paths 與 hidden-present copy patch），客體 `vulkan.ranchu.so` 為 3,462,104 bytes、SHA-256 `741b4c9100e9cd0046797b2cafc8f861e2a5aab654a35412b9ef09fdafe15314`，`gfxstream-rt-probe` 為 26,784 bytes。

- 建置驗證：`scripts/prepare-gfxstream-source.sh` 以新補丁產生 `gfxstream-...-adea8f65e9754c01`；`scripts/build-release.sh` 成功重建 host DLL、客體驅動與 payload；`cargo fmt --check` 通過，`cargo test --locked` **37 項全部通過**。`launch.log` 顯示 `WHPX crosvm restricted to hybrid performance-core threads (mask 0xffff)` 且沒有 deprecated `--rwdisk` 警告；hidden display 下 `main_stdout.log` 沒有 swapchain 建立記錄。
- Packaged 模式（repo 外複製 exe + `tools` junction）首次啟動解壓新 payload（`0.1.0-3d7569d6744f9824`）並部署新客體驅動；`boot_completed=1`、`cmd gpu vkjson` 回報 gfxstream（75,614 bytes），Vulkan RT probe 依序輸出 `RAY_QUERY_RESULT 1.0 0.0 1.0 1.0`、`TRACE_RAYS_RESULT 1.0 3.0 1.0 1.0`、`EXEC_PROBE_DONE`；顯示與隱藏預覽的剪貼簿往返皆一致；停止與關閉正常。
- Packaged 乾淨重跑（同一新 release、LTO crosvm、新 host/guest）：ready **22.933 s**；App 啟動中位數 **224 ms**（249、220、224、222、228 ms）；隱藏預覽 crosvm **41.3% 單核**、184 frames、janky 0.54%、P50/P95/P99 17/17/18 ms；顯示預覽 crosvm **118.7% 單核**、scrcpy 11.8%、181 frames、janky 0.55%、P50/P95/P99 17/17/18 ms、顯示預覽 0.76 s。scrcpy CPU 受執行緒排程影響，歷史區間約 2.6–12.5%。
- 中優先效能調校結果與淘汰方案詳見上方第 14 節；背景暫停、hybrid affinity、block 設定與 scrcpy 硬體解碼在最終建置中皆啟用。

後續加入「關閉主視窗縮到系統匣」後重新建置 Rust 執行檔；內嵌 payload 與 gfxstream 成品不變，效能量測沿用上述同一份效能程式碼的數據，未重新量測。目前 `dist/redroid-desktop.exe` 為 6,172,160 bytes、SHA-256 `3c8350b20499e2a358d16ce41a1cb66ea5967f9730cfebe444921f3f2ba58f3e`；`dist/reDroid-Desktop-0.1.0-windows-x64.zip` 為 4,369,337 bytes、SHA-256 `e038da261e8c3d3cb5273a03d5005d955b0744dce32b161766cd65cbbead4e37`。`cargo fmt --check` 與 `cargo test --locked`（38 項）通過；關閉主視窗隱藏、系統匣左鍵還原、背景執行續存與結束桌面程式流程已在隔離的 `LOCALAPPDATA` 下以實際執行檔驗證。

## 先前 release 驗證（歷史）

以 `dist/redroid-desktop.exe`（6,173,184 bytes，SHA-256 `ce946781c14003b1e08c134b28a04e322f4fc57c610cba7fe89e0d16ecd37d1e`）複製到 repo 外的暫存目錄（含可攜 `tools` 目錄），並在 repo 外的工作目錄啟動，使用原始 profile（`gfxstream_directory=host-optimized`；profile 的 `crosvm.exe` 為 `scripts/build-crosvm-windows.sh` 建置的 LTO 版本，7,270,912 bytes，SHA-256 `e80174d92b85a4801e811c59a46121cd371d2be933d82b16982e6c5b3bdf4f5b`，匯入 `VCRUNTIME140.dll`／`api-ms-win-crt-*`／`gfxstream_backend.dll`／`libslirp-0.dll`）。App 自動解壓內嵌 payload 至 `%LOCALAPPDATA%\reDroid Desktop\payload\0.1.0-4117d9e619c5ce2e\host`，實際載入的 `gfxstream_backend.dll` 為 7,026,688 bytes、SHA-256 `319b31465850bb600897bf614a5fed89f4a1b64ecbffba222ab5462dc3b6eae4`（含 decoder fast paths，非 LTO）；客體 `vulkan.ranchu.so` 為 3,462,104 bytes、SHA-256 `1e17b9bebe6118bcdaec2d40d3f00a18eb9a3f292a1196e7c7a948d2445c6c2f`（含 descriptor fast paths）。首次啟動已確認解壓新 payload、經 SSH/SCP 部署新驅動至客體並重啟容器（後續啟動回報已是最新驅動，遠端內容與此 SHA-256 一致）。

- 建置驗證：`scripts/prepare-gfxstream-source.sh` 以新補丁產生 `gfxstream-...-b674377ff59f988c` 並成功建置 host DLL；`scripts/build-gfxstream-rt-guest.sh` 以兩個 Mesa 補丁產生 `mesa-26.3.0-rt-32635aed29745bee` 並成功建置 guest 驅動與 probe；`scripts/build-crosvm-windows.sh` 成功建置 LTO crosvm。`cargo fmt --check` 通過，`cargo test --locked` **36 項全部通過**。
- 最終 release 乾淨啟動：packaged 模式 ready **22.924 s**；停止與關閉正常，無 crosvm crash。GUI 顯示的 renderer 為 `Virtio-GPU GFXStream (NVIDIA GeForce RTX 5060)`；`adb shell getprop sys.boot_completed` 為 `1`；`cmd gpu vkjson` 回報 gfxstream 裝置（約 75 KB JSON）。
- Vulkan 功能驗證：把 `payload/guest/gfxstream-rt-probe` 推到客體並以 `adb shell` 執行，exit 0，依序完成 `device created`、BLAS／TLAS、`vkUpdateDescriptorSets (AS descriptor)`、ray query compute pipeline 與 dispatch（`RAY_QUERY_RESULT 1.0 0.0 1.0 1.0`）、ray tracing pipeline／SBT，以及 `vkCmdTraceRaysKHR`（`TRACE_RAYS_RESULT 1.0 3.0 1.0 1.0`）並輸出 `EXEC_PROBE_DONE`；驗證 batched descriptor 更新／提交、command flush、subdecoder draw/dispatch/bind 與 ray tracing 路徑。
- 剪貼簿驗證：最終 release 在顯示預覽與隱藏預覽時，`clipboard_to_android`／`clipboard_to_windows` 皆完成含 Unicode 與換行的文字往返（46 字元測試字串一致）。
- 最終 UI 量測（同一 packaged release、LTO crosvm、新 host DLL／guest 驅動）：App 啟動中位數 **234 ms**（234、219、233、234、234 ms）；隱藏預覽 crosvm **44.1% 單核**、185 frames、janky 0.54%、P50/P95/P99 17/17/18 ms；顯示預覽 crosvm **109.4% 單核**、scrcpy 7.8%、182 frames、janky 0.55%、P50/P95/P99 17/17/22 ms、顯示預覽 0.75 s。scrcpy 百分比受執行緒排程影響，歷史區間約 2.6–8.7%。
- scrcpy 參數含 `--max-size=1280`（預設不帶 `--max-fps`）；`ANDROID_GFXSTREAM_RING_POLL` 未設定。最終 `reDroid-Desktop-0.1.0-windows-x64.zip` SHA-256 為 `986a8bec9ae66136e830f325c53ff81873c1622c73e12ec4a00027a0a3ff7713`（4,320,946 bytes）。
- 量測變異：crosvm 在新版快速路徑與舊版基線的單次滑動量測分布約隱藏 33.5–49.0% 單核、預覽 109.4–141.4% 單核；decoder fast paths 以減少配置與不必要的 barrier／descriptor 掃描為主，混合工作負載下屬小幅改善，需以多次量測中位數評估。

## 後續方向

- 以 crosvm 原始碼修正 virtio-input 的 `ReadNotifier`／`StreamChannel` 等待方式，取代僅靠 kernel `module_blacklist` 的 workaround。
- 開機到 ready 目前約 24.6 秒；guest 網路／SSH／ADB 已在約 4.5 秒就緒，Android 容器約 21.85 秒完成 `sys.boot_completed=1`。下一個瓶頸是 Docker 服務與 Android 容器自身約 17 秒的啟動時間，可再評估延後非必要開機服務或精簡容器開機流程。
- 補齊 GPU 使用率、1% low FPS、暖開機、磁碟 I/O 與大型 sidecar 下載／解壓重疊量測。
- 預覽隱藏時仍有一個 display／render 執行緒週期性喚醒（約 6% 單核）；可評估在無預覽時降低 host display 更新頻率或暫停不必要的掃描。
- 安裝程式與自動更新需簽章憑證與更新來源；其餘效能待辦見 [TODO](TODO.md)。

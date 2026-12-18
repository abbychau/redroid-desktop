# reDroid Desktop TODO

## 已完成里程碑

- [x] Rust Win32 GUI 整合 WSL2／VirGL／WHPX／Android 操作
- [x] 執行期腳本（已改為只嵌入 WHPX host／guest 成品；WHPX-only 後不再需要執行期 script）
- [x] 一鍵 release 建置流程（pinned gfxstream、llvm-mingw/clang-cl、guest 驅動）
- [x] WHPX 啟動時自動使用內嵌 host DLL 並透過 SSH/SCP 部署客體驅動
- [x] WHPX 設定管理 GUI
- [x] WSL2 直跑與 WSL2 MicroVM／QEMU 後端移除，GUI／設定／release 僅保留 WHPX
- [x] 執行期資源檢視與重新解壓／修復 GUI
- [x] Sidecar manifest、下載器（續傳、chunk、SHA-256、zip 解壓）、安裝狀態與修復
- [x] Sidecar 下載與既有 WHPX 資料夾匯入 GUI
- [x] Sidecar 打包腳本、chunked 磁碟與可選 `gh release upload`
- [x] CI workflow、release ZIP 與可選 Authenticode 簽章流程
- [x] 關閉主視窗縮到系統匣：VM、Android 與預覽保留，預覽在背景暫停；可從系統匣還原視窗或結束桌面程式（VM 保留）

## 功能待辦

### 高優先

- [x] Sidecar manifest 的 Ed25519 簽章／App 內嵌公開金鑰驗證（含金鑰產生、簽署與驗證 CLI）
- [x] 首次啟動向導：未設定 WHPX 設定檔時引導開啟系統檢查與下載／匯入
- [x] Sidecar 並行 chunk 下載與多鏡像 `mirror_bases` fallback
- [x] Sidecar chunk 狀態 journal（`.chunks.json`）與自適應連線數（依工作量與 CPU 數，最多 8 條）
- [x] 下載／解壓重疊：chunked zip 先下載最後一個 chunk 以提早取得中央目錄，zstd 依序串流；下載執行緒與解壓執行緒透過 `WaitingChunkReader` 等待各 chunk 就緒即開始解壓（取消或 chunk 失敗會喚醒並中止解壓），zstd 與 zip 均在解壓串流中同步驗證解壓後 SHA-256
- [x] Sidecar manifest 變更說明（`notes`）顯示
- [x] Sidecar 更新／回復上一版（硬連結 `.previous` 備份）與版本差異比較
- [x] Streaming 解壓：chunked zip sidecar 透過跨 chunk 的 Seek/Read 直接串流解壓，不再先寫出完整 `.archive` 暫存檔，並在解壓串流中同步計算 SHA-256，降低大型磁碟暫存空間與 I/O
- [x] 更多壓縮格式：新增 `compression: "zstd"` 原始 zstd 串流 sidecar（純 Rust `ruzstd` 解碼，支援單檔與 chunked streaming），封裝腳本可用 `REDROID_SIDECAR_DISK_COMPRESSION=zstd`（需 `zstd` 指令）
- [x] 精簡基礎磁碟 + 首次開機 provisioning 選項：`scripts/build-whpx-slim-base.sh` 建立 8 GiB 精簡磁碟（實測使用 4.1 GiB，原 18 GiB／64 GiB）；客體 `redroid-desktop-provision.service` 首次開機擴容根分割區／ext4（實測 8→64 GiB、root 63G、Android `/data` 自動初始化）；manifest `provisioning.first_boot_storage_gib`／打包變數 `REDROID_SIDECAR_FIRST_BOOT_STORAGE_GIB` 與 GUI 安裝自動套用
- [x] 系統檢查／一鍵修復頁面（WHPX、設定檔、連接埠、磁碟空間、payload、sidecar、ADB／scrcpy；一鍵修復 payload 與 sidecar）
- [x] 從既有 WHPX 目錄自動掃描欄位並產生待填 profile 表單（WHPX 設定管理 → 掃描目錄）
- [x] 自動檢查 adb／scrcpy，並可透過 sidecar manifest 的 `tools` 元件（`REDROID_SIDECAR_TOOLS_DIR`）一併下載
- [x] 多實例 profile 管理：`設定 → 實例設定檔與 VM 快照` 可儲存／套用／重新命名／刪除具名實例設定檔（`%LOCALAPPDATA%\reDroid Desktop\instances\<名稱>.json`）
- [x] 快照／備份／還原 VM 資料卷：同一視窗可為目前 WHPX profile 的 `.raw` 磁碟建立疏鬆快照（`FSCTL_QUERY_ALLOCATED_RANGES`＋`FSCTL_SET_SPARSE`，存於 `backups\<實例>\<備份>\` 內含 `profile.json`、`disk.raw`、`backup.json`）、還原與刪除；以 VM 鎖定檔拒絕執行中備份／還原，支援進度與取消
- [ ] 安裝程式與自動更新流程（需簽章憑證與更新來源；目前可攜 ZIP 與 SHA-256 已由 release 流程產生，尚無簽章憑證與更新來源可驗證）
- [x] 崩潰／診斷包與手動回報：`設定 → 產生診斷包` 將狀態、設定、profile 與有界日誌尾端打包為本機 ZIP，不自動上傳；開機失敗會自動收集並附上階段診斷，並提示診斷包路徑

### 中優先

- [ ] 多個 WHPX profile／GPU adapter／更新率／解析度預設組合
- [x] WHPX 開機失敗階段診斷（crosvm／SSH／ADB／gfxstream／Docker／SurfaceFlinger）：依 launch／serial／syslog 與錯誤訊息推測各階段狀態，顯示於啟動失敗訊息並寫入診斷包
- [ ] Vulkan compositor 穩定性與相容性測試
- [x] 剪貼簿共享：`剪貼簿` 選單／`Ctrl+Shift+V`（Windows→Android）與 `Ctrl+Shift+C`（Android→Windows）純文字雙向共享，內嵌 `assets/redroid-clipboard.dex` 經 ADB 自動部署並以 shell `app_process` 存取 Android `ClipboardManager`，支援 Unicode、多行、256 KiB 上限與關閉預覽時使用；遠端 named pipe 新增 `clipboard_to_android`／`clipboard_to_windows`
- [ ] 音訊、相機、多螢幕與檔案分享整合

### 已取消（WHPX-only 後不再規劃）

- [x] ~~WSL2 直跑完整初始化：套件、核心、BinderFS／DMABUF／EROFS 驗證與 `wsl --shutdown` 引導~~
- [x] ~~`.wslconfig`／`/dev/kvm` 群組權限問題診斷與修復提示~~
- [x] ~~WSL2 Venus／Dozen Vulkan 路徑功能完整度~~

## 效能待辦

> 量測環境、基準、優化結果與後續方向見 [效能實測紀錄](performance.md)。

### 先建立基準

- [x] WHPX 基準實測（i7-13700KF／RTX 5060、8 vCPU、8200 MiB、1080×1920@60、GLES）：冷開機 33.7 s、App 啟動中位數 228 ms、閒置 crosvm 101% 單核、UI 滑動（隱藏／預覽）141%／256% 單核
- [ ] 固定量測：冷／暖開機時間、App 啟動延遲、幀時間 P50/P95/P99、平均／1% 最低 FPS
- [ ] Host／Guest CPU 使用率、GPU 使用率、IPC／wakeup 次數、磁碟吞吐與 p95 延遲
- [ ] Sidecar 下載速度、首次解壓時間、待機 CPU／耗電
- [ ] 以 ETW／WPA、PIX、RenderDoc、gfxstream tracing 建立 profiling 流程

### 高優先

- [x] crosvm 完整 Release CRT／LTO 重建：新增 `scripts/build-crosvm-windows.sh` 從 pinned crosvm `9596d8c`／minijail 套用全部 `crosvm-windows-*.patch`，以 `--locked --no-default-features --features balloon,gpu,gfxstream,gfxstream_display,whpx,net,slirp,qcow` 建置 Release CRT（`VCRUNTIME140.dll`＋UCRT API-set，匯入 `gfxstream_backend.dll`／`libslirp-0.dll`）與 LTO profile（script 產出 7,270,912 bytes）；WHPX 同源 A/B 實測 LTO 開機 22.9 s、預覽 118.9% 單核（Release 23.3 s／135.4%），最終 release 使用 LTO 並量到預覽 109.4% 單核
- [x] gfxstream host logging 無配置快路徑：預設 callback 直接寫 stdout／stderr、移除 `stringstream`／每則 `std::string` 配置與雙次 `vsnprintf`；另實測 x86-64 thin LTO（`-flto=thin`＋`lld-link`，DLL 5.65 MB）但 UI 負載較慢（隱藏 53.9% vs 44.4%、預覽 159.8% vs 143.3% 單核），不納入
- [x] gfxstream ring polling 改為預設關閉（僅 `ANDROID_GFXSTREAM_RING_POLL=1` 時 opt-in），避免預設輪詢造成閒置喚醒與不穩定
- [x] 停用未使用的 virtio-input：啟動參數自動附加 `module_blacklist=virtio_input`，閒置 crosvm 101%→約 6%、隱藏預覽 UI 滑動 141%→34% 單核
- [x] 修正非 ASCII 建置路徑造成 gfxstream `GetBasename`／`std::filesystem::path` 擲出 `std::system_error`（crosvm `0xC0000409`）：patch 改以字串切分 basename
- [x] 修正 slirp 早期接受 SSH／ADB 轉送連線導致探測卡住：加入命令逾時、ADB `disconnect` 重連與縮短輪詢；dev 路徑 36.4→24.5 s、release 約 25–26 s
- [x] gfxstream decoder 熱門 Vulkan 命令 fast path、可重用 buffer／arena、減少每幀配置：`gfxstream-decoder-fast-paths.patch` 加入 bind pipeline 非 compute 直接派送、push constants／viewport／scissor／with-count 直接讀取封包陣列、零 image/buffer barrier 的 pipeline barrier 直接派送、`BumpPool` 起始容量與 fallback 配置改善、shadow image 計數略過不必要的 barrier 掃描、命令緩衝 descriptor set 追蹤改 vector、queue submit 略過無 color buffer 寫入與 descriptor commit/update 暫存配置重用
- [x] Guest descriptor／update-template 快取與 command recording 優化：`mesa-gfxstream-descriptor-fast-paths.patch` 讓 batched descriptor 更新略過不必要的寫入／影像資訊複製、依 `hasPendingWrites` 略過未變更 descriptor set 的 submit 掃描、descriptor commit 改用可重用暫存與過濾、update-template 直接由使用者資料寫入 reified descriptor table（含 stride 支援）、push descriptor 重用暫存並避免重複 sanitize、pipeline barrier 僅在需要 AHB layout 調整時改寫、queue submit 無 sync fd／timeline／pNext 時直接送出原 submit、command staging 自訂配置優先配置新 buffer 再複製以避免暫存 heap 配置
- [x] Sidecar 修復以存在、大小與 mtime 快取略過未變更檔案的重複 SHA-256；`inspect` 以修改時間提示變更
- [x] 降低 GUI 背景輪詢與狀態列更新成本：閒置時停止計時器，操作中 200 ms、預覽開啟時 250 ms；狀態列只在狀態或階段變更時更新
- [x] Sidecar 並行 chunk 下載與自適應連線數（依工作量與 CPU 數，最多 8 條）
- [x] 下載／解壓重疊（streaming 解壓：chunked zip 先下載最後 chunk 取得中央目錄並與下載重疊解壓；chunked zstd 以 `WaitingChunkReader` 與下載重疊串流解壓）

### 中優先

- [x] 預覽長邊預設由 1920 降為 1280（可於設定覆蓋）：顯示預覽 UI 滑動 crosvm 256%→132% 單核、scrcpy 3.6%→2.6%，幀時間與 jank 不變
- [x] WHPX 客體映像開機：桌面模式跳過 `gfxstream-lab-android.service`／`gfxstream-lab-probe.service` 驗證，`redroid-gfxstream-network.service` 改依 `docker.service` 並自行載入模組、啟動容器、設定網路與 socat；guest 網路／SSH／ADB 約 4.5 s 就緒（原約 20 s），App ready 約 23.6–24.6 s（Android 容器自身約 17 s）；範本見 `scripts/whpx-guest-boot/`，原檔備份於客體 `/root/redroid-desktop-boot-backup-*.tar`
- [x] crosvm VirtIO block queue、cache 模式、4K 對齊與 I/O multiqueue：launcher 改用 `--block path=...,sparse=true,block-size=512,direct=false,lock=true` 明確採 write-back 並消除 deprecated `--rwdisk` 警告（磁碟路徑含逗號時才退回舊旗標）；既有磁碟為 512-byte GPT（header 位於 offset 512、分割區起始 LBA 皆 4 KiB 對齊），改用 4K logical block 會使 kernel 無法讀取分割表而卡在 initramfs `local-block`，故保留 512-byte logical sector；`multiple-workers`、`async-executor=overlapped` 分別量測未穩定優於預設，兩者並用會讓 virtio_blk IOCP 建立失敗而 crash，保留單 worker／handle executor／write-back。客體 512 MiB、128 KiB 順序讀寫約 753–791／555–569 MiB/s，4 KiB 隨機讀約 75–77k IOPS（4 threads）
- [x] vCPU 數量／拓撲、CPU affinity、renderer 與 VM 執行緒配置調校：保留 8 vCPU 預設與 crosvm 預設 SMT 拓撲（6 vCPU 的預覽 crosvm CPU 約 111.7% vs 117.1% 單核，但多執行緒吞吐較低；`--no-smt` 使 janky 升至 1.1%、P99 22 ms）；launcher 以 `GetLogicalProcessorInformationEx` 偵測混合式 P/E-core，僅在混合架構且有至少 vCPU+2 個 SMT performance-core 執行緒時以 `SetProcessAffinityMask` 將 crosvm 限制在 P-core 執行緒（本機 mask `0xffff`；`REDROID_DISABLE_CPU_AFFINITY=1` 可停用；先前 P-core 量測 AnTuTu MEM +17.2%）；`--gpu` 加上 `displays=[[hidden=true]]` 隱藏重複的 host gfxstream 掃描視窗；`fixed-blob-mapping=true` 無法完成開機、`HostComposition:disabled` 無穩定增益，保留原 renderer 設定
- [x] 減少 guest↔host↔GPU memcpy／readback，評估 GPU upload/staging 策略：新增 `gfxstream-hidden-present-copy.patch`，host gfxstream `PostWorkerVk` 在 display 視窗隱藏或最小化時直接完成 post，略過每幀 swapchain acquire／`vkCmdBlitImage`／present 的 GPU 複製與呈現；視窗可見且來源與 swapchain 尺寸、格式相同時改以 `vkCmdCopyImage` 取代 blit；guest host-visible memory 延用 `VulkanAllocateHostMemory` 的直接映射（host 端自行配置對齊記憶體並映射到客體，免去額外 staging 複製；`VulkanAllocateUncachedHostVisibleAsCached` 在此模式下依原始碼註解無效），`fixed-blob-mapping` 與關閉 `HostComposition` 未採用；隱藏／可見預覽量測 crosvm 約 40.4%／115.6% 單核、185 frames、janky 0.54%、P99 18 ms
- [x] scrcpy 硬體解碼、背景降低 FPS／暫停更新與預覽編碼調校：Windows 啟動 `--hwdec=d3d11va`（硬體解碼失敗時退回 auto；log 確認 `Video decoding: d3d11va`）；主視窗最小化或 cloaked 時暫停 scrcpy 非 UI 執行緒（保留視窗執行緒避免還原時 child-window 訊息死鎖），還原時恢復，scrcpy CPU 由約 5–10% 降至 0%，暫停數秒後 guest busy 與 crosvm 也下降；客體所有 encoder 皆為軟體，h265 8M 約 174% crosvm 單核明顯較差，4M／2M／av1／profile=1 無穩定增益，保留 H.264 8M 及現有可設定 `--max-size`／`--max-fps`

### 已取消（WHPX-only 後不再規劃）

- [x] ~~QEMU／WSL 直跑 I/O（io_uring、writeback、multiqueue）與記憶體巨頁調校~~
- [x] ~~WSL2 VirGL／Venus shader／DXIL／pipeline 快取與 vtest 同步成本降低~~

## WHPX-only 決策（已執行）

- [x] 只保留 WHPX／crosvm 後端；移除 `RuntimeBackend`、WSL2 直跑與 MicroVM 選項
- [x] 移除 WSL2／QEMU 相關設定欄位、GUI 管理員、Rust 後端與 payload 依賴
- [x] 舊設定中的 `runtime_backend`／`distro`／WSL 欄位由 serde 忽略，保留 `gfxstream_profile`
- [x] 釋出建置不再建置或嵌入 WSL VirGL，也不再安裝 QEMU／管理 WSL 發行版
- [x] 清理保留作為歷史研發紀錄的 WSL2 腳本、補丁與文件連結：移除 WSL2 直跑／VirGL／Venus／Dozen／WINQ、QEMU microVM、靜態 Camera 與相關探針／來源檔及 32 個歷史補丁；README 歷史段落移除失效連結與可執行指令（保留實驗數據並註明相關檔案已移除），修正 `docs/performance.md` 的相對連結。

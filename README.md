# FastFM 檔案管理器（第二版：Win11 風格改版）

Rust + egui/eframe（glow）寫的 Windows 檔案管理器，單一 exe、不需安裝任何執行環境。

## 建置（在 Linux 交叉編譯）
```
rustup target add x86_64-pc-windows-gnu   # 需要 mingw-w64
cargo build --release -p fastfm --target x86_64-pc-windows-gnu
cargo test -p fastfm-core                 # 核心邏輯單元測試
cargo run --release -p fastfm-core --example bench -- <平面資料夾> <樹狀資料夾>
```
release 設定：LTO fat、opt-level=3、codegen-units=1、strip、panic=abort。

## 結構
- `crates/core`：與 GUI 無關的核心（列舉、平行搜尋、批次改名、重複檔、空間分析、檔案操作、索引），全部有單元測試。
- `crates/app`：egui 介面、預覽、Windows 專屬功能（Shell 縮圖、ShellExecute、CF_HDROP 剪貼簿、記憶體用量）。

## 功能
- 背景執行緒列舉＋分批串流、虛擬化清單（只畫看得到的列）、平行自然排序。
- 遞迴搜尋（ignore crate 平行走訪，結果即時串流；支援 `*` `?` 萬用字元與正規表示式），可選用檔名索引（不需管理員權限，存在 `%LOCALAPPDATA%\fastfm`）。
- 左右雙窗格（可拖曳分隔線）＋分頁。
- 預覽：圖片（非同步解碼、最長邊縮到 2048、紋理快取上限 48 MB、符合視窗/縮放、Ctrl+滾輪）、文字與程式碼（syntect 語法上色，只讀前 256 KB／3000 行）、影片與其他檔案（Windows Shell 縮圖 IShellItemImageFactory；失敗顯示檔案資訊；「用預設播放器開啟」）。
- 批次改名：尋找取代（文字/正規表示式）、範本 `{name}{ext}{n}{orig}`、序號起始/間隔/位數、即時預覽與衝突檢查、兩階段改名（可互換名稱）、復原上一次。
- 重複檔：大小分組 → 頭尾 16 KB xxh3 → 全檔 blake3，平行處理；勾選後送資源回收筒（每組至少保留一份）。
- 空間分析：平行走訪一次建立整棵樹，排序長條圖，點擊往下鑽。
- 基本操作：複製/剪下/貼上（系統剪貼簿 CF_HDROP，可與檔案總管互貼）、重新命名、新資料夾、刪除＝送資源回收筒（一律先確認，絕不永久刪除）、網址列輸入路徑、上一頁/下一頁/上一層。
- 中文字型：執行時以記憶體映射讀 `C:\Windows\Fonts\msjh.ttc`，找不到依序退回 msjhl/mingliu/msyh/simsun/Noto CJK。
- 閒置不重繪；狀態列顯示目前記憶體用量。

## 快捷鍵
Ctrl+T 新分頁、Ctrl+W 關閉分頁、Ctrl+Tab 切換分頁、Tab 切換左右窗格、Ctrl+F 搜尋、Ctrl+L 網址列、F2 改名（多選＝批次改名）、Del 回收筒、Ctrl+C/X/V、Ctrl+A、Ctrl+Shift+N 新資料夾、Enter 開啟、Backspace 上一層、Alt+←/→、F3 預覽面板、F5 重新整理、Esc 取消。

## 自動化參數（測試用）
`fastfm.exe [左路徑] [--right=路徑] [--select=檔名] [--search=關鍵字] [--tool=rename|dupes|space] [--autorun] [--single] [--exit-after-list]`；設定環境變數 `FASTFM_LOG=檔案` 會記錄列舉/搜尋耗時。

## 第二版改版重點
- 外觀：Windows 11 Fluent 風格（圓角、較高列高、淺色／深色／跟隨系統、8 種強調色＋自訂）、Phosphor 向量圖示（依副檔名上色）、指令列（圖示＋文字）、麵包屑網址列（點路段跳轉、點空白處輸入路徑）、狀態列（選取大小、記憶體、檢視切換）。Windows 上用 DwmSetWindowAttribute 套深色標題列與圓角（失敗則忽略）。
- 滑鼠側鍵：後側鍵（XButton1／Extra1）＝上一頁，前側鍵（XButton2／Extra2）＝下一頁，作用在游標所在的窗格，可在設定裡改綁或停用。
- 操作：左側導覽窗格（桌面／下載／文件／圖片／影片／音樂、已釘選、各磁碟；可拖放、右鍵釘選）、單擊選取／雙擊開啟（兩下須點同一項）、Ctrl／Shift 多選、框選、右鍵選單（含「顯示更多選項」＝系統原生選單）、拖放（窗格間、拖到資料夾或導覽窗格、從檔案總管拖入＝複製、拖出視窗交給 Windows OLE）、行內重新命名、資料夾變更自動重新整理（notify，300 ms 去抖動，保留選取與捲動位置）。
- 自訂：單／雙窗格隨時切換、導覽與預覽窗格可收合與拖曳寬度、詳細資料／清單／大圖示檢視、欄位可開關／拖曳改寬／點標題排序、主題、強調色、字型大小、介面縮放、列高、所有快捷鍵可改。分頁、路徑、窗格寬度與設定存到 `%APPDATA%\fastfm\settings.json`，下次開啟還原。
- 刪除一律送資源回收筒並先確認。
- 系統管理員權限：一般權限下複製／移動／刪除（送回收筒）／改名／新資料夾遇到「存取被拒」時，顯示「需要系統管理員權限」對話框（繼續🛡／略過／取消、對所有項目套用）。只有按「繼續」才透過 UAC（ShellExecuteExW runas）以 `--elevated-op <工作檔>` 啟動輔助程式執行那些項目，逐項回報後結束；在 UAC 按「否」＝取消。不會自動提權，刪除仍只送回收筒。可執行檔右鍵有「以系統管理員身分執行」；以管理員身分執行時標題列顯示「系統管理員」。
- 多視窗（同一個行程，共用索引與圖示快取）：Ctrl+N／工具選單「新視窗」、分頁右鍵「移到新視窗」、把分頁拖到視窗外放開＝新視窗、拖到另一個 FastFM 視窗上＝合併（只剩一個分頁的視窗合併後自動關閉）。關主視窗時由另一個視窗接手，最後一個視窗關掉才結束；「結束 FastFM（關閉所有視窗）」會保留全部視窗，下次開啟還原。每個視窗的分頁、位置與大小都存檔。

## 測試
- `cargo test -p fastfm`：23 個測試，其中 22 個是用真實 RawInput 驅動完整 App 的滑鼠／鍵盤測試（`crates/app/src/mouse_tests.rs`，元件位置由 `testhook.rs` 提供）。
- `shot2.sh`：wine＋Xvfb＋xdotool 截圖；`measure.sh`：閒置 RSS／CPU 與 10 萬項列舉時間。

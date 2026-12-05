# FastFM 檔案管理器（第一版）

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

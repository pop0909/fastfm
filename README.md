# FastFM

用 Rust + egui/eframe 寫的 Windows 檔案管理器，目標是比檔案總管更輕、更快。單一 exe，不必另外安裝執行環境。目前只支援 Windows（可在 Linux 交叉編譯）。

## 功能

- 雙窗格、分頁、導覽窗格、麵包屑網址列；詳細資料／清單／大圖示檢視。
- 虛擬化清單、背景列舉、平行自然排序；資料夾變更自動重新整理。
- 遞迴搜尋（萬用字元與正規表示式），可選全磁碟檔名索引。
- 預覽：圖片、文字／程式碼、音訊、PDF、Office（系統預覽處理常式）、壓縮檔內容、其他檔案的 Shell 縮圖。
- 複製／剪下／貼上（與檔案總管互通）、拖放（窗格間、側邊欄、分頁、拖出到桌面或其他程式）。
- 刪除一律先確認並送進資源回收筒，不會直接永久刪除。資源回收筒可還原、清空（二次確認），也可把項目拖到桌面或資料夾還原（用原本的名稱）。
- 右鍵選單比照 Windows 11：新增▸、開啟方式▸、傳送到▸、捷徑、終端機、分享、復原／取消復原、複製為路徑（Ctrl+Shift+C）。
- 批次改名、重複檔檢查、資料夾空間分析。
- 遇到「存取被拒」會詢問是否以系統管理員身分繼續（一批只跳一次 UAC，不會自動提權）。
- 多視窗（同一個行程，共用索引與圖示快取）。

## 建置

需要 Rust，以及 Windows 目標（在 Windows 本機，或在 Linux 用 mingw-w64 交叉編譯）。

```
# Windows
cargo build --release

# Linux 交叉編譯
rustup target add x86_64-pc-windows-gnu
cargo build --release --target x86_64-pc-windows-gnu
```

測試：

```
cargo test -p fastfm-core
cargo test -p fastfm
```

成品在 `target/release/fastfm.exe`（交叉編譯則在 `target/x86_64-pc-windows-gnu/release/fastfm.exe`）。

## 設為預設檔案管理員

設定裡可以選擇「把 FastFM 設為預設檔案管理員」（建議先「安裝並設為預設」，會複製到 `%LOCALAPPDATA%\Programs\fastfm`）。這只改目前使用者的登錄檔，Win+E 與開啟資料夾會改用 FastFM。無法處理的位置（例如控制台、部分特殊資料夾）會交回檔案總管。

要還原成檔案總管：

1. 在 FastFM 設定按「還原成檔案總管」，或
2. 雙擊 `%APPDATA%\fastfm\還原成檔案總管.reg`（就算 FastFM 已經被刪掉也可以用）。

## 授權

專案本身尚未選定授權條款（沒有 `LICENSE` 檔）。

圖示使用的 [Sedgwick Ave Display](https://fonts.google.com/specimen/Sedgwick+Ave+Display) 與產生候選圖時用的 [Kaushan Script](https://fonts.google.com/specimen/Kaushan+Script) 為 SIL Open Font License 1.1，授權檔在 `crates/app/assets/fonts/`。

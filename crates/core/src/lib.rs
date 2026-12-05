//! fastfm 核心邏輯（與 GUI 分離，可在 Linux 上單元測試）。
pub mod util;
pub mod listing;
pub mod search;
pub mod rename;
pub mod dupes;
pub mod space;
pub mod fsops;
pub mod encoding;
pub mod filter;
pub mod content;
pub mod archive;
pub mod ops;
pub mod undo;
pub mod group;
pub mod unc;
pub mod recycle;
pub mod rbin;
pub mod shellnew;
pub mod defaultfm;
pub mod walk;
pub mod elevate;
pub mod fsindex;
#[cfg(windows)]
pub mod ntfs;

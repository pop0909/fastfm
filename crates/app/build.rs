// Windows：把 assets/fastfm.ico 編進 exe（檔案總管、工作列、捷徑看到的圖示）
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/fastfm.ico");
    println!("cargo:rerun-if-changed=assets/fastfm.rc");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(std::env::var("OUT_DIR").unwrap()).join("fastfm-res.o");
    let windres = std::env::var("WINDRES").unwrap_or_else(|_| if cfg!(windows) { "windres".into() } else { "x86_64-w64-mingw32-windres".into() });
    let st = Command::new(&windres)
        .current_dir("assets")
        .args(["-O", "coff", "-i", "fastfm.rc", "-o"])
        .arg(&out)
        .status();
    match st {
        Ok(s) if s.success() => println!("cargo:rustc-link-arg-bins={}", out.display()),
        r => println!("cargo:warning=windres 失敗（exe 沒有內嵌圖示）：{:?}", r),
    }
}

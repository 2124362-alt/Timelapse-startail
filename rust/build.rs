//! 把圖示放進 exe。windres 不認得中文路徑，所以先複製到輸出資料夾。
fn main() {
    println!("cargo:rerun-if-changed=icon.ico");
    let out = std::env::var("OUT_DIR").unwrap();
    if std::env::var("CARGO_CFG_WINDOWS").is_err() { return; }
    std::fs::copy("icon.ico", format!("{out}/icon.ico")).unwrap();
    std::fs::write(format!("{out}/icon.rc"), "1 ICON \"icon.ico\"\n").unwrap();
    let ok = std::process::Command::new("windres").current_dir(&out).args(["icon.rc", "-O", "coff", "-o", "icon.o"]).status().is_ok_and(|s| s.success());
    if ok { println!("cargo:rustc-link-arg-bin=comet-star={out}/icon.o"); }
}

// Встраивает иконку и сведения о версии в exe (ресурсы Windows).
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=app.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap());
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());
    let target_env = std::env::var("CARGO_CFG_TARGET_ENV").unwrap_or_default();

    if target_env == "gnu" {
        // GNU-тулчейн: windres + gcc-препроцессор ломаются, если в путях есть
        // пробелы или кириллица. Поэтому работаем во временной папке сборки
        // (ASCII-путь без пробелов) и копируем туда иконку.
        let icon_dst = out_dir.join("app.ico");
        let icon_src = manifest.join("app.ico");
        if let Err(e) = std::fs::copy(&icon_src, &icon_dst) {
            panic!("Не удалось скопировать app.ico: {e}");
        }

        let rc = out_dir.join("resource.rc");
        let content = r#"1 ICON "app.ico"
1 VERSIONINFO
FILEVERSION 1,1,0,0
PRODUCTVERSION 1,1,0,0
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "YouTube Downloader - download videos from YouTube"
      VALUE "FileVersion", "1.1.0"
      VALUE "LegalCopyright", "MIT License"
      VALUE "ProductName", "YouTube Downloader"
      VALUE "ProductVersion", "1.1.0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#;
        std::fs::write(&rc, content).expect("не удалось записать resource.rc");

        let windres = std::env::var("WINDRES").unwrap_or_else(|_| "windres".to_string());
        let output = Command::new(&windres)
            .current_dir(&out_dir)
            .args(["--input", "resource.rc", "--output", "resource.o", "--target", "pe-x86-64"])
            .output();
        match output {
            Ok(o) if o.status.success() => {}
            Ok(o) => panic!(
                "windres завершился с ошибкой: {}\n{}",
                String::from_utf8_lossy(&o.stderr),
                String::from_utf8_lossy(&o.stdout)
            ),
            Err(e) => panic!("Не удалось запустить windres ({windres}): {e}. Убедитесь, что MinGW-w64 (WinLibs) есть в PATH."),
        }
        println!("cargo:rustc-link-arg={}", out_dir.join("resource.o").display());
        return;
    }

    // MSVC-тулчейн (так проект собирается в GitHub Actions): используем winresource.
    let mut res = winresource::WindowsResource::new();
    res.set_icon("app.ico");
    res.set("ProductName", "YouTube Downloader");
    res.set("FileDescription", "YouTube Downloader - download videos from YouTube");
    res.set("ProductVersion", "1.1.0");
    res.set("FileVersion", "1.1.0");
    res.set("LegalCopyright", "MIT License");
    if let Err(e) = res.compile() {
        panic!("Failed to compile Windows resources (icon/version info): {e}");
    }
}

use std::env;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-changed=assets/app.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let manifest_dir =
        PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR not set"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR not set"));
    let rc_path = out_dir.join("version.rc");
    let res_path = out_dir.join("version.o");

    let pkg_version = env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".to_string());
    let mut parts = pkg_version
        .split('.')
        .map(|p| p.parse::<u16>().unwrap_or(0));
    let v_major = parts.next().unwrap_or(0);
    let v_minor = parts.next().unwrap_or(1);
    let v_patch = parts.next().unwrap_or(0);
    let ver_commas = format!("{v_major},{v_minor},{v_patch},0");
    let ver_dots = format!("{v_major}.{v_minor}.{v_patch}.0");

    let ico_path = manifest_dir.join("assets").join("app.ico");
    let ico_line = if ico_path.is_file() {
        let escaped = ico_path.display().to_string().replace('\\', "\\\\");
        format!("1 ICON \"{}\"\n", escaped)
    } else {
        String::new()
    };

    let rc_content = format!(
        r#"{ico_line}
1 VERSIONINFO
FILEVERSION {ver_commas}
PRODUCTVERSION {ver_commas}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0x0L
FILEOS 0x40004L
FILETYPE 0x1L
FILESUBTYPE 0x0L
BEGIN
    BLOCK "StringFileInfo"
    BEGIN
        BLOCK "041004b0"
        BEGIN
            VALUE "CompanyName", "Marco Campana (marcocampana.net)\0"
            VALUE "FileDescription", "MC - EML Viewer - Visualizzatore veloce di file EML\0"
            VALUE "FileVersion", "{ver_dots}\0"
            VALUE "InternalName", "mc-eml-viewer\0"
            VALUE "LegalCopyright", "Copyright (c) 2026 Marco Campana - marcocampana.net\0"
            VALUE "OriginalFilename", "mc-eml-viewer.exe\0"
            VALUE "ProductName", "MC - EML Viewer\0"
            VALUE "ProductVersion", "{ver_dots}\0"
        END
    END
    BLOCK "VarFileInfo"
    BEGIN
        VALUE "Translation", 0x0410, 1200
    END
END
"#
    );

    if fs::write(&rc_path, rc_content).is_err() {
        return;
    }

    // Compila le risorse Windows (icona + versione) con windres (GNU) se disponibile nel PATH
    if let Ok(status) = Command::new("windres")
        .arg(&rc_path)
        .arg("-O")
        .arg("coff")
        .arg("-o")
        .arg(&res_path)
        .status()
    {
        if status.success() {
            println!("cargo:rustc-link-arg={}", res_path.display());
        }
    }
}

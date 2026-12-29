//! Build the Win32 icon group (ID 1 is what GPUI loads) and version resource.
//! No machine paths, timestamps, network access or installed image tools.
use std::{env, fs, path::PathBuf, process::Command};

#[path = "src/brand_icon.rs"]
mod brand_icon;

fn main() {
    println!("cargo:rerun-if-changed=src/brand_icon.rs");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=Cargo.toml");
    println!("cargo:rerun-if-env-changed=RC_x86_64_pc_windows_msvc");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::write(out.join("revgrove.ico"), brand_icon::icon()).expect("write icon");
    let version = env!("CARGO_PKG_VERSION");
    let numeric = format!(
        "{},{},{},0",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH")
    );
    fs::write(
        out.join("revgrove.rc"),
        format!(
            r#"
1 ICON "revgrove.ico"
1 VERSIONINFO
FILEVERSION {numeric}
PRODUCTVERSION {numeric}
FILEFLAGSMASK 0x3fL
FILEFLAGS 0
FILEOS 0x40004L
FILETYPE 1
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904b0"
    BEGIN
      VALUE "FileDescription", "RevGrove\0"
      VALUE "ProductName", "RevGrove\0"
      VALUE "OriginalFilename", "revgrove.exe\0"
      VALUE "InternalName", "revgrove\0"
      VALUE "FileVersion", "{version}\0"
      VALUE "ProductVersion", "{version}\0"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
        ),
    )
    .expect("write rc");
    let rc = env::var_os("RC_x86_64_pc_windows_msvc")
        .expect("Run scripts/build.ps1 to select the locked resource compiler");
    let status = Command::new(rc)
        .current_dir(&out)
        .args(["/no-preprocess", "/FO", "revgrove.res", "revgrove.rc"])
        .status()
        .expect("launch llvm-rc");
    assert!(status.success(), "resource compiler failed");
    println!(
        "cargo:rustc-link-arg-bin=revgrove={}",
        out.join("revgrove.res").display()
    );
    // The portable EXE has no symbol bundle. Keep the content-derived PE
    // stamp and omit the path-dependent CodeView identifier in Release.
    if env::var("PROFILE").as_deref() == Ok("release")
        && env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        println!("cargo:rustc-link-arg-bin=revgrove=/Brepro");
        println!("cargo:rustc-link-arg-bin=revgrove=/DEBUG:NONE");
    }
}

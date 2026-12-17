//! Icon, version info and manifest for RDM.exe (and the pictures tool).
//!
//! GNU windres hands its include folders to the C preprocessor through a shell line, so a project path with spaces
//! ("My Apps") breaks it. The .rc is written to a temp folder without spaces and names the icon and manifest by
//! full, quoted paths (the preprocessor leaves strings alone). The object replaces gcc's default manifest object.

use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/rdm.ico");
    println!("cargo:rerun-if-changed=assets/rdm.exe.manifest");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if let Err(e) = compile() {
        println!("cargo:warning=no Windows resources: {e}");
    }
}

fn compile() -> Result<(), String> {
    let dir = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").map_err(|e| e.to_string())?);
    let out = PathBuf::from(std::env::var("OUT_DIR").map_err(|e| e.to_string())?);
    let version = std::env::var("CARGO_PKG_VERSION").unwrap_or_else(|_| "0.1.0".into());
    let nums: Vec<u16> = version.split(['.', '-']).take(3).map(|p| p.parse().unwrap_or(0)).collect();
    let (a, b, c) = (nums.first().copied().unwrap_or(0), nums.get(1).copied().unwrap_or(0), nums.get(2).copied().unwrap_or(0));
    let path = |p: &Path| p.to_string_lossy().replace('\\', "/");
    let rc = format!(
        "1 ICON \"{icon}\"\n1 24 \"{manifest}\"\n\
         1 VERSIONINFO\nFILEVERSION {a},{b},{c},0\nPRODUCTVERSION {a},{b},{c},0\nFILEOS 0x40004\nFILETYPE 0x1\n\
         BEGIN\n BLOCK \"StringFileInfo\"\n BEGIN\n  BLOCK \"040904b0\"\n  BEGIN\n\
           VALUE \"ProductName\", \"RDM\"\n   VALUE \"FileDescription\", \"RDM download manager\"\n\
           VALUE \"FileVersion\", \"{version}\"\n   VALUE \"ProductVersion\", \"{version}\"\n\
           VALUE \"OriginalFilename\", \"RDM.exe\"\n  END\n END\n\
         BLOCK \"VarFileInfo\"\n BEGIN\n  VALUE \"Translation\", 0x409, 1200\n END\nEND\n",
        icon = path(&dir.join("assets/rdm.ico")),
        manifest = path(&dir.join("assets/rdm.exe.manifest")),
    );
    // a work folder without spaces for windres and its preprocessor
    let work = std::env::temp_dir().join(format!("rdm-res-{}", std::process::id()));
    if work.to_string_lossy().contains(' ') {
        return Err(format!("the temp folder has spaces: {}", work.display()));
    }
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    std::fs::write(work.join("rdm.rc"), rc).map_err(|e| e.to_string())?;
    // gcc links `default-manifest.o` from its own lib folder into every program (a second manifest, which ld can't
    // merge with ours); a folder of our own given with -B is searched first, so ours takes its place
    // (gcc hands that path on to ld split at spaces, so the folder is a temp one without spaces, one per OUT_DIR)
    let key = out.to_string_lossy().bytes().fold(0xcbf29ce484222325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100000001b3));
    let link = std::env::temp_dir().join(format!("rdm-link-{key:016x}"));
    let replace = !link.to_string_lossy().contains(' ');
    let obj = if replace {
        std::fs::create_dir_all(&link).map_err(|e| e.to_string())?;
        link.join("default-manifest.o")
    } else {
        out.join("rdm-res.o")
    };
    let windres = std::env::var("WINDRES").unwrap_or_else(|_| "windres".into());
    let st = Command::new(&windres)
        .current_dir(&work)
        .args(["-i", "rdm.rc", "-O", "coff", "-o"])
        .arg(&obj)
        .status()
        .map_err(|e| format!("{windres}: {e}"));
    let _ = std::fs::remove_dir_all(&work);
    if !st?.success() {
        return Err("windres failed".into());
    }
    if replace {
        println!("cargo:rustc-link-arg-bins=-B{}/", link.display());
    } else {
        // linked as is; ld then warns about two manifests
        println!("cargo:rustc-link-arg-bins={}", obj.display());
    }
    Ok(())
}

//! The MinGW desktop app and UI tests import TaskDialog from Common Controls v6.
use std::{env, error::Error, fs, path::PathBuf, process::Command};

fn main() -> Result<(), Box<dyn Error>> {
    if env::var("CARGO_CFG_TARGET_OS")? != "windows" || env::var("CARGO_CFG_TARGET_ENV")? != "gnu" {
        return Ok(());
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").ok_or("Missing build directory")?);
    println!("cargo:rerun-if-changed=../../packaging/windows/apicraft.manifest");
    println!("cargo:rerun-if-changed=../../packaging/windows/apicraft.rc");
    let object = out.join("apicraft.o");
    let status = Command::new("windres")
        .current_dir("../../packaging/windows")
        .args(["apicraft.rc", "-O", "coff", "-o"])
        .arg(&object)
        .status()?;
    if !status.success() {
        return Err("Could not compile the Windows manifest".into());
    }
    // Recent MinGW distributions inject a default manifest. Preserve all other
    // end files while letting the executable supply its own manifest.
    let specs = Command::new("gcc").arg("-dumpspecs").output()?;
    let specs = String::from_utf8(specs.stdout)?;
    let default_manifest = "%:if-exists(default-manifest.o%s)";
    if let Some(line) = specs.lines().find(|line| line.contains(default_manifest)) {
        let path = out.join("manifest.specs");
        fs::write(
            &path,
            format!("*endfile:\n{}\n\n", line.replace(default_manifest, "")),
        )?;
        println!("cargo:rustc-link-arg=-specs={}", path.display());
    }
    println!("cargo:rustc-link-arg={}", object.display());
    Ok(())
}

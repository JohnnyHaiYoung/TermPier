//! Windows Explorer reads the executable's icon resource, independently of winit.
use std::{env, io, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets/termpier.rc");
    println!("cargo:rerun-if-changed=assets/termpier.ico");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let msvc = env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc");
    let resource = out.join(if msvc { "termpier.res" } else { "termpier.o" });
    let mut compiler = if msvc {
        let mut rc = Command::new("rc.exe");
        rc.args(["/nologo", "/fo"])
            .arg(&resource)
            .arg("assets/termpier.rc");
        rc
    } else {
        // Cargo may use a MinGW linker outside PATH.
        let windres = env::var_os("RUSTC_LINKER")
            .map(PathBuf::from)
            .map(|linker| linker.with_file_name("windres.exe"))
            .filter(|exe| exe.is_file())
            .unwrap_or_else(|| "windres".into());
        let mut rc = Command::new(windres);
        rc.args(["-i", "assets/termpier.rc", "-O", "coff", "-o"])
            .arg(&resource);
        rc
    };
    match compiler.status() {
        Ok(status) if status.success() => {
            println!("cargo:rustc-link-arg-bin=termpier={}", resource.display());
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            println!("cargo:warning=Windows resource compiler unavailable. Only the running window will have the TermPier icon.");
        }
        other => panic!("failed to compile the TermPier icon resource: {other:?}"),
    }
}

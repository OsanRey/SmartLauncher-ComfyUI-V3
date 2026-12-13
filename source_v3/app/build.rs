use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=assets/launcher.rc");
    println!("cargo:rerun-if-changed=assets/SmartLauncher3.ico");

    let resource =
        PathBuf::from(env::var_os("OUT_DIR").expect("Cargo sets OUT_DIR")).join("launcher.res");
    let status = Command::new("rc.exe")
        .arg("/nologo")
        .arg("/fo")
        .arg(&resource)
        .arg("assets/launcher.rc")
        .status()
        .expect("run rc.exe from a Visual Studio Developer PowerShell with the Windows SDK");
    assert!(
        status.success(),
        "Windows resource compilation failed: {status}"
    );

    println!(
        "cargo:rustc-link-arg-bin=smart-launcher={}",
        resource.display()
    );
}

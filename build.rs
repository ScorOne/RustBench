#[path = "resources/windows.rs"]
mod windows;

use std::{env, fs, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=release-version.txt");
    println!("cargo:rerun-if-changed=resources/windows.rs");
    println!("cargo:rerun-if-env-changed=RUSTBENCH_RELEASE_VERSION");
    println!("cargo:rerun-if-env-changed=RUSTBENCH_WINDRES");
    let version = env::var("RUSTBENCH_RELEASE_VERSION")
        .unwrap_or_else(|_| include_str!("release-version.txt").trim().to_owned());
    let resource = windows::resource(&version).expect("Invalid RustBench release version");
    println!("cargo:rustc-env=RUSTBENCH_VERSION={version}");
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo provides OUT_DIR"));
    let res = out.join("rustbench.res");
    fs::write(&res, resource).expect("Could not write Windows resources");

    let link_input = match env::var("CARGO_CFG_TARGET_ENV").as_deref() {
        Ok("msvc") => res,
        Ok("gnu") => {
            let object = out.join("rustbench-res.o");
            let windres = env::var_os("RUSTBENCH_WINDRES").unwrap_or_else(|| "windres.exe".into());
            let target = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
                Ok("x86_64") => "pe-x86-64",
                Ok("x86") => "pe-i386",
                _ => panic!("Unsupported Windows GNU resource target"),
            };
            let status = Command::new(windres)
                .args(["-J", "res", "-O", "coff", "-F", target, "-i"])
                .arg(&res)
                .arg("-o")
                .arg(&object)
                .status()
                .expect("GNU windres is required for Windows builds; set RUSTBENCH_WINDRES or add it to PATH");
            assert!(status.success(), "GNU windres failed: {status}");
            object
        }
        _ => panic!("Unsupported Windows resource toolchain"),
    };
    println!(
        "cargo:rustc-link-arg-bin=rustbench={}",
        link_input.display()
    );
}

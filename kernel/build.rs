use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_DESKTOP_PET");
    if env::var_os("CARGO_FEATURE_DESKTOP_PET").is_none() { return; }
    let root = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("..");
    let script = root.join("scripts/build-desktop-pet.py");
    let atlas = root.join("assets/pets/mai.png");
    let additional = root.join("assets/pets/mai-extra.png");
    let output = PathBuf::from(env::var_os("OUT_DIR").unwrap()).join("mai.argb");
    for path in [&script, &atlas, &additional] { println!("cargo:rerun-if-changed={}", path.display()); }
    let status = Command::new("python3").args([script, atlas, additional, output]).status()
        .expect("desktop-pet requires python3 and Pillow at build time");
    assert!(status.success(), "desktop-pet sprite conversion failed");
}

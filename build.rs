use std::{env, fs, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=assets/JellyfinConsole.rc");
    println!("cargo:rerun-if-changed=assets/JellyfinConsole.ico");

    let target = env::var("TARGET").expect("Cargo target");
    assert!(
        target.ends_with("-windows-msvc"),
        "Jellyfin Console requires a Windows MSVC target"
    );

    let compiler = find_msvc_tools::find_tool(&target, "rc.exe")
        .expect("Windows SDK resource compiler (rc.exe) not found");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    let output = out_dir.join("JellyfinConsole.res");
    let version = format!(
        "#define APP_VERSION_NUMBER {},{},{},0\n#define APP_VERSION \"{}\"\n",
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH"),
        env!("CARGO_PKG_VERSION"),
    );
    fs::write(out_dir.join("version.h"), version).expect("write PE version header");
    let status = compiler
        .to_command()
        .current_dir("assets")
        .args(["/nologo", "/i"])
        .arg(&out_dir)
        .arg("/fo")
        .arg(&output)
        .arg("JellyfinConsole.rc")
        .status()
        .expect("run Windows SDK resource compiler");
    assert!(
        status.success(),
        "Windows resource compiler failed: {status}"
    );
    println!(
        "cargo:rustc-link-arg-bin=jellyfin-console={}",
        output.display()
    );
}

use std::{env, path::PathBuf, process::Command};

fn run(command: &mut Command) {
    assert!(command.status().expect("the SSH platform compiler starts").success(), "the SSH platform compiler failed");
}

fn main() {
    println!("cargo:rerun-if-changed=src/cryptokit.swift");
    for key in ["SDKROOT", "IPHONEOS_DEPLOYMENT_TARGET", "DEVELOPER_DIR"] { println!("cargo:rerun-if-env-changed={key}"); }
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("ios") || env::var_os("CARGO_FEATURE_SWIFT").is_none() { return; }
    let target = env::var("TARGET").expect("Cargo target");
    let arch = match env::var("CARGO_CFG_TARGET_ARCH").as_deref() { Ok("aarch64") => "arm64", other => panic!("unsupported SSH platform architecture {other:?}") };
    let version = env::var("IPHONEOS_DEPLOYMENT_TARGET").expect("the original mobile builder supplies deployment target");
    let sdk = env::var_os("SDKROOT").expect("the original mobile builder supplies SDKROOT");
    let simulator = target.ends_with("-sim");
    let name = if simulator { "iphonesimulator" } else { "iphoneos" };
    let triple = format!("{arch}-apple-ios{version}{}", if simulator { "-simulator" } else { "" });
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory"));
    let object = out.join("cryptokit.o");
    std::fs::create_dir_all(std::env::temp_dir()).expect("creating SSH platform temporary directory");
    run(Command::new("xcrun").args(["--sdk", name, "swiftc", "-parse-as-library", "-emit-object", "-module-name", "DispatchSSHPlatform", "-target", &triple, "-sdk"]).arg(sdk).args(["src/cryptokit.swift", "-o"]).arg(&object));
    run(Command::new("xcrun").args(["--sdk", name, "ar", "crs"]).arg(out.join("libdispatch_ssh_platform.a")).arg(object));
    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=dispatch_ssh_platform");
    for framework in ["CryptoKit", "Foundation", "Security", "LocalAuthentication"] { println!("cargo:rustc-link-lib=framework={framework}"); }
}

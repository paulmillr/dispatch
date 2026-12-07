//! Dispatch's vendored zstd (Vendor/Zstd, PROVENANCE.md there) as one static library for the target, compiled as the
//! helper core compiles it (helper/core/build.rs): Apple targets with Xcode's clang and the target's SDK (macOS; the
//! iPhone, device or simulator by the target's ABI), Linux from a Mac with that clang for musl and the vendored
//! freestanding headers (a Mac has no Linux libc headers), anything else with the host's `cc`. `CC` names another
//! compiler for the target (helper/verify.md: musl on Linux). Its common, compress and decompress sources,
//! `-O2 -DXXH_NAMESPACE=ZSTD_`, two at a time.

use std::path::PathBuf;
use std::process::Command;

fn main() {
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let (vendor, out) = (manifest.join("../../../Vendor/Zstd"), PathBuf::from(std::env::var_os("OUT_DIR").unwrap()));
    let lib = vendor.join("lib");
    println!("cargo::rerun-if-changed={}", vendor.display());
    for name in ["CC", "MACOSX_DEPLOYMENT_TARGET", "IPHONEOS_DEPLOYMENT_TARGET"] {
        println!("cargo::rerun-if-env-changed={name}");
    }
    let var = |name: &str| std::env::var(name).unwrap_or_default();
    let (os, arch, host) = (var("CARGO_CFG_TARGET_OS"), var("CARGO_CFG_TARGET_ARCH"), var("HOST"));
    let deployment = |name: &str, default: &str| Some(var(name)).filter(|v| !v.is_empty()).unwrap_or_else(|| default.into());
    let sim = var("CARGO_CFG_TARGET_ABI") == "sim";
    let words = |text: &str| text.split_whitespace().map(String::from).collect::<Vec<_>>();
    let compiler: Vec<String> = match (std::env::var("CC"), os.as_str()) {
        (Ok(cc), _) => words(&cc),
        (_, "macos") => words(&format!("xcrun --sdk macosx clang -arch {} -mmacosx-version-min={}",
            if arch == "aarch64" { "arm64" } else { &arch }, deployment("MACOSX_DEPLOYMENT_TARGET", "11.0"))),
        (_, "ios") => words(&format!("xcrun --sdk {} clang --target=arm64-apple-ios{}{}", if sim { "iphonesimulator" } else { "iphoneos" },
            deployment("IPHONEOS_DEPLOYMENT_TARGET", "26.0"), if sim { "-simulator" } else { "" })),
        // clang's own stddef.h defers to the system's on musl (`__musl__`); freestanding, it defines size_t itself.
        (_, "linux") if host.contains("apple") => {
            let mut flags = words(&format!("xcrun clang --target={arch}-unknown-linux-musl -U__musl__ -ffreestanding -nostdlibinc -isystem"));
            flags.push(vendor.join("freestanding").display().to_string());
            flags
        }
        _ => vec!["cc".into()],
    };
    let objects = out.join("zstd");
    std::fs::create_dir_all(&objects).unwrap();
    let sources: Vec<PathBuf> = ["common", "compress", "decompress"]
        .iter()
        .flat_map(|part| std::fs::read_dir(lib.join(part)).unwrap().map(|entry| entry.unwrap().path()))
        .filter(|path| path.extension().is_some_and(|extension| extension == "c"))
        .collect();
    let compile = |source: &PathBuf| {
        let object = objects.join(source.file_stem().unwrap()).with_extension("o");
        let mut command = Command::new(&compiler[0]);
        command.args(&compiler[1..]);
        if os == "macos" { command.arg("-DZSTD_MULTITHREAD"); }
        let status = command
            .args(["-c", "-O2", "-fPIC", "-DXXH_NAMESPACE=ZSTD_"])
            .arg("-I")
            .arg(&lib)
            .arg(source)
            .arg("-o")
            .arg(&object)
            .status()
            .unwrap_or_else(|e| panic!("{}: {e}", compiler[0]));
        assert!(status.success(), "compiling {}", source.display());
        object
    };
    let (first, second) = sources.split_at(sources.len() / 2);
    let compiled: Vec<PathBuf> = std::thread::scope(|scope| {
        let job = scope.spawn(|| second.iter().map(compile).collect::<Vec<_>>());
        let mut done: Vec<PathBuf> = first.iter().map(compile).collect();
        done.extend(job.join().unwrap());
        done
    });
    let archive = out.join("libdispatch_zstd.a");
    let _ = std::fs::remove_file(&archive);
    // A Mac's ranlib cannot index ELF: a Linux archive made there has no index (rust-lld links it without one).
    let flags = if host.contains("apple") && os == "linux" { "rcS" } else { "rcs" };
    // Cargo may redirect its output while its configured TMPDIR still points at an absent target directory.
    std::fs::create_dir_all(std::env::temp_dir()).expect("creating archive temporary directory");
    let status = Command::new("ar").arg(flags).arg(&archive).args(&compiled).status().expect("ar");
    assert!(status.success(), "archiving zstd");
    println!("cargo::rustc-link-search=native={}", out.display());
    println!("cargo::rustc-link-lib=static=dispatch_zstd");
}

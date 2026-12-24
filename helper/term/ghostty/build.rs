fn main() {
    let prefix = std::env::var("GHOSTTY_VT").expect("GHOSTTY_VT: the prefix libghostty-vt was installed to");
    println!("cargo::rustc-link-search=native={prefix}/lib");
    println!("cargo::rustc-link-lib=dylib=ghostty-vt");
    println!("cargo::rerun-if-env-changed=GHOSTTY_VT");
    println!("cargo::rustc-env=GHOSTTY_VT={prefix}");
}

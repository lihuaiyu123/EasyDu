fn main() {
    println!("cargo:rerun-if-changed=third_party/fbink");
    println!("cargo:rerun-if-changed=third_party/fbink_shim.c");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "linux" {
        return;
    }

    cc::Build::new()
        .file("third_party/fbink/fbink.c")
        .file("third_party/fbink/cutef8/utf8.c")
        .file("third_party/fbink/cutef8/dfa.c")
        .file("third_party/fbink_shim.c")
        .include("third_party/fbink")
        .define("FBINK_FOR_KINDLE", None)
        .define("FBINK_MINIMAL", None)
        .define("FBINK_VERSION", "\"vendored\"")
        .flag_if_supported("-std=gnu11")
        .flag_if_supported("-Wno-unused-parameter")
        .flag_if_supported("-Wno-unused-function")
        .flag_if_supported("-Wno-unused-variable")
        .flag_if_supported("-Wno-sign-compare")
        .flag_if_supported("-Wno-missing-field-initializers")
        .flag_if_supported("-Wno-type-limits")
        .compile("fbink_shim");

    println!("cargo:rustc-link-lib=m");
}

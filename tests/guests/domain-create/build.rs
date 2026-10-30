//! Generate the pinned lab Xen SDK's libxl declarations; no hand-authored layout
//! substitutes for its opaque configuration/context ABI or toolstack policy.
use std::{env, path::PathBuf, process::Command};

/// Bind only the native entry points used by this lab-only libxl caller.
fn main() {
    let header = env::var("LIBXL_HEADER").expect("explicit pinned Xen SDK header");
    let library = env::var("LIBXL_LIBDIR").expect("explicit pinned Xen SDK library");
    let output =
        PathBuf::from(env::var_os("OUT_DIR").expect("Cargo output directory")).join("libxl.rs");
    let status = Command::new("bindgen").arg(&header)
        .args(["--allowlist-function", "(libxl_(ctx_alloc|ctx_free|domain_config_init|domain_config_dispose|domain_config_from_json|domain_create_new)|xtl_(createlogger_stdiostream|logger_destroy))"])
        .args(["--allowlist-var", "LIBXL_VERSION|stderr", "--no-layout-tests", "--no-doc-comments", "--output"])
        .arg(&output).status().expect("prepared bindgen executable");
    assert!(status.success(), "bind pinned lab Xen SDK");
    println!("cargo:rustc-link-search=native={library}");
    println!("cargo:rustc-link-lib=xenlight");
    println!("cargo:rustc-link-lib=xentoollog");
    println!("cargo:rerun-if-env-changed=LIBXL_HEADER");
    println!("cargo:rerun-if-env-changed=LIBXL_LIBDIR");
    println!("cargo:rerun-if-changed={header}");
}

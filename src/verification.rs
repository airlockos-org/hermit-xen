//! Explicit verification of the executable Xen protocol cores with pinned tools.

use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{env, fs, path::Path, process::Command};

/// Check tool identity, then verify production bodies and their proof dependencies.
/// Tool installation is explicit; this command never provisions a compiler/prover.
pub(crate) fn run(root: &Path) -> Result<()> {
    let pin: Value = serde_json::from_slice(&fs::read(root.join("verus.json"))?)?;
    let version = pin["version"].as_str().context("Verus version pin")?;
    let rust = pin["rust"].as_str().context("Verus Rust pin")?;
    let tools = env::var_os("HERMIT_XEN_VERUS_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            root.join(".cache/verus")
                .join(version)
                .join("verus-x86-linux")
        });
    ensure!(
        tools.join("verus").is_file(),
        "set HERMIT_XEN_VERUS_ROOT to the prepared pinned Verus directory"
    );
    let output = Command::new(tools.join("verus"))
        .env("RUSTUP_TOOLCHAIN", rust)
        .args(["--version", "--output-json"])
        .output()
        .context("inspect pinned Verus")?;
    ensure!(
        output.status.success(),
        "Verus version inspection failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let actual: Value = serde_json::from_slice(&output.stdout)?;
    ensure!(
        actual["verus"]["version"] == pin["version"] && actual["verus"]["commit"] == pin["commit"],
        "Verus identity differs from verus.json"
    );
    let mut paths = vec![tools];
    paths.extend(env::split_paths(&env::var_os("PATH").unwrap_or_default()));
    let path = env::join_paths(paths)?;
    for protocol in [
        "xen-guest-core",
        "xen-store-protocol",
        "xen-net-protocol",
        "xen-vchan-protocol",
    ] {
        let manifest = format!("vendor/rust-vmm-xen/{protocol}/Cargo.toml");
        let status = Command::new("cargo")
            .current_dir(root)
            .env("PATH", &path)
            .env("RUSTUP_TOOLCHAIN", rust)
            .args([
                "verus",
                "verify",
                "--manifest-path",
                &manifest,
                "--locked",
                "--target-dir",
                "target/verus",
                "--fwd-verus-args-to",
                "roots",
                "--",
                "--no-cheating",
            ])
            .status()
            .with_context(|| format!("verify executable {protocol}"))?;
        ensure!(status.success(), "{protocol} verification failed");
    }
    Ok(())
}

mod build_probe;
use build_probe::{Probe, ALLOCATOR_FEATURE, ALLOCATOR_PROBE};
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;

// Cargo resolves build.rustc and any wrappers before running this script.
// Record Cargo's effective target flags as well as the compiler and target.
fn record_compiler() {
    let version = build_probe::rustc()
        .arg("-vV")
        .output()
        .expect("query rustc");
    assert!(version.status.success(), "rustc -vV failed");
    let target = env::var("TARGET").expect("Cargo must set TARGET");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo must set OUT_DIR"));
    let details = String::from_utf8(version.stdout).expect("rustc version must be UTF-8");
    fs::write(
        out.join("hive-bench-compiler.txt"),
        format!("{target}\n{details}"),
    )
    .expect("record benchmark compiler");
    // Retain Cargo's argument separators, including spaces within a flag.
    let flags =
        env::var("CARGO_ENCODED_RUSTFLAGS").expect("Cargo must set CARGO_ENCODED_RUSTFLAGS");
    fs::write(out.join("hive-bench-rustflags.txt"), flags).expect("record benchmark flags");
    fs::write(
        out.join("hive-bench-features.txt"),
        env::var("CARGO_CFG_TARGET_FEATURE").unwrap_or_default(),
    )
    .expect("record target features");
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build_probe.rs");
    println!("cargo:rerun-if-env-changed=RUSTC_BOOTSTRAP");
    println!("cargo:rerun-if-env-changed=HIVE_DISABLE_BENCH_ALLOCATOR_GATE");
    println!("cargo:rustc-check-cfg=cfg(hive_allocator_gate)");
    println!("cargo:rustc-check-cfg=cfg(hive_bench_noinline)");
    println!("cargo:rerun-if-env-changed=HIVE_BENCH_NOINLINE");
    if env::var_os("HIVE_BENCH_NOINLINE").as_deref() == Some(OsStr::new("1")) {
        println!("cargo:rustc-cfg=hive_bench_noinline");
    }
    record_compiler();

    // Cargo's own -Zallow-features is absent from CARGO_ENCODED_RUSTFLAGS.
    // A polyfill-only build can explicitly skip the optional nightly gate.
    if env::var_os("HIVE_DISABLE_BENCH_ALLOCATOR_GATE").as_deref() == Some(OsStr::new("1")) {
        return;
    }

    // Workspace feature unification can enable hive/allocator_api without
    // enabling a corresponding feature on this package. Only opt into the
    // gate when necessary for the standard types and permitted on both targets.
    let library = Probe::new("hive_benches");
    if !library.supports("", ALLOCATOR_PROBE)
        && library.permits(ALLOCATOR_FEATURE, ALLOCATOR_PROBE)
        && Probe::new("allocations").permits(ALLOCATOR_FEATURE, ALLOCATOR_PROBE)
    {
        println!("cargo:rustc-cfg=hive_allocator_gate");
    }
}

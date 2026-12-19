use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const TRAVERSAL_PROBE: &str = r#"
use core::ops::Try;

pub struct Probe;

impl Iterator for Probe {
    type Item = ();

    fn next(&mut self) -> Option<()> {
        None
    }

    fn try_fold<B, F, R>(&mut self, init: B, mut f: F) -> R
    where
        F: FnMut(B, ()) -> R,
        R: Try<Output = B>,
    {
        if let Some(item) = self.next() {
            return match f(init, item).branch() {
                core::ops::ControlFlow::Continue(acc) => R::from_output(acc),
                core::ops::ControlFlow::Break(err) => R::from_residual(err),
            };
        }
        R::from_output(init)
    }
}
"#;

fn probe_traversal(compiler: &mut Command, source: &Path, feature: &str) -> Option<Output> {
    let code = format!("#![no_std]\n{feature}\n{TRAVERSAL_PROBE}");
    fs::write(source, code).expect("failed to write traversal probe");
    compiler.output().ok()
}

fn probe_compiler(target: &OsStr, source: &Path, out_dir: &Path) -> Command {
    let rustc = env::var_os("RUSTC").expect("Cargo must set RUSTC");
    let mut compiler_chain = ["RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"]
        .into_iter()
        .filter_map(env::var_os)
        .filter(|wrapper| !wrapper.is_empty())
        .chain(std::iter::once(rustc));
    let mut compiler = Command::new(compiler_chain.next().unwrap());
    // Use the library's crate name so the probe has the same feature permissions.
    compiler
        .args(compiler_chain)
        .args(["--crate-name", "hive", "--crate-type=lib", "--edition=2021"])
        .arg("--target")
        .arg(target)
        .arg("--emit=metadata")
        .arg("-o")
        .arg(out_dir.join("traversal_probe.rmeta"))
        .arg(source);
    compiler
}

fn pass_feature_flags(compiler: &mut Command, rustflags: &str) {
    let mut flags = rustflags.split('\x1f');
    while let Some(flag) = flags.next() {
        let option = if flag == "-Z" {
            flags.next()
        } else {
            flag.strip_prefix("-Z")
        };
        if let Some(option) = option.filter(|option| {
            matches!(
                option.split('=').next(),
                Some("allow-features" | "allow_features" | "crate-attr" | "crate_attr")
            )
        }) {
            compiler.args(["-Z", option]);
        }
    }
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=RUSTC_BOOTSTRAP");
    println!("cargo:rerun-if-env-changed=HIVE_DISABLE_OPTIMIZED_TRAVERSAL");
    println!("cargo:rustc-check-cfg=cfg(hive_optimized_traversal)");
    println!("cargo:rustc-check-cfg=cfg(hive_try_trait_v2)");

    // Cargo applies its own -Zallow-features restriction independently of this probe.
    if env::var_os("HIVE_DISABLE_OPTIMIZED_TRAVERSAL").as_deref() == Some(OsStr::new("1")) {
        return;
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo must set OUT_DIR"));
    let source = out_dir.join("traversal_probe.rs");
    let target = env::var_os("TARGET").expect("Cargo must set TARGET");
    let host = env::var_os("HOST").expect("Cargo must set HOST");
    let rustflags = env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
    let mut compiler = probe_compiler(&target, &source, &out_dir);
    if !rustflags.is_empty() {
        compiler.args(rustflags.split('\x1f'));
    }

    // Lints such as -Dmissing_docs say nothing about support for Try.
    // Cap them after user flags, solely for the synthetic crate.
    compiler.arg("--cap-lints=allow");
    let mut ungated = probe_traversal(&mut compiler, &source, "");
    if target != host
        && ungated.as_ref().is_some_and(|output| {
            let stderr = String::from_utf8_lossy(&output.stderr);
            !output.status.success()
                && (stderr.contains("E0463")
                    || stderr.contains("error loading target specification"))
        })
    {
        // The standalone probe may lack Cargo-built core or know only the name
        // of a custom target JSON file. Check the same Try API on the host.
        compiler = probe_compiler(&host, &source, &out_dir);
        pass_feature_flags(&mut compiler, &rustflags);
        compiler.arg("--cap-lints=allow");
        ungated = probe_traversal(&mut compiler, &source, "");
    }

    if !ungated.is_some_and(|output| output.status.success()) {
        let gated = probe_traversal(&mut compiler, &source, "#![feature(try_trait_v2)]");
        if !gated.is_some_and(|output| output.status.success()) {
            return;
        }
        println!("cargo:rustc-cfg=hive_try_trait_v2");
    }
    println!("cargo:rustc-cfg=hive_optimized_traversal");
}

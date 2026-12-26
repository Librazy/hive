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

const TRAVERSAL_FEATURE: &str = "#![feature(try_trait_v2)]";

const STATIC_ALLOCATOR_PROBE: &str = r#"
//! Check the pinning marker independently of the base allocator API.
pub use core::alloc::StaticAllocator;
"#;

const FEATURE_PERMISSION_PROBE: &str = r#"
//! Checks whether this build may enable the traversal feature.
use core::ops::Try;

const _: fn(()) -> Option<()> = Try::from_output;
"#;

fn compile_probe(
    compiler: &mut Command,
    source: &Path,
    feature: &str,
    probe: &str,
) -> Option<Output> {
    let code = format!("#![no_std]\n{feature}\n{probe}");
    fs::write(source, code).expect("failed to write compiler probe");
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

fn host_probe_flags<'a>(rustflags: &[&'a str]) -> Vec<&'a str> {
    let mut host_flags = Vec::new();
    let mut flags = rustflags.iter().copied();
    while let Some(flag) = flags.next() {
        match flag.split('=').next().unwrap() {
            "-A" | "-W" | "-D" | "-F" | "--allow" | "--warn" | "--deny" | "--forbid"
            | "--force-warn" | "--cap-lints" => {
                host_flags.push(flag);
                if !flag.contains('=') {
                    host_flags.extend(flags.next());
                }
                continue;
            }
            _ if flag
                .strip_prefix('-')
                .is_some_and(|option| option.starts_with(['A', 'W', 'D', 'F'])) =>
            {
                host_flags.push(flag);
                continue;
            }
            _ => {}
        }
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
            host_flags.extend(["-Z", option]);
        }
    }
    host_flags
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=RUSTC_BOOTSTRAP");
    println!("cargo:rerun-if-env-changed=HIVE_DISABLE_OPTIMIZED_TRAVERSAL");
    println!("cargo:rerun-if-env-changed=HIVE_DISABLE_ALLOCATOR_EXT");
    println!("cargo:rustc-check-cfg=cfg(hive_optimized_traversal)");
    println!("cargo:rustc-check-cfg=cfg(hive_try_trait_v2)");

    println!("cargo:rustc-check-cfg=cfg(hive_allocator_gate)");
    println!("cargo:rustc-check-cfg=cfg(hive_static_allocator)");
    println!("cargo:rustc-check-cfg=cfg(hive_static_allocator_gate)");
    let allocator_api = env::var_os("CARGO_FEATURE_ALLOCATOR_API").is_some();
    let disable_traversal =
        env::var_os("HIVE_DISABLE_OPTIMIZED_TRAVERSAL").as_deref() == Some(OsStr::new("1"));
    if disable_traversal && !allocator_api {
        return;
    }

    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo must set OUT_DIR"));
    let source = out_dir.join("traversal_probe.rs");
    let target = env::var_os("TARGET").expect("Cargo must set TARGET");
    let host = env::var_os("HOST").expect("Cargo must set HOST");
    let rustflags = env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default();
    let mut flags: Vec<_> = rustflags.split_terminator('\x1f').collect();
    let mut probe_target = &target;
    let mut compiler = probe_compiler(probe_target, &source, &out_dir);

    // Lints such as -Dmissing_docs say nothing about support for Try.
    // Cap them after user flags, solely for the synthetic crate.
    compiler.args(&flags).arg("--cap-lints=allow");
    let mut ungated = compile_probe(&mut compiler, &source, "", TRAVERSAL_PROBE);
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
        probe_target = &host;
        flags = host_probe_flags(&flags);
        compiler = probe_compiler(probe_target, &source, &out_dir);
        compiler.args(&flags).arg("--cap-lints=allow");
        ungated = compile_probe(&mut compiler, &source, "", TRAVERSAL_PROBE);
    }

    // Rust 1.100 stabilized the allocator subset used by Hive. Test the
    // actual imports so older nightlies can still enable the original gate.
    if allocator_api {
        let probe = "extern crate alloc; pub use alloc::alloc::{Allocator, AllocError, Global};";
        let allocator_feature = if compile_probe(&mut compiler, &source, "", probe)
            .is_some_and(|output| output.status.success())
        {
            ""
        } else {
            println!("cargo:rustc-cfg=hive_allocator_gate");
            "#![feature(allocator_api)]"
        };

        // Some nightlies exposed StaticAllocator through allocator_api before
        // allocator_ext existed. Start with the same gate as the library,
        // then try the separate gate at the user's actual lint levels.
        let mut marker = probe_compiler(probe_target, &source, &out_dir);
        marker.args(&flags);
        if compile_probe(
            &mut marker,
            &source,
            allocator_feature,
            STATIC_ALLOCATOR_PROBE,
        )
        .is_some_and(|output| output.status.success())
        {
            println!("cargo:rustc-cfg=hive_static_allocator");
        } else if env::var_os("HIVE_DISABLE_ALLOCATOR_EXT").as_deref() != Some(OsStr::new("1"))
            && compile_probe(
                &mut marker,
                &source,
                "#![feature(allocator_ext)]",
                STATIC_ALLOCATOR_PROBE,
            )
            .is_some_and(|output| output.status.success())
        {
            println!("cargo:rustc-cfg=hive_static_allocator");
            println!("cargo:rustc-cfg=hive_static_allocator_gate");
        }
    }
    if disable_traversal {
        return;
    }

    // Cargo applies its own -Zallow-features restriction independently of this probe.
    if !ungated.is_some_and(|output| output.status.success()) {
        let gated = compile_probe(&mut compiler, &source, TRAVERSAL_FEATURE, TRAVERSAL_PROBE);
        if !gated.is_some_and(|output| output.status.success()) {
            return;
        }
        // Check the feature attribute at the user's lint levels. The minimal
        // crate keeps lint checks on the synthetic iterator out of this test.
        let mut compiler = probe_compiler(probe_target, &source, &out_dir);
        compiler.args(flags);
        let permission = compile_probe(
            &mut compiler,
            &source,
            TRAVERSAL_FEATURE,
            FEATURE_PERMISSION_PROBE,
        );
        if !permission.is_some_and(|output| output.status.success()) {
            return;
        }
        println!("cargo:rustc-cfg=hive_try_trait_v2");
    }
    println!("cargo:rustc-cfg=hive_optimized_traversal");
}

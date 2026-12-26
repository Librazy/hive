mod build_probe;
use build_probe::{Probe, ALLOCATOR_FEATURE, ALLOCATOR_PROBE};
use std::env;
use std::ffi::OsStr;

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

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build_probe.rs");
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

    let probe = Probe::new("hive");
    if allocator_api {
        let allocator_feature = if probe.supports("", ALLOCATOR_PROBE) {
            ""
        } else {
            println!("cargo:rustc-cfg=hive_allocator_gate");
            ALLOCATOR_FEATURE
        };

        // Some nightlies exposed StaticAllocator through allocator_api before
        // allocator_ext existed. Start with the same gate as the library.
        if probe.permits(allocator_feature, STATIC_ALLOCATOR_PROBE) {
            println!("cargo:rustc-cfg=hive_static_allocator");
        } else if env::var_os("HIVE_DISABLE_ALLOCATOR_EXT").as_deref() != Some(OsStr::new("1"))
            && probe.permits("#![feature(allocator_ext)]", STATIC_ALLOCATOR_PROBE)
        {
            println!("cargo:rustc-cfg=hive_static_allocator");
            println!("cargo:rustc-cfg=hive_static_allocator_gate");
        }
    }
    if disable_traversal {
        return;
    }

    // Cargo applies its own -Zallow-features restriction independently of this probe.
    if !probe.supports("", TRAVERSAL_PROBE) {
        if !probe.supports(TRAVERSAL_FEATURE, TRAVERSAL_PROBE)
            || !probe.permits(TRAVERSAL_FEATURE, FEATURE_PERMISSION_PROBE)
        {
            return;
        }
        println!("cargo:rustc-cfg=hive_try_trait_v2");
    }
    println!("cargo:rustc-cfg=hive_optimized_traversal");
}

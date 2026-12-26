//! Shared compiler probes for Hive and its benchmark targets.
use std::env;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::path::PathBuf;
use std::process::Command;

pub const ALLOCATOR_PROBE: &str = r#"
//! Check the subset of the allocator API used by Hive.
extern crate alloc;
pub use alloc::alloc::{Allocator, AllocError, Global};
"#;
pub const ALLOCATOR_FEATURE: &str = "#![feature(allocator_api)]";

pub fn rustc() -> Command {
    let rustc = env::var_os("RUSTC").expect("Cargo must set RUSTC");
    let mut chain = ["RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"]
        .into_iter()
        .filter_map(env::var_os)
        .filter(|wrapper| !wrapper.is_empty())
        .chain(std::iter::once(rustc));
    let mut compiler = Command::new(chain.next().unwrap());
    compiler.args(chain);
    compiler
}

pub struct Probe {
    name: &'static str,
    out_dir: PathBuf,
    target: OsString,
    host: OsString,
    rustflags: String,
}

impl Probe {
    pub fn new(name: &'static str) -> Self {
        Self {
            name,
            out_dir: PathBuf::from(env::var_os("OUT_DIR").expect("Cargo must set OUT_DIR")),
            target: env::var_os("TARGET").expect("Cargo must set TARGET"),
            host: env::var_os("HOST").expect("Cargo must set HOST"),
            rustflags: env::var("CARGO_ENCODED_RUSTFLAGS").unwrap_or_default(),
        }
    }

    // Ignore unrelated lints on synthetic code when testing API availability.
    pub fn supports(&self, feature: &str, code: &str) -> bool {
        self.compile(feature, code, true)
    }

    // Check optional feature permissions at the user's actual lint levels.
    pub fn permits(&self, feature: &str, code: &str) -> bool {
        self.compile(feature, code, false)
    }

    fn compile(&self, feature: &str, code: &str, cap_lints: bool) -> bool {
        let flags: Vec<_> = self.rustflags.split_terminator('\x1f').collect();
        let source = self.out_dir.join("compiler_probe.rs");
        fs::write(&source, format!("#![no_std]\n{feature}\n{code}"))
            .expect("failed to write compiler probe");

        let compile = |target: &OsStr, flags: &[&str]| {
            let mut compiler = rustc();
            // Crate-scoped feature permissions depend on the target's name.
            compiler
                .args([
                    "--crate-name",
                    self.name,
                    "--crate-type=lib",
                    "--edition=2021",
                ])
                .arg("--target")
                .arg(target)
                .arg("--emit=metadata")
                .arg("-o")
                .arg(self.out_dir.join("compiler_probe.rmeta"))
                .arg(&source)
                .args(flags);
            if cap_lints {
                compiler.arg("--cap-lints=allow");
            }
            compiler.output().ok()
        };
        let mut result = compile(&self.target, &flags);
        if self.target != self.host
            && result.as_ref().is_some_and(|output| {
                let stderr = String::from_utf8_lossy(&output.stderr);
                !output.status.success()
                    && (stderr.contains("E0463")
                        || stderr.contains("error loading target specification"))
            })
        {
            // Cargo-built core or the target JSON may be unavailable to a
            // standalone probe. Preserve feature restrictions on the host.
            result = compile(&self.host, &host_probe_flags(&flags));
        }
        result.is_some_and(|output| output.status.success())
    }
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

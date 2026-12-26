// The comparison runner places its own copy of this module here so each
// snapshot keeps the library build script and probe from its own revision.
#[path = "../build_probe.rs"]
mod shared;
pub use shared::*;

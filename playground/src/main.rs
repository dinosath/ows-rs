//! The playground as a desktop app: `cargo run -p ows-playground`.

#[cfg(not(target_family = "wasm"))]
fn main() {
    ows_playground::run_desktop();
}

// The browser build starts from `ows_playground::start` (see src/lib.rs); this binary is only
// compiled for the desktop.
#[cfg(target_family = "wasm")]
fn main() {}

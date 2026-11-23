//! The development aids (docs/security.md, "Development aids"): the switches, test files and the touch FIFO that
//! make testing possible without opening the panel. They are on in the development build (Cargo feature
//! `dev-aids`, a default feature) and compiled out of a release build (`RELEASE=1 tools/build_image.sh`, which builds
//! the app with `--no-default-features`). One switch, one code base: every aid asks here.

/// The development aids are in this build.
pub const ON: bool = cfg!(feature = "dev-aids");

/// A development switch from the environment (None in a release build).
pub fn env(name: &str) -> Option<String> {
    if ON {
        std::env::var(name).ok()
    } else {
        None
    }
}

/// A development switch that only has to be set.
pub fn flag(name: &str) -> bool {
    ON && std::env::var_os(name).is_some()
}

/// A development test file or folder (in `/tmp`): never looked at in a release build.
pub fn file(path: &str) -> bool {
    ON && std::path::Path::new(path).exists()
}

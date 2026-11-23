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

/// A private detail in a log line (heard speech, answers, names, titles, addresses, a failed download's URL): as it
/// is in the development build, left out of a release build's log.
pub fn private<T: std::fmt::Display>(detail: T) -> String {
    if ON {
        detail.to_string()
    } else {
        "(hidden)".into()
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_private_detail_is_written_as_before_in_the_development_build() {
        let v = serde_json::json!({"view": "camera", "message": "Someone at the door"});
        if super::ON {
            assert_eq!(super::private(&v), format!("{v}"));
            assert_eq!(super::private("http://192.0.2.1:8123/api/tts_proxy/x?token=abc"), "http://192.0.2.1:8123/api/tts_proxy/x?token=abc");
        } else {
            assert_eq!(super::private(&v), "(hidden)");
        }
    }
}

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

thread_local! {
    /// Development: models given to the UI (a new model builds every element of its `for` again) and rows added to
    /// the app's models, per property, since the frame statistics last took them.
    static MODELS: std::cell::RefCell<std::collections::BTreeMap<&'static str, (u32, u32)>> =
        const { std::cell::RefCell::new(std::collections::BTreeMap::new()) };
}

/// Development: a new model given to the UI's property `name` (counted for the frame statistics).
pub fn model_set(name: &'static str) {
    if ON {
        MODELS.with(|m| m.borrow_mut().entry(name).or_default().0 += 1);
    }
}

/// Development: `n` rows added to the model of `name` (counted for the frame statistics).
pub fn rows_added(name: &'static str, n: usize) {
    if ON && n > 0 {
        MODELS.with(|m| m.borrow_mut().entry(name).or_default().1 += n as u32);
    }
}

/// Development: the models set and rows added per property since the last call, and the counts start again.
pub fn take_models() -> Vec<(&'static str, u32, u32)> {
    MODELS.with(|m| std::mem::take(&mut *m.borrow_mut()).into_iter().map(|(k, (a, b))| (k, a, b)).collect())
}

/// Development: the frame statistics' part on models over `secs` seconds: "models 0" on a screen that rebuilds
/// nothing, else the total a second and each property (new models, "+n rows" for rows added).
pub fn models_line(secs: f32) -> String {
    let list = take_models();
    let per = |n: u32| n as f32 / secs.max(0.001);
    let total: u32 = list.iter().map(|(_, a, b)| a + b).sum();
    if total == 0 {
        return "models 0".into();
    }
    let parts: Vec<String> = list
        .iter()
        .map(|&(k, a, b)| match (a, b) {
            (a, 0) => format!("{k} {:.1}", per(a)),
            (0, b) => format!("{k} +{:.1} rows", per(b)),
            (a, b) => format!("{k} {:.1} +{:.1} rows", per(a), per(b)),
        })
        .collect();
    format!("models {:.1}/s: {}", per(total), parts.join(", "))
}

#[cfg(test)]
mod tests {
    #[test]
    fn model_counts_are_taken_once_per_line() {
        super::take_models();
        super::model_set("home_items");
        super::model_set("home_items");
        super::rows_added("synth cars", 3);
        if super::ON {
            assert_eq!(super::models_line(2.0), "models 2.5/s: home_items 1.0, synth cars +1.5 rows");
        } else {
            assert_eq!(super::models_line(2.0), "models 0");
        }
        assert_eq!(super::models_line(2.0), "models 0");
    }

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

//! The UI's fonts, read from the UI bundle (`ui/fonts`) before the UI is built. A font file that is not there (the
//! image's own app without the bundle, or a bundle with a file missing) is left out with one log line: its texts take
//! the system font (DejaVu Sans in the image) instead, and the app runs on.
//!
//! Fonts imported in app.slint would be read by the UI's generated code, which stops the app when a file is missing
//! (its `register_font_from_path(..).unwrap()`); so app.slint imports none and they come from here.

use std::cell::Cell;
use std::path::{Path, PathBuf};

/// The font files of `ui/fonts` the pages name in `font-family`, in the order the generated code read them.
pub const FILES: &[&str] = &[
    "Caveat[wght].ttf",
    "CourierPrime-Bold.ttf",
    "CourierPrime-Regular.ttf",
    "DejaVuSansMono-Bold.ttf",
    "DejaVuSansMono.ttf",
    "NotoSans[wdth,wght].ttf",
    "Oswald[wght].ttf",
    "PressStart2P-Regular.ttf",
    "SpaceGrotesk[wght].ttf",
    "materialdesignicons-webfont.ttf",
];

/// The UI bundle's font folder.
pub fn dir() -> PathBuf {
    Path::new(env!("PANELOS_UI_PICTURES")).join("fonts")
}

thread_local! {
    /// The fonts were given to this thread's Slint (one platform per thread, its fonts once).
    static DONE: Cell<bool> = const { Cell::new(false) };
}

/// Gives the UI's fonts to this thread's Slint, once (after `set_platform`, before the first window is built). The
/// files that could not be read are logged and returned.
pub fn register() -> Vec<String> {
    if DONE.with(|d| d.replace(true)) {
        return Vec::new();
    }
    let dir = dir();
    let missing = register_from(&dir);
    if !missing.is_empty() {
        eprintln!(
            "nspanel-app: fonts: {} of {} not in {} (the system font stands in): {}",
            missing.len(),
            FILES.len(),
            dir.display(),
            missing.join(", ")
        );
    }
    missing
}

/// Gives the fonts in `dir` to this thread's Slint; the files that could not be read or taken.
fn register_from(dir: &Path) -> Vec<String> {
    let Some(ctx) = i_slint_core::SlintContext::current() else {
        return FILES.iter().map(|f| format!("{f} (no platform yet)")).collect();
    };
    let mut missing = Vec::new();
    for file in FILES {
        match std::fs::read(dir.join(file)) {
            // as the generated code did (the renderer's register_font_from_path)
            Ok(bytes) => {
                if ctx.font_context().borrow_mut().register_fonts(bytes.into()).is_empty() {
                    missing.push(format!("{file} (not a font)"));
                }
            }
            Err(e) => missing.push(format!("{file} ({e})")),
        }
    }
    missing
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_font_of_the_bundle_is_registered_and_app_slint_imports_none() {
        let mut on_disk: Vec<String> = std::fs::read_dir(dir())
            .expect("ui/fonts")
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .filter(|n| n.ends_with(".ttf") || n.ends_with(".otf"))
            .collect();
        on_disk.sort();
        let mut listed: Vec<String> = FILES.iter().map(|f| f.to_string()).collect();
        listed.sort();
        assert_eq!(on_disk, listed, "a font in ui/fonts that the app does not register (or the other way round)");
        // a font imported in a .slint file is read by the generated code, which stops the app when it is missing
        for entry in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/ui")).unwrap().flatten() {
            let path = entry.path();
            if path.extension().is_some_and(|e| e == "slint") {
                let text = std::fs::read_to_string(&path).unwrap();
                assert!(
                    !text.lines().any(|l| l.trim_start().starts_with("import \"") && (l.contains(".ttf") || l.contains(".otf"))),
                    "{} imports a font file",
                    path.display()
                );
            }
        }
    }

    #[test]
    fn missing_fonts_are_named_not_fatal() {
        struct NoScreen;
        impl slint::platform::Platform for NoScreen {
            fn create_window_adapter(&self) -> Result<std::rc::Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
                Ok(slint::platform::software_renderer::MinimalSoftwareWindow::new(
                    slint::platform::software_renderer::RepaintBufferType::NewBuffer,
                ))
            }
        }
        // (each test runs on its own thread, which has no platform yet)
        let _ = slint::platform::set_platform(Box::new(NoScreen));
        let empty = std::env::temp_dir().join(format!("nspanel-fonts-{}", std::process::id()));
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::write(empty.join("Oswald[wght].ttf"), b"not a font").unwrap();
        let missing = register_from(&empty);
        assert_eq!(missing.len(), FILES.len(), "{missing:?}");
        assert!(missing.iter().any(|m| m.starts_with("Oswald[wght].ttf (not a font)")), "{missing:?}");
        assert!(register_from(&dir()).is_empty(), "the bundle's own fonts are all taken");
        let _ = std::fs::remove_dir_all(&empty);
    }
}

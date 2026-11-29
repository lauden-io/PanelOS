// PanelOS: not part of Slint. The tinted copies of images (`colorize`), made once
// and used again (itemrenderer.rs, `panelos_colorize_image`). The renderer makes
// an image element's picture again whenever a property it reads is marked
// changed, and an animated element's are at every frame even when its picture and
// colour stay the same (the weather icon's frames); upstream makes a new copy on
// the GPU each time.
//
// A copy is found again by the picture it was made from (the same image object:
// images never change, and the entry holds it, so no other image can take its
// place), the exact brush, the scale factor and the GPU context. Kept: at most
// `MAX_ENTRIES` copies and `MAX_BYTES` (each entry counts its copy and the
// picture it holds); beyond that the least recently used go first. Cleared with
// the renderer's other graphics caches. No allocation when a copy is found.

use std::cell::{Cell, RefCell};

use i_slint_core::Brush;

/// The most copies kept.
pub const MAX_ENTRIES: usize = 32;
/// The most bytes kept (copies and the pictures they were made from); a bigger
/// copy is made each time, as upstream does.
pub const MAX_BYTES: usize = 4 << 20;

/// What the cache needs of the picture a copy is made from.
pub trait TintSource: Clone {
    /// Whether `other` is this same picture.
    fn same(&self, other: &Self) -> bool;
}

struct Entry<S, T> {
    source: S,
    brush: Brush,
    scale: u32,
    context: usize,
    tinted: T,
    bytes: usize,
    used: u64,
}

pub struct TintCache<S, T> {
    entries: RefCell<Vec<Entry<S, T>>>,
    /// Counts the look-ups: an entry's `used` is the count at its last use.
    clock: Cell<u64>,
}

impl<S, T> Default for TintCache<S, T> {
    fn default() -> Self {
        Self { entries: RefCell::new(Vec::new()), clock: Cell::new(0) }
    }
}

impl<S: TintSource, T: Clone> TintCache<S, T> {
    /// The copy of `source` tinted with `brush` at `scale` in `context`: the kept
    /// one, else the one `make` makes, kept when it fits (`bytes`: what the copy
    /// and `source` hold).
    pub fn get_or_make(
        &self,
        source: &S,
        brush: &Brush,
        scale: f32,
        context: usize,
        bytes: usize,
        make: impl FnOnce() -> Option<T>,
    ) -> Option<T> {
        let now = self.clock.get() + 1;
        self.clock.set(now);
        let scale = scale.to_bits();
        if let Some(entry) = self.entries.borrow_mut().iter_mut().find(|e| {
            e.scale == scale && e.context == context && e.source.same(source) && e.brush == *brush
        }) {
            entry.used = now;
            return Some(entry.tinted.clone());
        }
        let tinted = make()?;
        if bytes > MAX_BYTES {
            return Some(tinted);
        }
        let mut entries = self.entries.borrow_mut();
        let mut total: usize = entries.iter().map(|e| e.bytes).sum();
        while entries.len() >= MAX_ENTRIES || total + bytes > MAX_BYTES {
            let Some(oldest) = (0..entries.len()).min_by_key(|&i| entries[i].used) else { break };
            total -= entries.swap_remove(oldest).bytes;
        }
        entries.push(Entry {
            source: source.clone(),
            brush: brush.clone(),
            scale,
            context,
            tinted: tinted.clone(),
            bytes,
            used: now,
        });
        Some(tinted)
    }

    /// Drops every copy (the GPU context or the surface goes).
    pub fn clear(&self) {
        self.entries.borrow_mut().clear();
    }

    /// The copies kept and their bytes.
    #[cfg(test)]
    pub fn kept(&self) -> (usize, usize) {
        let entries = self.entries.borrow();
        (entries.len(), entries.iter().map(|e| e.bytes).sum())
    }
}

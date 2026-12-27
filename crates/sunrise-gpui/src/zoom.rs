//! Discord makes everything bigger or smaller with Ctrl+Plus and Ctrl+Minus. It multiplies each
//! size by a number as it draws, so Sunrise has to do the same with its own.

use std::sync::atomic::{AtomicPtr, AtomicU32, Ordering};

use sunrise_abi::{LocatorTable, RVA_ZOOMED_SIZE};

type FnZoomedSize = unsafe extern "C" fn(size: u8) -> f32;

const PROBE: u8 = 100;
const PLAUSIBLE: std::ops::RangeInclusive<f32> = 0.25..=5.0;

static ZOOMED_SIZE: AtomicPtr<()> = AtomicPtr::new(std::ptr::null_mut());
static LAST: AtomicU32 = AtomicU32::new(1.0_f32.to_bits());

pub(crate) fn install_from_locators(
    module_base: usize,
    locators: &LocatorTable,
    wrap: impl Fn(usize) -> Option<usize>,
) {
    if let Some(va) = locators
        .rva(RVA_ZOOMED_SIZE)
        .filter(|rva| *rva > 0)
        .and_then(|rva| wrap(module_base.saturating_add(rva as usize)))
    {
        install(va);
    }
}

fn install(function: usize) {
    ZOOMED_SIZE.store(function as *mut (), Ordering::Release);
}

/// 1 is 100%. Discord keeps it for the thread that draws. On every other thread it is 1.
pub fn zoom() -> f32 {
    let function = ZOOMED_SIZE.load(Ordering::Acquire);
    if function.is_null() {
        return 1.0;
    }
    let zoomed_size: FnZoomedSize = unsafe { std::mem::transmute(function) };
    let zoom = unsafe { zoomed_size(PROBE) } / f32::from(PROBE);
    if PLAUSIBLE.contains(&zoom) { zoom } else { 1.0 }
}

/// Call on the thread that draws, for `last_zoom`.
pub(crate) fn note_zoom() {
    LAST.store(zoom().to_bits(), Ordering::Relaxed);
}

/// The zoom of what was drawn last, for any thread.
pub fn last_zoom() -> f32 {
    f32::from_bits(LAST.load(Ordering::Relaxed))
}

/// The size on the screen of something that is this big at 100%.
pub fn zoomed(px: f32) -> f32 {
    px * zoom()
}

/// How big something that was measured on the screen would be at 100%.
pub fn unzoomed(px: f32) -> f32 {
    px / zoom()
}

/// Lines do not get thinner than a pixel.
pub(crate) fn zoomed_line(px: f32) -> f32 {
    zoomed(px).max(px.min(1.0))
}

#[cfg(test)]
pub(crate) fn with_zoom_for_tests<T>(zoom: f32, run: impl FnOnce() -> T) -> T {
    thread_local!(static ZOOM: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) });
    unsafe extern "C" fn mock(size: u8) -> f32 {
        f32::from(size) * ZOOM.get()
    }
    install(mock as *const () as usize);
    ZOOM.set(zoom);
    let result = run();
    ZOOM.set(1.0);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::seams::{ManaThemeTokens, STYLE_REFINEMENT_SIZE, StyleRefinementPatcher};
    use sunrise_abi::{ColorValue, Edges, LengthValue, TaffyPatch, VisualStylePatch};

    #[test]
    fn every_size_that_is_written_is_zoomed() {
        let px = |px| Some(LengthValue::Px(px));
        let taffy = TaffyPatch {
            width: px(32.0),
            height: Some(LengthValue::Percent(50.0)),
            padding: Some([px(8.0), None, None, None]),
            gap_x: px(4.0),
            ..Default::default()
        };
        let visual = VisualStylePatch {
            font_size: Some(16.0),
            line_height: Some(20.0),
            corner_radii: Some(Edges::all(8.0)),
            border_widths: Some(Edges::all(1.0)),
            border_color: Some(ColorValue::Rgba(1, 2, 3, 255)),
            opacity: Some(0.5),
            ..Default::default()
        };
        let patcher = StyleRefinementPatcher::canonical();
        let map = patcher.map();
        let written = |zoom| {
            with_zoom_for_tests(zoom, || {
                let mut style = [0; STYLE_REFINEMENT_SIZE];
                let tokens = ManaThemeTokens::default();
                patcher.patch_buffer(&mut style, &taffy, &visual, &tokens, true).unwrap();
                ["size", "padding", "gap", "corner_radii", "border_widths", "opacity"]
                    .map(|name| map.field(name).unwrap() + 4)
                    .into_iter()
                    .chain([map.field("size").unwrap() + 12])
                    .map(|at| f32::from_le_bytes(style[at..at + 4].try_into().unwrap()))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(written(1.0), [32.0, 8.0, 4.0, 8.0, 1.0, 0.5, 0.5]);
        assert_eq!(written(0.75), [24.0, 6.0, 3.0, 6.0, 1.0, 0.5, 0.5]);
        assert_eq!(written(2.0), [64.0, 16.0, 8.0, 16.0, 2.0, 0.5, 0.5]);
    }

    #[test]
    fn sizes_follow_the_zoom_and_come_back() {
        assert_eq!(zoomed(32.0), 32.0);
        with_zoom_for_tests(0.75, || {
            assert_eq!((zoomed(32.0), unzoomed(24.0)), (24.0, 32.0));
            assert_eq!((zoomed_line(1.0), zoomed_line(2.0), zoomed_line(0.0)), (1.0, 1.5, 0.0));
            let other = std::thread::spawn(zoom).join().unwrap();
            assert_eq!(other, 1.0, "only the thread that draws is zoomed");
        });
        for broken in [0.0, -1.0, f32::NAN, f32::INFINITY, 90.0] {
            assert_eq!(with_zoom_for_tests(broken, zoom), 1.0, "{broken}");
        }
        assert_eq!(zoom(), 1.0);
    }
}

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
    wrap: impl Fn(usize) -> usize,
) {
    if let Some(rva) = locators.rva(RVA_ZOOMED_SIZE).filter(|rva| *rva > 0) {
        install(wrap(module_base + rva as usize));
    }
}

fn install(function: usize) {
    ZOOMED_SIZE.store(function as *mut (), Ordering::Release);
}

#[cfg(any(test, feature = "test-support"))]
pub fn install_zoom_probe_for_tests(function: Option<unsafe extern "C" fn(u8) -> f32>) {
    let ptr = function.map_or(std::ptr::null_mut(), |f| f as *mut ());
    ZOOMED_SIZE.store(ptr, Ordering::Release);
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

/// The size on the screen of something that is this big at 100%, given a pre-probed zoom factor.
#[inline]
pub(crate) fn zoomed_with(px: f32, scale: f32) -> f32 {
    px * scale
}

/// The size on the screen of something that is this big at 100%.
pub fn zoomed(px: f32) -> f32 {
    zoomed_with(px, zoom())
}

/// How big something that was measured on the screen would be at 100%.
pub fn unzoomed(px: f32) -> f32 {
    px / zoom()
}

/// Lines do not get thinner than a pixel, given a pre-probed zoom factor.
#[inline]
pub(crate) fn zoomed_line_with(px: f32, scale: f32) -> f32 {
    zoomed_with(px, scale).max(px.min(1.0))
}

/// Lines do not get thinner than a pixel.
#[allow(dead_code)]
pub(crate) fn zoomed_line(px: f32) -> f32 {
    zoomed_line_with(px, zoom())
}

#[cfg(test)]
static TEST_ZOOM_LOCK: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

#[cfg(test)]
pub(crate) fn with_zoom_for_tests<T>(zoom: f32, run: impl FnOnce() -> T) -> T {
    let _guard = TEST_ZOOM_LOCK.lock();
    thread_local!(static ZOOM: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) });
    unsafe extern "C" fn mock(size: u8) -> f32 {
        f32::from(size) * ZOOM.get()
    }
    let prev = ZOOMED_SIZE.swap(mock as *const () as *mut (), Ordering::AcqRel);
    ZOOM.set(zoom);
    let result = run();
    ZOOM.set(1.0);
    ZOOMED_SIZE.store(prev, Ordering::Release);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::GpuiError;
    use crate::seams::{
        ManaThemeTokens, STYLE_REFINEMENT_SIZE, StyleExtraPatch, StyleRefinementPatcher,
    };
    use std::sync::atomic::AtomicUsize;
    use sunrise_abi::{
        AlignValue, ColorValue, DisplayValue, Edges, FlexDir, JustifyValue, LengthValue,
        OverflowValue, PositionValue, TaffyPatch, VisualStylePatch,
    };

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

    #[test]
    fn patch_buffer_and_extended_probe_zoom_at_most_once() {
        static PROBE_CALLS: AtomicUsize = AtomicUsize::new(0);
        unsafe extern "C" fn counting_mock(size: u8) -> f32 {
            PROBE_CALLS.fetch_add(1, Ordering::Relaxed);
            f32::from(size) * 1.5
        }

        let _guard = TEST_ZOOM_LOCK.lock();
        let prev = ZOOMED_SIZE.swap(counting_mock as *const () as *mut (), Ordering::AcqRel);

        let px = |v: f32| Some(LengthValue::Px(v));
        let taffy = TaffyPatch {
            display: Some(DisplayValue::Flex),
            position: Some(PositionValue::Absolute),
            overflow_x: Some(OverflowValue::Hidden),
            overflow_y: Some(OverflowValue::Scroll),
            flex_direction: Some(FlexDir::Column),
            gap_x: px(6.0),
            gap_y: px(8.0),
            flex_grow: Some(1.0),
            flex_shrink: Some(0.0),
            align_items: Some(AlignValue::Center),
            justify_content: Some(JustifyValue::SpaceBetween),
            aspect_ratio: Some(1.5),
            scrollbar_width: Some(8.0),
            padding: Some([px(4.0), px(8.0), px(12.0), px(16.0)]),
            margin: Some([px(2.0), px(4.0), px(6.0), px(8.0)]),
            inset: Some([px(1.0), px(2.0), px(3.0), px(4.0)]),
            width: px(100.0),
            height: px(40.0),
            min_width: px(50.0),
            min_height: px(20.0),
            max_width: px(200.0),
            max_height: px(80.0),
            ..Default::default()
        };
        let visual = VisualStylePatch {
            background: Some(ColorValue::Rgba(49, 51, 56, 255)),
            border_color: Some(ColorValue::Rgba(88, 101, 242, 255)),
            text_color: Some(ColorValue::Rgba(242, 243, 245, 255)),
            font_size: Some(16.0),
            font_weight: Some(600),
            line_height: Some(22.0),
            font_family: Some("gg sans".to_owned()),
            opacity: Some(0.9),
            corner_radii: Some(Edges::all(8.0)),
            border_widths: Some(Edges::all(1.0)),
            visibility_hidden: Some(false),
            ..Default::default()
        };
        let extra = StyleExtraPatch {
            flex_basis: px(120.0),
            flex_wrap: Some(true),
            flex_reverse: true,
            mouse_cursor: Some(1),
            border_widths_opt: Some([Some(1.0), Some(2.0), Some(1.0), Some(2.0)]),
            max_width_relative_one: true,
            clear_max_width: false,
            text_bg_color: Some(ColorValue::Rgba(30, 31, 34, 255)),
            underline: true,
            strikethrough: true,
            nowrap: true,
            truncate: true,
            max_lines: Some(3),
        };

        let patcher = StyleRefinementPatcher::canonical();
        let tokens = ManaThemeTokens::default();
        let mut buf = [0u8; STYLE_REFINEMENT_SIZE];

        // 1. Undersized buffer must fail before calling zoom().
        PROBE_CALLS.store(0, Ordering::Relaxed);
        let mut small = [0u8; 16];
        assert!(matches!(
            patcher.patch_buffer(&mut small, &taffy, &visual, &tokens, true),
            Err(GpuiError::InvalidStyleMap(_))
        ));
        assert!(matches!(
            patcher.patch_buffer_extended(&mut small, &taffy, &visual, &extra, &tokens, true),
            Err(GpuiError::InvalidStyleMap(_))
        ));
        assert_eq!(PROBE_CALLS.load(Ordering::Relaxed), 0);

        // 2. Full patch_buffer invokes ZOOMED_SIZE at most once.
        PROBE_CALLS.store(0, Ordering::Relaxed);
        patcher.patch_buffer(&mut buf, &taffy, &visual, &tokens, true).unwrap();
        assert_eq!(PROBE_CALLS.load(Ordering::Relaxed), 1);

        // 3. Full patch_buffer_extended invokes ZOOMED_SIZE at most once.
        PROBE_CALLS.store(0, Ordering::Relaxed);
        patcher
            .patch_buffer_extended(&mut buf, &taffy, &visual, &extra, &tokens, true)
            .unwrap();
        assert_eq!(PROBE_CALLS.load(Ordering::Relaxed), 1);

        ZOOMED_SIZE.store(prev, Ordering::Release);
    }
}

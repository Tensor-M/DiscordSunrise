use parking_lot::Mutex;
use rustc_hash::FxHashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::time::Instant;
use sunrise_abi::{LocatorTable, OFF_INTERACTIVITY_CONTENT_SIZE, OFF_INTERACTIVITY_SCROLL_OFFSET};

use crate::animations::CubicBezier;
use crate::dom_mutations::{INTERACTIVITY_ELEMENT_ID_OFFSET, read_phoenix_element_id_borrowed};
use crate::redraw::{is_plausible_ptr, read_at, request_next_frame};
use crate::theme_tokens::is_reduced_motion_enabled;

const BORROW_OFFSET: usize = 0x10;
const Y_OFFSET: usize = 0x1C;
const MIN_MOVE_PX: f32 = 0.01;

static SCROLL_OFFSET: AtomicUsize = AtomicUsize::new(0);
static CONTENT_SIZE: AtomicUsize = AtomicUsize::new(0);
static WHEEL_TURNS: AtomicU32 = AtomicU32::new(0);
static HAS_BOXES: AtomicBool = AtomicBool::new(false);
static BOXES: Mutex<Option<FxHashMap<String, ScrollBox>>> = Mutex::new(None);

#[derive(Debug, Clone, Copy)]
struct Glide {
    from: f32,
    to: f32,
    seconds: f32,
    curve: CubicBezier,
    started: Instant,
}

impl Glide {
    fn new(from: f32, to: f32, speed: f32, started: Instant) -> Self {
        let distance = to - from;
        let frames = (14.0 - distance.abs() / 60.0).clamp(6.0, 12.0);
        let seconds = frames / 60.0;
        let ease = CubicBezier::EASE_IN_OUT;
        let y1 = (speed * seconds / distance * ease.x1).clamp(0.0, 1.0);
        Self {
            from,
            to,
            seconds,
            curve: CubicBezier { y1, ..ease },
            started,
        }
    }

    fn place(&self, now: Instant) -> f32 {
        let passed = now.saturating_duration_since(self.started).as_secs_f32();
        self.place_after(passed)
    }

    fn speed(&self, now: Instant) -> f32 {
        const STEP: f32 = 0.001;
        let passed = now.saturating_duration_since(self.started).as_secs_f32();
        (self.place_after(passed + STEP) - self.place_after(passed)) / STEP
    }

    fn is_over(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.started).as_secs_f32() >= self.seconds
    }

    fn place_after(&self, passed: f32) -> f32 {
        self.from + (self.to - self.from) * self.curve.sample(passed / self.seconds)
    }
}

#[derive(Default)]
struct ScrollBox {
    padding: f32,
    offset_ptr: usize,
    shown: f32,
    lowest: f32,
    glide: Option<Glide>,
    wheel_turns: u32,
}

impl ScrollBox {
    fn next_place(&mut self, scrolled_to: f32, by_wheel: bool, now: Instant) -> f32 {
        let moved = scrolled_to - self.shown;
        if moved.abs() > MIN_MOVE_PX {
            let glide = self.glide.take();
            if !by_wheel {
                return scrolled_to;
            }
            let from = glide.map_or(self.shown, |g| g.place(now));
            let to = (glide.map_or(self.shown, |g| g.to) + moved).clamp(self.lowest, 0.0);
            if (to - from).abs() <= MIN_MOVE_PX {
                return to;
            }
            let speed = glide.map_or(0.0, |g| g.speed(now));
            self.glide = Some(Glide::new(from, to, speed, now));
        }
        self.glide.map_or(scrolled_to, |g| g.place(now))
    }
}

pub(crate) fn install_from_locators(locators: &LocatorTable) {
    let (Some(offset), Some(size)) = (
        locators.offset(OFF_INTERACTIVITY_SCROLL_OFFSET),
        locators.offset(OFF_INTERACTIVITY_CONTENT_SIZE),
    ) else {
        return;
    };
    CONTENT_SIZE.store(size, Ordering::Release);
    SCROLL_OFFSET.store(offset, Ordering::Release);
}

pub(crate) fn has_boxes() -> bool {
    HAS_BOXES.load(Ordering::Acquire)
}

pub(crate) fn note_box(id: &str, padding: f32) {
    if id.is_empty() {
        return;
    }
    let mut boxes = BOXES.lock();
    let boxes = boxes.get_or_insert_with(FxHashMap::default);
    if let Some(known) = boxes.get_mut(id) {
        known.padding = padding;
    } else {
        let new = ScrollBox {
            padding,
            ..Default::default()
        };
        boxes.insert(id.to_owned(), new);
    }
    HAS_BOXES.store(true, Ordering::Release);
}

pub(crate) fn note_wheel() {
    WHEEL_TURNS.fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn forget_boxes() {
    let mut boxes = BOXES.lock();
    *boxes = None;
    HAS_BOXES.store(false, Ordering::Release);
}

pub(crate) unsafe fn place_box(interactivity: *const u8, window: *mut c_void) {
    let place = |known: &mut ScrollBox, offset_ptr: usize| {
        let turns = WHEEL_TURNS.load(Ordering::Relaxed);
        let was_turned = std::mem::replace(&mut known.wheel_turns, turns) != turns;
        let is_same = std::mem::replace(&mut known.offset_ptr, offset_ptr) == offset_ptr;
        let now = Instant::now();
        let y = (offset_ptr + Y_OFFSET) as *mut f32;
        let by_wheel = was_turned && is_same && !is_reduced_motion_enabled();
        unsafe { *y = known.next_place(*y, by_wheel, now) };
        let is_moving = known.glide.is_some();
        known.glide = known.glide.filter(|glide| !glide.is_over(now));
        is_moving
    };
    if unsafe { with_box(interactivity as usize, place) } == Some(true) {
        request_next_frame(window);
    }
}

pub(crate) unsafe fn measure_box(interactivity: *const u8, height: f32) {
    let interactivity = interactivity as usize;
    let measure = |known: &mut ScrollBox, offset_ptr: usize| {
        let size = CONTENT_SIZE.load(Ordering::Acquire);
        let content: f32 = unsafe { read_at(interactivity, size + 4) };
        known.lowest = (height - known.padding - content).min(0.0);
        known.shown = unsafe { read_at(offset_ptr, Y_OFFSET) };
    };
    unsafe { with_box(interactivity, measure) };
}

unsafe fn with_box<T>(
    interactivity: usize,
    run: impl FnOnce(&mut ScrollBox, usize) -> T,
) -> Option<T> {
    if !has_boxes() {
        return None;
    }
    let field = SCROLL_OFFSET.load(Ordering::Acquire);
    if field == 0 || !is_plausible_ptr(interactivity) {
        return None;
    }
    let offset_ptr: usize = unsafe { read_at(interactivity, field) };
    if !is_plausible_ptr(offset_ptr) || unsafe { read_at::<isize>(offset_ptr, BORROW_OFFSET) } != 0
    {
        return None;
    }
    let id_ptr = (interactivity + INTERACTIVITY_ELEMENT_ID_OFFSET) as *const u8;
    let id = unsafe { read_phoenix_element_id_borrowed(id_ptr) }?;
    let key = &id[id.find("sunrise-")?..];
    let mut boxes = BOXES.lock();
    let boxes = boxes.as_mut()?;
    let known = boxes.get_mut(key)?;
    Some(run(known, offset_ptr))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    fn frame(started: Instant, number: u32) -> Instant {
        started + Duration::from_secs_f64(f64::from(number) / 60.0)
    }

    fn long_box() -> ScrollBox {
        ScrollBox {
            lowest: -500.0,
            ..Default::default()
        }
    }

    #[test]
    fn a_wheel_turn_glides_instead_of_jumping() {
        let start = Instant::now();
        let mut long = long_box();
        assert_eq!(long.next_place(-78.0, true, start), 0.0);
        let mut places = vec![0.0];
        for number in 1..=13 {
            long.shown = *places.last().unwrap();
            places.push(long.next_place(long.shown, false, frame(start, number)));
        }
        let steps: Vec<f32> = places.windows(2).map(|p| p[0] - p[1]).collect();
        assert!(
            steps.iter().all(|step| (0.0..15.0).contains(step)),
            "{steps:?}"
        );
        assert!((places[6] + 39.0).abs() < 6.0, "{places:?}");
        assert_eq!(places.last(), Some(&-78.0));
    }

    #[test]
    fn another_turn_keeps_the_speed() {
        let start = Instant::now();
        let mut long = long_box();
        long.next_place(-78.0, true, start);
        let middle = frame(start, 6);
        long.shown = long.next_place(0.0, false, middle);
        let speed = long.glide.unwrap().speed(middle);
        let place = long.next_place(long.shown - 78.0, true, middle);
        let glide = long.glide.unwrap();
        assert!((place - long.shown).abs() < 0.01);
        assert!((glide.speed(middle) - speed).abs() < speed.abs() * 0.1);
        assert!((glide.to + 156.0).abs() < 0.01);
    }

    #[test]
    fn it_stops_at_both_ends() {
        let start = Instant::now();
        let mut long = long_box();
        long.shown = -480.0;
        long.next_place(-558.0, true, start);
        assert_eq!(long.glide.unwrap().to, -500.0);
        long.glide = None;
        long.shown = -500.0;
        assert_eq!(long.next_place(-578.0, true, start), -500.0);
        assert!(long.glide.is_none());
        long.shown = 0.0;
        assert_eq!(long.next_place(78.0, true, start), 0.0);
        assert!(long.glide.is_none());
    }

    #[test]
    fn a_touchpad_moves_it_right_away() {
        let start = Instant::now();
        let mut long = long_box();
        assert_eq!(long.next_place(-9.5, false, start), -9.5);
        long.shown = -9.5;
        long.next_place(-87.5, true, start);
        assert_eq!(long.next_place(-12.0, false, frame(start, 1)), -12.0);
        assert!(long.glide.is_none());
    }

    static TEST_STATE_LOCK: Mutex<()> = Mutex::new(());

    #[repr(align(8))]
    struct AlignedBuf<const N: usize>([u8; N]);

    struct StateGuard {
        _lock: parking_lot::MutexGuard<'static, ()>,
        prev_scroll_offset: usize,
        prev_content_size: usize,
    }

    impl StateGuard {
        fn new() -> Self {
            let lock = TEST_STATE_LOCK.lock();
            let prev_scroll_offset = SCROLL_OFFSET.load(Ordering::Acquire);
            let prev_content_size = CONTENT_SIZE.load(Ordering::Acquire);
            forget_boxes();
            Self {
                _lock: lock,
                prev_scroll_offset,
                prev_content_size,
            }
        }
    }

    impl Drop for StateGuard {
        fn drop(&mut self) {
            forget_boxes();
            SCROLL_OFFSET.store(self.prev_scroll_offset, Ordering::Release);
            CONTENT_SIZE.store(self.prev_content_size, Ordering::Release);
        }
    }

    fn hold_boxes_lock_on_other_thread<F: FnOnce()>(body: F) {
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            let _guard = BOXES.lock();
            locked_tx.send(()).unwrap();
            release_rx.recv().unwrap();
        });
        locked_rx.recv().unwrap();
        body();
        release_tx.send(()).unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn has_boxes_tracks_note_box_empty_id_and_forget_boxes() {
        let _state = StateGuard::new();
        assert!(!has_boxes());

        // Empty IDs must not register a scroll box or flip HAS_BOXES.
        note_box("", 12.0);
        assert!(!has_boxes());
        assert!(BOXES.lock().is_none());

        // Non-empty ID registers and flips HAS_BOXES to true.
        note_box("sunrise-settings-scroll", 16.0);
        assert!(has_boxes());

        // Updating an existing box keeps HAS_BOXES true.
        note_box("sunrise-settings-scroll", 24.0);
        assert!(has_boxes());

        // forget_boxes clears BOXES and resets HAS_BOXES to false.
        forget_boxes();
        assert!(!has_boxes());
        assert!(BOXES.lock().is_none());
    }

    #[test]
    fn with_box_exits_without_locking_when_idle_or_non_sunrise() {
        const SCROLL_OFF: usize = 0x40;
        const CONTENT_OFF: usize = 0x80;

        let _state = StateGuard::new();

        let mut offset_cell = AlignedBuf([0u8; 64]);
        let mut interactivity = AlignedBuf([0u8; crate::test_support::INTERACTIVITY_BUFFER_BYTES]);
        let offset_ptr = offset_cell.0.as_mut_ptr() as usize;
        interactivity.0[SCROLL_OFF..SCROLL_OFF + 8].copy_from_slice(&offset_ptr.to_le_bytes());
        crate::test_support::write_static_element_id_in_interactivity(
            &mut interactivity.0,
            "chat-message-list",
        );
        let inter_addr = interactivity.0.as_ptr() as usize;

        // 1. Idle path (HAS_BOXES == false): must return None without acquiring BOXES.
        SCROLL_OFFSET.store(SCROLL_OFF, Ordering::Release);
        CONTENT_SIZE.store(CONTENT_OFF, Ordering::Release);
        hold_boxes_lock_on_other_thread(|| {
            assert_eq!(unsafe { with_box(inter_addr, |_, _| 1u32) }, None);
            unsafe { measure_box(interactivity.0.as_ptr(), 600.0) };
        });

        // 2. Active boxes, but SCROLL_OFFSET == 0: must return None without acquiring BOXES.
        note_box("sunrise-settings-scroll", 16.0);
        SCROLL_OFFSET.store(0, Ordering::Release);
        hold_boxes_lock_on_other_thread(|| {
            assert_eq!(unsafe { with_box(inter_addr, |_, _| 1u32) }, None);
        });

        // 3. Active boxes and valid SCROLL_OFFSET, but non-Sunrise element ID: must return None
        //    without acquiring BOXES.
        SCROLL_OFFSET.store(SCROLL_OFF, Ordering::Release);
        hold_boxes_lock_on_other_thread(|| {
            assert_eq!(unsafe { with_box(inter_addr, |_, _| 1u32) }, None);
            unsafe { measure_box(interactivity.0.as_ptr(), 600.0) };
        });

        // 4. Active boxes, valid Sunrise ID, but non-zero borrow flag: must return None without
        //    acquiring BOXES.
        crate::test_support::write_static_element_id_in_interactivity(
            &mut interactivity.0,
            "sunrise-settings-scroll",
        );
        offset_cell.0[BORROW_OFFSET..BORROW_OFFSET + 8].copy_from_slice(&1isize.to_le_bytes());
        hold_boxes_lock_on_other_thread(|| {
            assert_eq!(unsafe { with_box(inter_addr, |_, _| 1u32) }, None);
        });
    }

    #[test]
    fn measure_box_updates_registered_sunrise_scroll_container() {
        const SCROLL_OFF: usize = 0x40;
        const CONTENT_OFF: usize = 0x80;

        let _state = StateGuard::new();
        SCROLL_OFFSET.store(SCROLL_OFF, Ordering::Release);
        CONTENT_SIZE.store(CONTENT_OFF, Ordering::Release);
        note_box("sunrise-settings-scroll", 20.0);

        let mut offset_cell = AlignedBuf([0u8; 64]);
        offset_cell.0[Y_OFFSET..Y_OFFSET + 4].copy_from_slice(&(-42.5f32).to_le_bytes());

        let mut interactivity = AlignedBuf([0u8; crate::test_support::INTERACTIVITY_BUFFER_BYTES]);
        let offset_ptr = offset_cell.0.as_mut_ptr() as usize;
        interactivity.0[SCROLL_OFF..SCROLL_OFF + 8].copy_from_slice(&offset_ptr.to_le_bytes());
        interactivity.0[CONTENT_OFF + 4..CONTENT_OFF + 8].copy_from_slice(&1200.0f32.to_le_bytes());
        crate::test_support::write_static_element_id_in_interactivity(
            &mut interactivity.0,
            "wrapper-sunrise-settings-scroll",
        );

        unsafe { measure_box(interactivity.0.as_ptr(), 500.0) };

        let boxes = BOXES.lock();
        let known = boxes
            .as_ref()
            .and_then(|map| map.get("sunrise-settings-scroll"))
            .expect("registered scroll box should exist");
        assert_eq!(known.lowest, -720.0);
        assert_eq!(known.shown, -42.5);
    }

    #[test]
    fn bench_measure_box_10k_idle_and_non_sunrise() {
        const ITERATIONS: usize = 10_000;
        const SCROLL_OFF: usize = 0x40;
        const CONTENT_OFF: usize = 0x80;

        let _state = StateGuard::new();
        SCROLL_OFFSET.store(SCROLL_OFF, Ordering::Release);
        CONTENT_SIZE.store(CONTENT_OFF, Ordering::Release);

        let mut offset_cell = AlignedBuf([0u8; 64]);
        let mut interactivity = AlignedBuf([0u8; crate::test_support::INTERACTIVITY_BUFFER_BYTES]);
        let offset_ptr = offset_cell.0.as_mut_ptr() as usize;
        interactivity.0[SCROLL_OFF..SCROLL_OFF + 8].copy_from_slice(&offset_ptr.to_le_bytes());
        crate::test_support::write_static_element_id_in_interactivity(
            &mut interactivity.0,
            "chat-message-list",
        );
        let inter_ptr = interactivity.0.as_ptr();

        let idle_start = Instant::now();
        for _ in 0..ITERATIONS {
            unsafe { measure_box(std::hint::black_box(inter_ptr), std::hint::black_box(600.0)) };
        }
        let idle_elapsed = idle_start.elapsed();

        note_box("sunrise-settings-scroll", 16.0);
        let non_sunrise_start = Instant::now();
        for _ in 0..ITERATIONS {
            unsafe { measure_box(std::hint::black_box(inter_ptr), std::hint::black_box(600.0)) };
        }
        let non_sunrise_elapsed = non_sunrise_start.elapsed();

        eprintln!(
            "measure_box {ITERATIONS} calls: idle={idle_elapsed:?}, non_sunrise={non_sunrise_elapsed:?}"
        );
    }
}

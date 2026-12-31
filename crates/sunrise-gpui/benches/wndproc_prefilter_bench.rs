//! Wall-clock benchmark for `sunrise_wndproc` prefiltering and atomic fast paths
//! across unhandled Win32 messages and idle pointer dispatch, both uncontended
//! and under simulated lock contention on `InputRouter` and `INTERACTION_STORE`.
//!
//! Run explicitly on Windows with:
//! `cargo bench -p sunrise-gpui --bench wndproc_prefilter_bench`

use std::ffi::c_void;
use std::hint::black_box;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use sunrise_gpui::interaction::{
    end_active_slider_drag, lock_interaction_store_write_for_tests, set_focused_input_key,
    set_hovered_element, set_open_select_overlay, set_pressed_element,
};
use sunrise_gpui::prepaint::clear_committed_hitboxes;
use sunrise_gpui::wndproc::{
    InputRouter, global_input_router, register_global_input_router, subclass_phoenix_window,
    sunrise_wndproc, unsubclass_phoenix_window,
};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, GWLP_WNDPROC, HWND_MESSAGE, SetWindowLongPtrW, WINDOW_EX_STYLE,
    WINDOW_STYLE, WM_MOUSEMOVE, WM_NCHITTEST, WM_PAINT, WM_SETCURSOR, WM_WINDOWPOSCHANGING,
};
use windows::core::w;

unsafe extern "system" fn bench_noop_wndproc(
    _hwnd: HWND,
    _msg: u32,
    _wparam: WPARAM,
    _lparam: LPARAM,
) -> LRESULT {
    LRESULT(0)
}

fn median_ns(samples: &mut [f64]) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    samples[samples.len() / 2]
}

fn main() {
    let router = global_input_router().unwrap_or_else(|| {
        let r = Arc::new(Mutex::new(InputRouter::new()));
        register_global_input_router(r.clone());
        r
    });
    router.lock().reset();
    set_focused_input_key(None);
    let _ = set_hovered_element(None);
    let _ = set_pressed_element(None);
    set_open_select_overlay(None);
    let _ = end_active_slider_drag();
    clear_committed_hitboxes();

    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            w!("STATIC"),
            w!("SunriseWndProcBench"),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
            None,
            None,
            None,
        )
    }
    .expect("create bench message window");

    let base_addr = bench_noop_wndproc as *const c_void as isize;
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, base_addr);
    }
    subclass_phoenix_window(hwnd).expect("subclass bench window");

    const BATCH: usize = 4_000;
    const ITERATIONS: usize = 40;
    let unhandled_msgs = [WM_PAINT, WM_NCHITTEST, WM_SETCURSOR, WM_WINDOWPOSCHANGING];

    // Warmup
    for i in 0..512 {
        let msg = unhandled_msgs[i % unhandled_msgs.len()];
        let _ = black_box(unsafe { sunrise_wndproc(hwnd, msg, WPARAM(0), LPARAM(0)) });
        let _ = black_box(unsafe {
            sunrise_wndproc(hwnd, WM_MOUSEMOVE, WPARAM(0), LPARAM(((i & 0xFF) as isize) << 16 | 16))
        });
    }

    // 1. Uncontended patched dispatch
    let mut unhandled_uncontended = Vec::with_capacity(ITERATIONS);
    let mut pointer_uncontended = Vec::with_capacity(ITERATIONS);
    for _ in 0..ITERATIONS {
        let start = Instant::now();
        for i in 0..BATCH {
            let msg = unhandled_msgs[i % unhandled_msgs.len()];
            let _ = black_box(unsafe { sunrise_wndproc(hwnd, black_box(msg), WPARAM(0), LPARAM(0)) });
        }
        unhandled_uncontended.push(start.elapsed().as_nanos() as f64 / BATCH as f64);

        let start = Instant::now();
        for i in 0..BATCH {
            let lp = LPARAM((((i & 0xFF) as isize) << 16) | 32);
            let _ = black_box(unsafe { sunrise_wndproc(hwnd, WM_MOUSEMOVE, WPARAM(0), black_box(lp)) });
        }
        pointer_uncontended.push(start.elapsed().as_nanos() as f64 / BATCH as f64);
    }

    // 2. Contended patched dispatch while a background thread holds BOTH locks continuously
    let (ready_tx, ready_rx) = mpsc::channel();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = stop.clone();
    let router_bg = router.clone();
    let holder = std::thread::spawn(move || {
        let _r_guard = router_bg.lock();
        let _i_guard = lock_interaction_store_write_for_tests();
        ready_tx.send(()).expect("signal locks held");
        while !stop_bg.load(Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(1));
        }
    });
    ready_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("background holder acquired locks");

    let mut unhandled_contended = Vec::with_capacity(ITERATIONS);
    let mut pointer_contended = Vec::with_capacity(ITERATIONS);
    for _ in 0..ITERATIONS {
        let start = Instant::now();
        for i in 0..BATCH {
            let msg = unhandled_msgs[i % unhandled_msgs.len()];
            let _ = black_box(unsafe { sunrise_wndproc(hwnd, black_box(msg), WPARAM(0), LPARAM(0)) });
        }
        unhandled_contended.push(start.elapsed().as_nanos() as f64 / BATCH as f64);

        let start = Instant::now();
        for i in 0..BATCH {
            let lp = LPARAM((((i & 0xFF) as isize) << 16) | 32);
            let _ = black_box(unsafe { sunrise_wndproc(hwnd, WM_MOUSEMOVE, WPARAM(0), black_box(lp)) });
        }
        pointer_contended.push(start.elapsed().as_nanos() as f64 / BATCH as f64);
    }

    stop.store(true, Ordering::Release);
    holder.join().expect("join contention thread");

    // 3. Simulated pre-patch baseline (Arc::clone + InputRouter::lock + INTERACTION_STORE::write/read)
    let mut baseline_uncontended = Vec::with_capacity(ITERATIONS);
    for _ in 0..ITERATIONS {
        let start = Instant::now();
        for _ in 0..BATCH {
            if let Some(arc) = global_input_router() {
                let guard = arc.lock();
                black_box(guard.drawer_open());
                drop(guard);
            }
            let ig = lock_interaction_store_write_for_tests();
            black_box(&ig);
            drop(ig);
        }
        baseline_uncontended.push(start.elapsed().as_nanos() as f64 / BATCH as f64);
    }

    unsubclass_phoenix_window();
    unsafe {
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, base_addr);
        DestroyWindow(hwnd).expect("destroy bench window");
    }

    eprintln!(
        "wndproc_prefilter_bench ({BATCH} msgs x {ITERATIONS} iters):\n  \
         unhandled uncontended: {:.2} ns/msg\n  \
         unhandled contended:   {:.2} ns/msg\n  \
         pointer uncontended:   {:.2} ns/msg\n  \
         pointer contended:     {:.2} ns/msg\n  \
         pre-patch locked path: {:.2} ns/msg (uncontended)",
        median_ns(&mut unhandled_uncontended),
        median_ns(&mut unhandled_contended),
        median_ns(&mut pointer_uncontended),
        median_ns(&mut pointer_contended),
        median_ns(&mut baseline_uncontended),
    );
}

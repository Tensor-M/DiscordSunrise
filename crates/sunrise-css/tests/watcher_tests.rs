use std::fs;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use sunrise_abi::css::{LayerOrder, LengthValue};
use sunrise_css::{
    ReloadEvent, StylesheetWatcher, WatchSource, compile_stylesheet_call_count,
    selector_index_build_call_count,
};
use tempfile::TempDir;

static COUNTER_TEST_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn multi_source_watcher_delivers_per_source_stylesheets_and_retains_on_error() {
    let _guard = COUNTER_TEST_LOCK.lock();
    let dir = TempDir::new().expect("temp dir");
    let first_path = dir.path().join("base.sunrise.css");
    let second_path = dir.path().join("override.sunrise.css");
    fs::write(&first_path, "@layer theme { :root { --bg-primary: #111111; } #a { padding: 4px; } }\n")
        .expect("write first");
    fs::write(&second_path, "@layer user { :root { --bg-primary: #222222; } #b { padding: 8px; } }\n")
        .expect("write second");

    let events: Arc<Mutex<Vec<ReloadEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let events_cb = Arc::clone(&events);
    let watcher = StylesheetWatcher::start(
        vec![
            WatchSource {
                id: "theme.base".to_owned(),
                path: first_path.clone(),
                layer: LayerOrder::Theme,
                is_legacy_theme: false,
                alias_map: None,
            },
            WatchSource {
                id: "user.override".to_owned(),
                path: second_path.clone(),
                layer: LayerOrder::User,
                is_legacy_theme: false,
                alias_map: None,
            },
        ],
        Duration::from_secs(60),
        Some(Arc::new(move |evt| {
            events_cb.lock().push(evt);
        })),
    )
    .expect("start watcher");

    let initial_sheets = watcher.stylesheets_snapshot();
    assert_eq!(initial_sheets.len(), 2);
    assert_eq!(initial_sheets[0].id, "theme.base");
    assert_eq!(initial_sheets[1].id, "user.override");
    assert_eq!(initial_sheets[0].layer_order, LayerOrder::Theme);
    assert_eq!(initial_sheets[1].layer_order, LayerOrder::User);

    // Update second file and trigger manual reload: each file compiled once, IDs preserved.
    fs::write(&second_path, "@layer user { :root { --bg-primary: #333333; } #b { padding: 12px; } }\n")
        .expect("update second");
    let compiles_before = compile_stylesheet_call_count();
    let evt = watcher.reload_now().expect("reload_now");
    let compiles_delta = compile_stylesheet_call_count() - compiles_before;
    assert_eq!(compiles_delta, 2, "expected 1 compile per watched source");
    assert!(evt.error.is_none());
    assert_eq!(evt.stylesheets.len(), 2);
    assert_eq!(evt.stylesheets[0].id, "theme.base");
    assert_eq!(evt.stylesheets[1].id, "user.override");
    assert_eq!(
        evt.stylesheets[1].rules[0].taffy.padding,
        Some([Some(LengthValue::Px(12.0)); 4])
    );
    assert_eq!(watcher.stylesheets_snapshot()[1].rules[0].taffy.padding, Some([Some(LengthValue::Px(12.0)); 4]));

    // Remove second file: reload errors, emits empty stylesheets, and retains previous snapshot.
    fs::remove_file(&second_path).expect("remove second");
    assert!(watcher.reload_now().is_err());
    let recorded = events.lock();
    let last_evt = recorded.last().expect("error reload event");
    assert!(last_evt.error.is_some());
    assert!(last_evt.stylesheets.is_empty());
    assert_eq!(watcher.stylesheets_snapshot().len(), 2);
    assert_eq!(
        watcher.stylesheets_snapshot()[1].rules[0].taffy.padding,
        Some([Some(LengthValue::Px(12.0)); 4])
    );
}

#[test]
fn watcher_builds_selector_index_and_merged_snapshot_lazily_with_generation_cache() {
    let _guard = COUNTER_TEST_LOCK.lock();
    let dir = TempDir::new().expect("temp dir");
    let first_path = dir.path().join("user.sunrise.css");
    let second_path = dir.path().join("theme.sunrise.css");
    fs::write(
        &first_path,
        "@layer user { :root { --a: var(--missing-user); } #u { padding: 4px; } }\n",
    )
    .expect("write first");
    fs::write(
        &second_path,
        "@layer theme { :root { --b: var(--missing-theme); } #t { padding: 8px; } }\n",
    )
    .expect("write second");

    let events: Arc<Mutex<Vec<ReloadEvent>>> = Arc::new(Mutex::new(Vec::new()));
    let events_cb = Arc::clone(&events);

    let builds_before_start = selector_index_build_call_count();
    let watcher = StylesheetWatcher::start(
        vec![
            WatchSource {
                id: "user.first".to_owned(),
                path: first_path.clone(),
                layer: LayerOrder::User,
                is_legacy_theme: false,
                alias_map: None,
            },
            WatchSource {
                id: "theme.second".to_owned(),
                path: second_path.clone(),
                layer: LayerOrder::Theme,
                is_legacy_theme: false,
                alias_map: None,
            },
        ],
        Duration::from_secs(60),
        Some(Arc::new(move |evt| {
            events_cb.lock().push(evt);
        })),
    )
    .expect("start watcher");

    assert_eq!(
        selector_index_build_call_count() - builds_before_start,
        0,
        "StylesheetWatcher::start must not eagerly build SelectorIndex"
    );

    // Reload without calling index() must also trigger zero SelectorIndex::build calls.
    fs::write(
        &first_path,
        "@layer user { :root { --a: var(--missing-user); } #u { padding: 6px; } #u2 { padding: 2px; } }\n",
    )
    .expect("update first");
    let builds_before_reload = selector_index_build_call_count();
    let evt = watcher.reload_now().expect("reload_now");
    assert_eq!(
        selector_index_build_call_count() - builds_before_reload,
        0,
        "reload_now must not eagerly build SelectorIndex"
    );
    assert_eq!(evt.rule_count, 3);

    // snapshot() should merge lazily and cache for the current generation, matching ReloadEvent diagnostics order.
    let snap1 = watcher.snapshot();
    let snap2 = watcher.snapshot();
    assert!(Arc::ptr_eq(&snap1, &snap2), "snapshot() should return cached Arc on same generation");
    assert_eq!(snap1.rules.len(), 3);
    assert_eq!(
        evt.diagnostics.iter().map(|d| &d.message).collect::<Vec<_>>(),
        snap1.diagnostics.iter().map(|d| &d.message).collect::<Vec<_>>(),
        "ReloadEvent diagnostics order must match merge_stylesheets order"
    );

    // First index() builds once; second index() hits cache with zero rebuilds.
    let builds_before_index = selector_index_build_call_count();
    let idx1 = watcher.index();
    assert_eq!(
        selector_index_build_call_count() - builds_before_index,
        1,
        "first index() call should build SelectorIndex once"
    );
    assert_eq!(idx1.rule_count(), 3);

    let idx2 = watcher.index();
    assert_eq!(
        selector_index_build_call_count() - builds_before_index,
        1,
        "subsequent index() call on same generation must hit cache"
    );
    assert!(Arc::ptr_eq(&idx1, &idx2), "index() should return cached Arc on same generation");

    // Another reload invalidates both caches, still building zero indexes until index() is called.
    fs::write(&second_path, "@layer theme { #t { padding: 10px; } }\n").expect("update second");
    let builds_before_reload2 = selector_index_build_call_count();
    let evt2 = watcher.reload_now().expect("second reload_now");
    assert_eq!(evt2.rule_count, 3);
    assert_eq!(
        selector_index_build_call_count() - builds_before_reload2,
        0,
        "second reload_now must not eagerly build SelectorIndex"
    );

    let idx3 = watcher.index();
    assert_eq!(
        selector_index_build_call_count() - builds_before_reload2,
        1,
        "index() after reload should rebuild SelectorIndex once"
    );
    assert!(!Arc::ptr_eq(&idx1, &idx3), "reload must invalidate cached SelectorIndex");

    // Failed reload retains previous state, reports retained rule_count, and does not trigger index builds.
    fs::remove_file(&second_path).expect("remove second");
    let builds_before_err = selector_index_build_call_count();
    assert!(watcher.reload_now().is_err());
    assert_eq!(
        selector_index_build_call_count() - builds_before_err,
        0,
        "failed reload must not build SelectorIndex"
    );
    let last_evt = events.lock().last().cloned().expect("error event");
    assert!(last_evt.error.is_some());
    assert_eq!(last_evt.rule_count, 3, "failed reload should report retained rule_count");
    let idx4 = watcher.index();
    assert!(Arc::ptr_eq(&idx3, &idx4), "failed reload must retain cached SelectorIndex");
    assert_eq!(
        selector_index_build_call_count() - builds_before_err,
        0,
        "index() after failed reload must still hit cache"
    );
}

#[test]
fn watcher_10x200_start_and_reload_skips_eager_merge_and_index_build() {
    use std::time::Instant;

    let _guard = COUNTER_TEST_LOCK.lock();
    let dir = TempDir::new().expect("temp dir");

    let build_css = |file_idx: usize, color: &str| {
        let mut out = format!("@layer user {{ :root {{ --bg-primary: {color}; }}\n");
        for rule_idx in 0..200 {
            out.push_str(&format!(
                "#node-{file_idx}-{rule_idx} {{ padding: {}px; }}\n",
                (rule_idx % 16) + 1
            ));
        }
        out.push_str("}\n");
        out
    };

    let mut sources = Vec::with_capacity(10);
    for i in 0..10 {
        let path = dir.path().join(format!("sheet-{i:02}.sunrise.css"));
        fs::write(&path, build_css(i, &format!("#1010{:02x}", i + 1))).expect("write css");
        sources.push(WatchSource {
            id: format!("watched-{i:02}"),
            path,
            layer: LayerOrder::User,
            is_legacy_theme: false,
            alias_map: None,
        });
    }

    let builds_before_start = selector_index_build_call_count();
    let t_start = Instant::now();
    let watcher = StylesheetWatcher::start(sources.clone(), Duration::from_secs(60), None)
        .expect("start watcher");
    let start_elapsed = t_start.elapsed();
    let start_builds = selector_index_build_call_count() - builds_before_start;

    fs::write(&sources[9].path, build_css(9, "#334455")).expect("update sheet-09");
    let builds_before_reload = selector_index_build_call_count();
    let t_reload = Instant::now();
    let evt = watcher.reload_now().expect("reload_now");
    let reload_elapsed = t_reload.elapsed();
    let reload_builds = selector_index_build_call_count() - builds_before_reload;

    let t_lazy_index = Instant::now();
    let idx = watcher.index();
    let lazy_index_elapsed = t_lazy_index.elapsed();

    eprintln!(
        "watcher_10x200_css_only: start_elapsed={start_elapsed:?} (index_builds={start_builds}); reload_elapsed={reload_elapsed:?} (compile_us={}, index_builds={reload_builds}); lazy_merge_and_index={lazy_index_elapsed:?} (rules={})",
        evt.compile_us,
        idx.rule_count()
    );

    assert_eq!(start_builds, 0, "start must not eagerly build SelectorIndex");
    assert_eq!(reload_builds, 0, "reload must not eagerly build SelectorIndex");
    assert_eq!(evt.rule_count, 2000);
    assert_eq!(idx.rule_count(), 2000);
}

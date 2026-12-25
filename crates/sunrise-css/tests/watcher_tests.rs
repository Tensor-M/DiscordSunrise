use std::fs;
use std::sync::Arc;
use std::time::Duration;

use parking_lot::Mutex;
use sunrise_abi::css::{LayerOrder, LengthValue};
use sunrise_css::{ReloadEvent, StylesheetWatcher, WatchSource, compile_stylesheet_call_count};
use tempfile::TempDir;

#[test]
fn multi_source_watcher_delivers_per_source_stylesheets_and_retains_on_error() {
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

//! The hooks on Discord's cache only look, and only after Discord has read a row.

use parking_lot::Mutex;
use std::ffi::c_void;
use sunrise_hooks::cached_servers::{
    CachedRow, install_cached_channel_orig, install_cached_server_orig, set_cached_row_callback,
    sunrise_cached_channel_detour, sunrise_cached_server_detour,
};

static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());

unsafe extern "C" fn discords_server_row(
    out: *mut i64,
    closure: *mut c_void,
    id: *const u8,
    id_len: usize,
    json: *const u8,
    json_len: usize,
) -> *mut i64 {
    let json = unsafe { std::slice::from_raw_parts(json, json_len) };
    let id = unsafe { std::slice::from_raw_parts(id, id_len) };
    SEEN.lock().push(format!("discord {} {} {}", closure as usize, id.len(), json.len()));
    unsafe { *out = if json.starts_with(b"{") { -1 } else { 5 } };
    out
}

unsafe extern "C" fn discords_channel_from_json(
    out: *mut i64,
    json: *const u8,
    json_len: usize,
) -> *mut i64 {
    let json = unsafe { std::slice::from_raw_parts(json, json_len) };
    SEEN.lock().push(format!("discord {}", json.len()));
    unsafe { *out = if json.starts_with(b"{") { 0 } else { 2 } };
    out
}

#[test]
fn rows_are_seen_after_discord_read_them_and_only_if_they_were_fine() {
    install_cached_server_orig(discords_server_row as *const () as usize);
    install_cached_channel_orig(discords_channel_from_json as *const () as usize);
    set_cached_row_callback(|row| {
        let text = match row {
            CachedRow::Server { id, json } => format!("server {id} {json}"),
            CachedRow::Channel { json } => format!("channel {json}"),
        };
        SEEN.lock().push(text);
        panic!("a mistake in Sunrise");
    });
    let server = |json: &[u8]| {
        let mut out = 0i64;
        let closure = 7 as *mut c_void;
        let (id, len) = (b"200".as_ptr(), json.len());
        let place = &raw mut out;
        let result =
            unsafe { sunrise_cached_server_detour(place, closure, id, 3, json.as_ptr(), len) };
        assert_eq!(result, place);
        (out, std::mem::take(&mut *SEEN.lock()))
    };
    let (out, seen) = server(b"{}");
    assert_eq!((out, seen), (-1, vec!["discord 7 3 2".to_owned(), "server 200 {}".to_owned()]));
    assert_eq!(server(b"no"), (5, vec!["discord 7 3 2".to_owned()]));
    assert_eq!(server(b"{\xff"), (-1, vec!["discord 7 3 2".to_owned()]));

    let channel = |json: &[u8]| {
        let mut out = 0i64;
        let place = &raw mut out;
        let result = unsafe { sunrise_cached_channel_detour(place, json.as_ptr(), json.len()) };
        assert_eq!(result, place);
        (out, std::mem::take(&mut *SEEN.lock()))
    };
    assert_eq!(channel(b"{}"), (0, vec!["discord 2".to_owned(), "channel {}".to_owned()]));
    assert_eq!(channel(b"no"), (2, vec!["discord 2".to_owned()]));
}

use std::io::Result;

static CORE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/core.zst"));

pub fn read_core() -> Result<Vec<u8>> {
    if CORE.is_empty() {
        return std::fs::read(std::env::current_exe()?.with_file_name("sunrise_core.dll"));
    }
    zstd::decode_all(CORE)
}

pub fn core_hash() -> Option<String> {
    if !CORE.is_empty() {
        return Some(env!("SUNRISE_CORE_HASH").to_owned());
    }
    Some(blake3::hash(&read_core().ok()?).to_hex().to_string())
}

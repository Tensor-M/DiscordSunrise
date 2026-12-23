use std::path::Path;

const ICON: &str = "../../assets/sunrise.ico";

fn main() {
    println!("cargo:rerun-if-changed={ICON}");
    winresource::WindowsResource::new()
        .set_icon(ICON)
        .set("FileDescription", "Discord Sunrise")
        .set("ProductName", "Discord Sunrise")
        .compile()
        .expect("add the icon");

    println!("cargo:rerun-if-env-changed=SUNRISE_CORE_DLL");
    let mut packed = Vec::new();
    let mut hash = String::new();
    if let Some(dll) = std::env::var_os("SUNRISE_CORE_DLL").filter(|path| !path.is_empty()) {
        let dll = Path::new("../..").join(dll);
        println!("cargo:rerun-if-changed={}", dll.display());
        let core = std::fs::read(dll).expect("read SUNRISE_CORE_DLL");
        packed = zstd::encode_all(core.as_slice(), 19).expect("pack the core");
        hash = blake3::hash(&core).to_hex().to_string();
    }
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    std::fs::write(Path::new(&out).join("core.zst"), packed).expect("save the core");
    println!("cargo:rustc-env=SUNRISE_CORE_HASH={hash}");
}

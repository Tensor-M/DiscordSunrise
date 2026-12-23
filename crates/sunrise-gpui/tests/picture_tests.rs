use image::{DynamicImage, ImageFormat, Rgba, RgbaImage};
use std::io::Cursor;
use std::sync::Arc;
use sunrise_abi::{UiNode, WidgetType};
use sunrise_gpui::assets::{COW_OPTION_NONE_TAG, sunrise_composite_asset_load_detour};
use sunrise_gpui::pictures::{add_picture, is_picture_path};
use sunrise_gpui::seams::StyleRefinementPatcher;
use sunrise_gpui::splicer::{
    PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET, PhoenixHostOps, SimulatedPhoenixHostOps,
    VNodeMaterializer, register_global_materializer,
};
use sunrise_gpui::theme_tokens::ManaThemeTokens;

fn cover() -> String {
    let mut file = Vec::new();
    DynamicImage::from(RgbaImage::from_pixel(300, 300, Rgba([10, 200, 90, 255])))
        .write_to(&mut Cursor::new(&mut file), ImageFormat::Png)
        .unwrap();
    add_picture(&file).unwrap()
}

fn materializer() -> (Arc<SimulatedPhoenixHostOps>, Arc<VNodeMaterializer>) {
    let host = Arc::new(SimulatedPhoenixHostOps::new(
        PHOENIX_DIV_CHILDREN_DEFAULT_OFFSET,
    ));
    let materializer = Arc::new(VNodeMaterializer::new(
        host.clone(),
        StyleRefinementPatcher::canonical(),
    ));
    (host, materializer)
}

fn draw(materializer: &VNodeMaterializer, url: &str) {
    let node = UiNode {
        id: 1,
        widget_type: WidgetType::Image {
            url: url.to_owned(),
            width: Some(48.0),
            height: None,
        },
        ..Default::default()
    };
    let element = materializer
        .materialize_tree(&[node], 1, &ManaThemeTokens::default())
        .unwrap();
    materializer.release_element(element);
}

#[test]
fn a_picture_is_drawn_or_replaced_by_an_icon() {
    let path = cover();
    assert!(is_picture_path(&path));
    let (host, materializer) = materializer();
    draw(&materializer, &path);
    assert!(host.recorded_pictures().is_empty());
    assert_eq!(host.recorded_svgs()[0].0, "icons/Music.svg");

    host.clear_recorded_svgs();
    host.set_simulate_tier_a(true);
    draw(&materializer, &path);
    assert_eq!(host.recorded_pictures(), vec![(path, 48.0)]);
    assert!(host.recorded_svgs().is_empty());

    draw(&materializer, "https://example.com/cover.png");
    assert_eq!(host.recorded_pictures().len(), 1, "nothing from the network");
}

#[test]
fn discord_gets_its_own_copy_of_a_picture() {
    let (host, materializer) = materializer();
    register_global_materializer(materializer);
    let load = |path: &str| {
        let mut out = [0u64; 3];
        unsafe {
            sunrise_composite_asset_load_detour(
                &mut out,
                std::ptr::null(),
                path.as_ptr(),
                path.len(),
            )
        };
        out
    };
    let before = host.read_live_bytes();
    let [capacity, copy, len] = load(&cover());
    assert_eq!(capacity, len);
    assert_eq!(host.read_live_bytes() - before, len as i64);
    let bytes = unsafe { std::slice::from_raw_parts(copy as *const u8, len as usize) };
    assert_eq!(image::load_from_memory(bytes).unwrap().width(), 96);
    host.tracking_dealloc(copy as *mut u8, len as usize, 1);
    assert_eq!(host.read_live_bytes(), before);
    assert_eq!(load("sunrise/pictures/gone.png")[0], COW_OPTION_NONE_TAG);
}

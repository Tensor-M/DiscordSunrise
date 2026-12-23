use gpui::{AssetSource, Result, SharedString};
use std::borrow::Cow;

pub const BANNER: &str = "banner.svg";
pub const MARK: &str = "mark.svg";
pub const CHECK: &str = "check.svg";
pub const CLOSE: &str = "close.svg";
pub const MINIMIZE: &str = "minimize.svg";

pub struct Assets;

impl AssetSource for Assets {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let bytes: &'static [u8] = match path {
            BANNER => include_bytes!("../assets/banner.svg"),
            MARK => include_bytes!("../assets/mark.svg"),
            CHECK => include_bytes!("../assets/check.svg"),
            CLOSE => include_bytes!("../assets/close.svg"),
            MINIMIZE => include_bytes!("../assets/minimize.svg"),
            _ => return Ok(None),
        };
        Ok(Some(Cow::Borrowed(bytes)))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

pub fn fonts() -> Vec<Cow<'static, [u8]>> {
    vec![
        Cow::Borrowed(include_bytes!("../assets/fonts/Onest-Regular.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/Onest-Medium.ttf")),
        Cow::Borrowed(include_bytes!("../assets/fonts/Onest-Bold.ttf")),
    ]
}

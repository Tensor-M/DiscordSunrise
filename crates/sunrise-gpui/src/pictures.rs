//! Small pictures that Sunrise has in memory, like the cover of a song. Discord asks for them by
//! path when it draws them, the same way as for its own icons.

use image::{DynamicImage, GenericImageView, ImageFormat, ImageReader, imageops::FilterType};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher;
use std::io::Cursor;
use std::sync::Arc;

const PATH_PREFIX: &str = "sunrise/pictures/";
/// Sharp at twice the 48 pixels that covers have. Discord keeps every picture it has drawn, so
/// they are better small.
const SIDE: u32 = 96;
const MAX_KEPT: usize = 32;
const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
const MAX_SOURCE_SIDE: u32 = 8192;

struct Picture {
    path: String,
    bytes: Arc<[u8]>,
}

/// The last ones used, newest first.
static PICTURES: Mutex<VecDeque<Picture>> = Mutex::new(VecDeque::new());

/// Keeps a small square copy of an image file and returns the path to show it with. The same file
/// always gets the same path.
pub fn add_picture(file: &[u8]) -> Option<String> {
    let mut hasher = DefaultHasher::new();
    hasher.write(file);
    let path = format!("{PATH_PREFIX}{:016x}.png", hasher.finish());
    if picture(&path).is_none() {
        let bytes = small_square_png(file)?;
        let mut pictures = PICTURES.lock();
        pictures.push_front(Picture {
            path: path.clone(),
            bytes: bytes.into(),
        });
        pictures.truncate(MAX_KEPT);
    }
    Some(path)
}

pub fn is_picture_path(path: &str) -> bool {
    path.starts_with(PATH_PREFIX)
}

pub(crate) fn picture(path: &str) -> Option<Arc<[u8]>> {
    if !is_picture_path(path) {
        return None;
    }
    let mut pictures = PICTURES.lock();
    let at = pictures.iter().position(|picture| picture.path == path)?;
    let picture = pictures.remove(at)?;
    let bytes = picture.bytes.clone();
    pictures.push_front(picture);
    Some(bytes)
}

fn small_square_png(file: &[u8]) -> Option<Vec<u8>> {
    if file.len() > MAX_FILE_BYTES {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(file))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_SIDE);
    limits.max_image_height = Some(MAX_SOURCE_SIDE);
    reader.limits(limits);
    let picture = cut_out_cover(reader.decode().ok()?);
    let (width, height) = picture.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let small = picture.resize_to_fill(SIDE, SIDE, FilterType::Triangle);
    let mut png = Vec::new();
    DynamicImage::ImageRgba8(small.into_rgba8())
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .ok()?;
    Some(png)
}

/// On Windows 10 Spotify puts the cover on a transparent sheet, with its logo below it.
fn cut_out_cover(sheet: DynamicImage) -> DynamicImage {
    let (width, height) = sheet.dimensions();
    if !sheet.color().has_alpha() || width != height || width < 8 {
        return sheet;
    }
    let is_filled = |x: u32, y: u32| sheet.get_pixel(x, y).0[3] > 127;
    let row = height / 3;
    let left = (0..width).find(|&x| is_filled(x, row));
    let right = (0..width).rfind(|&x| is_filled(x, row));
    let (Some(left), Some(right)) = (left, right) else {
        return sheet;
    };
    let side = right - left + 1;
    let Some(top) = (0..height).find(|&y| is_filled(left + side / 2, y)) else {
        return sheet;
    };
    let is_cover = left > 0 && right + 1 < width && side > width / 2 && top + side < height;
    if is_cover {
        sheet.crop_imm(left, top, side, side)
    } else {
        sheet
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    /// The tests share the list of pictures.
    static LIST: Mutex<()> = Mutex::new(());

    fn file(image: RgbaImage) -> Vec<u8> {
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        bytes
    }

    fn shown(path: &str) -> RgbaImage {
        image::load_from_memory(&picture(path).unwrap())
            .unwrap()
            .into_rgba8()
    }

    #[test]
    fn covers_become_small_squares() {
        let _list = LIST.lock();
        let red = Rgba([200, 0, 0, 255]);
        let wide = RgbaImage::from_fn(400, 200, |x, _| {
            if (100..300).contains(&x) { red } else { Rgba([0, 0, 0, 255]) }
        });
        let path = add_picture(&file(wide.clone())).unwrap();
        assert_eq!(add_picture(&file(wide)), Some(path.clone()));
        let small = shown(&path);
        assert_eq!(small.dimensions(), (SIDE, SIDE));
        assert_eq!(*small.get_pixel(3, 50), red, "the middle is kept, not the black sides");
        assert_eq!(add_picture(b"no picture"), None);
        assert!(picture("sunrise/pictures/unknown.png").is_none());
        assert!(picture("https://example.com/cover.png").is_none());
    }

    #[test]
    fn the_logo_below_a_cover_is_cut_off() {
        let _list = LIST.lock();
        let (cover, logo) = (Rgba([0, 90, 200, 255]), Rgba([255, 255, 255, 255]));
        let sheet = RgbaImage::from_fn(300, 300, |x, y| match (x, y) {
            (33..267, 0..234) => cover,
            (110..190, 250..280) => logo,
            _ => Rgba([0, 0, 0, 0]),
        });
        let small = shown(&add_picture(&file(sheet)).unwrap());
        assert!(small.pixels().all(|pixel| *pixel == cover));

        let round = RgbaImage::from_fn(300, 300, |x, y| {
            let (dx, dy) = (i64::from(x) - 150, i64::from(y) - 150);
            if dx * dx + dy * dy < 145 * 145 { cover } else { Rgba([0, 0, 0, 0]) }
        });
        let small = shown(&add_picture(&file(round)).unwrap());
        assert_eq!(small.get_pixel(1, 1).0[3], 0, "other pictures stay whole");
    }

    #[test]
    fn only_the_last_pictures_are_kept() {
        let _list = LIST.lock();
        let one = |shade: u8| {
            add_picture(&file(RgbaImage::from_pixel(10, 10, Rgba([shade, 1, 2, 255])))).unwrap()
        };
        let first = one(100);
        for shade in 0..MAX_KEPT as u8 {
            one(shade);
        }
        assert!(picture(&first).is_none());
        assert_eq!(one(100), first, "it can come back");
        assert!(PICTURES.lock().len() <= MAX_KEPT);
    }
}

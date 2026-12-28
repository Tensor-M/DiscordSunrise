use image::{DynamicImage, GenericImageView, ImageFormat, ImageReader, imageops::FilterType};
use parking_lot::Mutex;
use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::hash::Hasher;
use std::io::Cursor;
use std::sync::Arc;

const PATH_PREFIX: &str = "sunrise/pictures/";
const SIDE: u32 = 96;
const MAX_KEPT: usize = 256;
const MAX_FILE_BYTES: usize = 16 * 1024 * 1024;
const MAX_SOURCE_SIDE: u32 = 8192;

struct Picture {
    path: String,
    bytes: Arc<[u8]>,
}

static PICTURES: Mutex<VecDeque<Picture>> = Mutex::new(VecDeque::new());

pub fn add_picture(file: &[u8]) -> Option<String> {
    add_small(file, "", true, cut_out_cover)
}

fn add_small(
    file: &[u8],
    kind: &str,
    upscale: bool,
    cut: impl FnOnce(DynamicImage) -> DynamicImage,
) -> Option<String> {
    let mut hasher = DefaultHasher::new();
    hasher.write(file);
    let path = format!("{PATH_PREFIX}{:016x}{kind}.png", hasher.finish());
    if picture(&path).is_none() {
        let bytes = small_square_png(file, upscale, cut)?;
        let mut pictures = PICTURES.lock();
        pictures.push_front(Picture {
            path: path.clone(),
            bytes: bytes.into(),
        });
        pictures.truncate(MAX_KEPT);
    }
    Some(path)
}

/// Small and square like a cover, but nothing is cut off and small square icons are not upscaled.
pub fn add_icon(file: &[u8]) -> Option<String> {
    add_small(file, "-icon", false, |icon| icon)
}

/// Keeps the file as it is, so that animated ones move.
pub fn add_moving_picture(file: &[u8]) -> Option<String> {
    if file.len() > MAX_FILE_BYTES {
        return None;
    }
    let format = image::guess_format(file).ok()?;
    let end = format.extensions_str().first()?;
    let mut hasher = DefaultHasher::new();
    hasher.write(file);
    let path = format!("{PATH_PREFIX}{:016x}-whole.{end}", hasher.finish());
    if picture(&path).is_none() {
        let reader = ImageReader::with_format(Cursor::new(file), format);
        let (width, height) = reader.into_dimensions().ok()?;
        if width == 0 || height == 0 || width.max(height) > MAX_SOURCE_SIDE {
            return None;
        }
        let mut pictures = PICTURES.lock();
        pictures.push_front(Picture {
            path: path.clone(),
            bytes: file.into(),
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

fn small_square_png(
    file: &[u8],
    upscale: bool,
    cut: impl FnOnce(DynamicImage) -> DynamicImage,
) -> Option<Vec<u8>> {
    if file.len() > MAX_FILE_BYTES {
        return None;
    }
    let mut reader = ImageReader::new(Cursor::new(file))
        .with_guessed_format()
        .ok()?;
    let format = reader.format();
    if !upscale && format == Some(ImageFormat::Png) {
        let dim_reader = ImageReader::with_format(Cursor::new(file), ImageFormat::Png);
        if let Ok((width, height)) = dim_reader.into_dimensions() {
            if width > 0 && width == height && width <= SIDE {
                return Some(file.to_vec());
            }
        }
    }
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_SIDE);
    limits.max_image_height = Some(MAX_SOURCE_SIDE);
    reader.limits(limits);
    let picture = cut(reader.decode().ok()?);
    let (width, height) = picture.dimensions();
    if width == 0 || height == 0 {
        return None;
    }
    let small = if !upscale && width == height && width <= SIDE {
        picture
    } else {
        picture.resize_to_fill(SIDE, SIDE, FilterType::Triangle)
    };
    let mut png = Vec::new();
    DynamicImage::ImageRgba8(small.into_rgba8())
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .ok()?;
    Some(png)
}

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
    fn moving_pictures_stay_whole() {
        let _list = LIST.lock();
        let wide = file(RgbaImage::from_pixel(20, 10, Rgba([1, 2, 3, 0])));
        let path = add_moving_picture(&wide).unwrap();
        assert!(path.ends_with(".png"));
        assert_eq!(picture(&path).as_deref(), Some(&wide[..]));
        assert_eq!(add_moving_picture(b"no picture"), None);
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
        let small = shown(&add_picture(&file(sheet.clone())).unwrap());
        assert!(small.pixels().all(|pixel| *pixel == cover));

        let icon = shown(&add_icon(&file(sheet)).unwrap());
        assert_eq!(icon.get_pixel(1, 1).0[3], 0, "icons stay whole");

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
        let one = |shade: usize| {
            let color = Rgba([shade as u8, (shade >> 8) as u8, 2, 255]);
            add_picture(&file(RgbaImage::from_pixel(10, 10, color))).unwrap()
        };
        let first = one(MAX_KEPT);
        for shade in 0..MAX_KEPT {
            one(shade);
        }
        assert!(picture(&first).is_none());
        assert_eq!(one(MAX_KEPT), first, "it can come back");
        assert!(PICTURES.lock().len() <= MAX_KEPT);
    }

    #[test]
    fn small_square_icons_are_not_upscaled() {
        let _list = LIST.lock();
        let raw_64 = file(RgbaImage::from_pixel(64, 64, Rgba([10, 20, 30, 255])));
        let path_64 = add_icon(&raw_64).unwrap();
        assert_eq!(shown(&path_64).dimensions(), (64, 64));
        assert_eq!(picture(&path_64).as_deref(), Some(&raw_64[..]));

        let raw_128 = file(RgbaImage::from_pixel(128, 128, Rgba([40, 50, 60, 255])));
        let path_128 = add_icon(&raw_128).unwrap();
        assert_eq!(shown(&path_128).dimensions(), (SIDE, SIDE));
    }
}

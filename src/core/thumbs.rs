//! Pictures for the alert history. Some cameras send full 4K snapshots even when asked for small
//! ones; a history of 200 of those needs gigabytes once decoded, so they are kept small.

/// Width of a stored history picture.
pub const THUMB_W: u32 = 320;

/// `bytes` (JPEG or PNG) as a JPEG at most `max_w` wide; None when it is not a picture.
pub fn shrink(bytes: &[u8], max_w: u32) -> Option<Vec<u8>> {
    let img = image::load_from_memory(bytes).ok()?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return None;
    }
    let img = if w > max_w { img.thumbnail_exact(max_w, (max_w as u64 * h as u64 / w as u64).max(1) as u32) } else { img };
    let mut out = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img.to_rgb8()).write_to(&mut out, image::ImageFormat::Jpeg).ok()?;
    Some(out.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| image::Rgb([(x % 256) as u8, (y % 256) as u8, 90]));
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Jpeg).unwrap();
        out.into_inner()
    }

    #[test]
    fn a_4k_snapshot_is_stored_small() {
        // the alert history froze (and could run out of memory) on 200 of these
        let small = shrink(&jpeg(3840, 2160), THUMB_W).unwrap();
        let img = image::load_from_memory(&small).unwrap();
        assert_eq!((img.width(), img.height()), (320, 180));
    }

    #[test]
    fn small_and_portrait_pictures_keep_their_shape() {
        let img = image::load_from_memory(&shrink(&jpeg(200, 300), THUMB_W).unwrap()).unwrap();
        assert_eq!((img.width(), img.height()), (200, 300));
        let img = image::load_from_memory(&shrink(&jpeg(1200, 1600), THUMB_W).unwrap()).unwrap();
        assert_eq!((img.width(), img.height()), (320, 426));
        assert!(shrink(b"<html>busy</html>", THUMB_W).is_none());
    }
}

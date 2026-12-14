//! Copied pictures between computers: the clipboard holds RGBA pixels, and they travel as PNG (as the Mac sends them).

use std::borrow::Cow;

/// Pictures larger than this many pixels aren't decoded (a 16K by 16K screenshot is about a billion bytes of RGBA).
const MAX_PIXELS: u64 = 64 * 1024 * 1024;

pub struct Rgba {
    pub width: usize,
    pub height: usize,
    pub bytes: Vec<u8>,
}

/// A cheap name for a picture, to tell a new copy from one already sent or set here.
pub fn fingerprint(width: usize, height: usize, bytes: &[u8]) -> String {
    format!("{width}x{height}:{}", dysklink::sha256_hex(bytes))
}

pub fn to_png(width: usize, height: usize, rgba: &[u8]) -> Option<Vec<u8>> {
    if width == 0 || height == 0 || rgba.len() != width * height * 4 {
        return None;
    }
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width as u32, height as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder.write_header().ok()?;
        writer.write_image_data(rgba).ok()?;
    }
    Some(out)
}

/// Any PNG (grey, palette, 16-bit, with or without alpha) as 8-bit RGBA.
pub fn from_png(data: &[u8]) -> Option<Rgba> {
    let mut decoder = png::Decoder::new_with_limits(
        std::io::Cursor::new(data),
        png::Limits {
            bytes: (MAX_PIXELS * 4) as usize,
        },
    );
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().ok()?;
    let (width, height) = (reader.info().width as usize, reader.info().height as usize);
    if width as u64 * height as u64 > MAX_PIXELS {
        return None;
    }
    let mut buffer = vec![0; reader.output_buffer_size()];
    let frame = reader.next_frame(&mut buffer).ok()?;
    buffer.truncate(frame.buffer_size());
    let bytes = match frame.color_type {
        png::ColorType::Rgba => buffer,
        png::ColorType::Rgb => buffer
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        png::ColorType::GrayscaleAlpha => buffer
            .as_chunks::<2>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[0], p[0], p[1]])
            .collect(),
        png::ColorType::Grayscale => buffer.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        png::ColorType::Indexed => return None,
    };
    (bytes.len() == width * height * 4).then_some(Rgba {
        width,
        height,
        bytes,
    })
}

impl Rgba {
    pub fn image_data(&self) -> arboard::ImageData<'_> {
        arboard::ImageData {
            width: self.width,
            height: self.height,
            bytes: Cow::Borrowed(&self.bytes),
        }
    }
}

/// Goes up on every change to the clipboard on Windows, so a picture is only read after a copy. None elsewhere.
#[cfg(windows)]
pub fn sequence() -> Option<u32> {
    #[link(name = "user32")]
    extern "system" {
        fn GetClipboardSequenceNumber() -> u32;
    }
    // SAFETY: takes nothing and only returns a number.
    Some(unsafe { GetClipboardSequenceNumber() })
}

#[cfg(not(windows))]
pub fn sequence() -> Option<u32> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pictures_go_through_png_and_back() {
        let (w, h) = (3, 2);
        let rgba: Vec<u8> = (0..(w * h * 4) as u8).collect();
        let png = to_png(w, h, &rgba).unwrap();
        let back = from_png(&png).unwrap();
        assert_eq!((back.width, back.height), (w, h));
        assert_eq!(back.bytes, rgba);
        assert!(to_png(w, h, &rgba[1..]).is_none());
        assert!(from_png(b"not a png").is_none());
        assert_ne!(fingerprint(w, h, &rgba), fingerprint(h, w, &rgba));

        // A grey PNG comes out as RGBA.
        let mut grey = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut grey, 2, 1);
            encoder.set_color(png::ColorType::Grayscale);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&[10, 200])
                .unwrap();
        }
        assert_eq!(
            from_png(&grey).unwrap().bytes,
            vec![10, 10, 10, 255, 200, 200, 200, 255]
        );
    }
}

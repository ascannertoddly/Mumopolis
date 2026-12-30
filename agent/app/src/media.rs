//! SEC-10: pictures are hostile until re-encoded. Every picture is decoded
//! here, with limits, and written out again, both before it is sent and before
//! the client is shown it. Nothing but pixels survives, so no camera position
//! or hidden data travels with a photo.

use std::io::Cursor;

use anyhow::{bail, ensure, Context};
use image::codecs::gif::{GifDecoder, GifEncoder, Repeat};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::imageops::FilterType;
use image::{
    AnimationDecoder, DynamicImage, Frame, ImageDecoder, ImageFormat, ImageReader, Limits,
};
use mumo_core::history::{PictureKind, MAX_PICTURE};

/// The largest side accepted before decoding.
const MAX_INPUT_SIDE: u32 = 8192;
/// Memory one decode may use.
const MAX_DECODE: u64 = 256 * 1024 * 1024;
const MAX_FRAMES: usize = 300;
/// Pixels in all frames of one animation together.
const MAX_ANIMATION_PIXELS: u64 = 48 * 1024 * 1024;

/// What a picture is for, which decides its size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Use {
    Message,
    Sticker,
    /// Square, small and still (CHT-12).
    Avatar,
}

pub struct Prepared {
    pub data: Vec<u8>,
    pub kind: PictureKind,
    pub width: u16,
    pub height: u16,
}

fn limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_INPUT_SIDE);
    limits.max_image_height = Some(MAX_INPUT_SIDE);
    limits.max_alloc = Some(MAX_DECODE);
    limits
}

fn finished(data: Vec<u8>, kind: PictureKind, width: u32, height: u32) -> anyhow::Result<Prepared> {
    ensure!(data.len() <= MAX_PICTURE, "that picture is too large");
    Ok(Prepared {
        data,
        kind,
        width: u16::try_from(width)?,
        height: u16::try_from(height)?,
    })
}

/// Decode a PNG, JPEG, GIF or WebP picture and write it out clean.
pub fn prepare(bytes: &[u8], purpose: Use) -> anyhow::Result<Prepared> {
    ensure!(bytes.len() <= MAX_PICTURE, "that picture is over 10 MB");
    let format = image::guess_format(bytes).context("that is not a picture")?;
    let side = match purpose {
        Use::Message => 2560,
        Use::Sticker => 320,
        Use::Avatar => 256,
    };
    if purpose != Use::Avatar {
        let moving = if purpose == Use::Sticker { 320 } else { 640 };
        match format {
            ImageFormat::Gif => {
                let mut decoder = GifDecoder::new(Cursor::new(bytes))?;
                decoder.set_limits(limits())?;
                if let Some(animation) = animation(decoder.into_frames(), moving)? {
                    return Ok(animation);
                }
            }
            // An animated PNG is told apart by what is inside it.
            ImageFormat::Png => {
                let decoder = PngDecoder::with_limits(Cursor::new(bytes), limits())?;
                if decoder.is_apng()? {
                    if let Some(animation) = animation(decoder.apng()?.into_frames(), moving)? {
                        return Ok(animation);
                    }
                }
            }
            ImageFormat::WebP => {
                let mut decoder = WebPDecoder::new(Cursor::new(bytes))?;
                if decoder.has_animation() {
                    decoder.set_limits(limits())?;
                    if let Some(animation) = animation(decoder.into_frames(), moving)? {
                        return Ok(animation);
                    }
                }
            }
            _ => {}
        }
    }
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP
    ) {
        bail!("only PNG, JPEG, GIF and WebP pictures can be used");
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(limits());
    let mut decoder = reader.into_decoder().context("the picture is damaged")?;
    let orientation = decoder.orientation()?;
    let mut picture = DynamicImage::from_decoder(decoder).context("the picture is damaged")?;
    picture.apply_orientation(orientation);
    if purpose == Use::Avatar {
        picture = picture.resize_to_fill(side, side, FilterType::Lanczos3);
    } else if picture.width() > side || picture.height() > side {
        picture = picture.resize(side, side, FilterType::Lanczos3);
    }
    let (width, height) = (picture.width(), picture.height());
    let mut data = Vec::new();
    if format == ImageFormat::Jpeg && purpose == Use::Message {
        let picture = DynamicImage::ImageRgb8(picture.to_rgb8());
        picture.write_with_encoder(JpegEncoder::new_with_quality(&mut data, 85))?;
        return finished(data, PictureKind::Jpeg, width, height);
    }
    DynamicImage::ImageRgba8(picture.to_rgba8())
        .write_to(&mut Cursor::new(&mut data), ImageFormat::Png)?;
    finished(data, PictureKind::Png, width, height)
}

/// Write an animation out as a GIF, no wider or taller than `side`. `None` if
/// there is only one frame.
fn animation(frames: image::Frames<'_>, side: u32) -> anyhow::Result<Option<Prepared>> {
    let mut kept: Vec<Frame> = Vec::new();
    let mut pixels = 0;
    let mut size = None;
    for frame in frames {
        let frame = frame.context("the animation is damaged")?;
        let delay = frame.delay();
        let picture = DynamicImage::ImageRgba8(frame.into_buffer());
        pixels += u64::from(picture.width()) * u64::from(picture.height());
        ensure!(
            kept.len() < MAX_FRAMES && pixels <= MAX_ANIMATION_PIXELS,
            "that animation is too long"
        );
        let picture = if picture.width() > side || picture.height() > side {
            picture.resize(side, side, FilterType::Triangle)
        } else {
            picture
        };
        size = Some((picture.width(), picture.height()));
        kept.push(Frame::from_parts(picture.into_rgba8(), 0, 0, delay));
    }
    let (Some((width, height)), true) = (size, kept.len() > 1) else {
        return Ok(None);
    };
    let mut data = Vec::new();
    {
        let mut encoder = GifEncoder::new_with_speed(&mut data, 10);
        encoder.set_repeat(Repeat::Infinite)?;
        encoder.encode_frames(kept)?;
    }
    finished(data, PictureKind::Gif, width, height).map(Some)
}

/// A received picture, written out again before the client sees it.
pub fn clean(bytes: &[u8], kind: PictureKind) -> anyhow::Result<Vec<u8>> {
    let purpose = Use::Message;
    let format = image::guess_format(bytes).context("that is not a picture")?;
    let expected = match kind {
        PictureKind::Png => ImageFormat::Png,
        PictureKind::Jpeg => ImageFormat::Jpeg,
        PictureKind::Gif => ImageFormat::Gif,
    };
    ensure!(format == expected, "the picture is not what it says it is");
    Ok(prepare(bytes, purpose)?.data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Delay, Rgba, RgbaImage};

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut data = Vec::new();
        DynamicImage::ImageRgba8(RgbaImage::from_pixel(
            width,
            height,
            Rgba([200, 30, 30, 255]),
        ))
        .write_to(&mut Cursor::new(&mut data), ImageFormat::Png)
        .unwrap();
        data
    }

    fn gif(frames: usize, side: u32) -> Vec<u8> {
        let mut data = Vec::new();
        {
            let mut encoder = GifEncoder::new(&mut data);
            for n in 0..frames {
                let shade = u8::try_from(n * 40 % 250).unwrap();
                let image = RgbaImage::from_pixel(side, side, Rgba([shade, 0, 0, 255]));
                let delay = Delay::from_numer_denom_ms(100, 1);
                encoder
                    .encode_frame(Frame::from_parts(image, 0, 0, delay))
                    .unwrap();
            }
        }
        data
    }

    #[test]
    fn sec10_pictures_are_resized_and_written_again() {
        let avatar = prepare(&png(1000, 500), Use::Avatar).unwrap();
        assert_eq!((avatar.width, avatar.height), (256, 256));
        let big = prepare(&png(4000, 1000), Use::Message).unwrap();
        assert_eq!((big.width, big.height), (2560, 640));
        assert_eq!(clean(&big.data, big.kind).unwrap().len(), big.data.len());
        assert!(clean(&big.data, PictureKind::Gif).is_err());
        // Extra bytes after the picture do not survive.
        let mut with_secret = png(4, 4);
        with_secret.extend(b"hidden here");
        let cleaned = prepare(&with_secret, Use::Message).unwrap().data;
        assert!(!cleaned.windows(11).any(|w| w == b"hidden here"));
    }

    #[test]
    fn cht19_animations_stay_animated_and_fit_their_use() {
        let sticker = prepare(&gif(4, 640), Use::Sticker).unwrap();
        assert!(sticker.kind == PictureKind::Gif);
        assert_eq!((sticker.width, sticker.height), (320, 320));
        let frames = GifDecoder::new(Cursor::new(&sticker.data))
            .unwrap()
            .into_frames()
            .count();
        assert_eq!(frames, 4);
        // An avatar is still.
        assert!(prepare(&gif(3, 64), Use::Avatar).unwrap().kind == PictureKind::Png);
    }

    fn apng(frames: u32, side: u32) -> Vec<u8> {
        let mut data = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut data, side, side);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder.set_animated(frames, 0).unwrap();
            encoder.set_frame_delay(1, 10).unwrap();
            let mut writer = encoder.write_header().unwrap();
            for n in 0..frames {
                let shade = u8::try_from(n * 70 % 250).unwrap();
                let pixel = [shade, 0, 0, 255];
                let image = pixel.repeat((side * side) as usize);
                writer.write_image_data(&image).unwrap();
            }
            writer.finish().unwrap();
        }
        data
    }

    #[test]
    fn cht19_animated_pngs_move_too() {
        for purpose in [Use::Message, Use::Sticker] {
            let made = prepare(&apng(3, 48), purpose).unwrap();
            assert!(made.kind == PictureKind::Gif);
            let frames = GifDecoder::new(Cursor::new(&made.data))
                .unwrap()
                .into_frames()
                .count();
            assert_eq!(frames, 3);
        }
        assert!(prepare(&apng(3, 48), Use::Avatar).unwrap().kind == PictureKind::Png);
        // A still PNG stays one.
        assert!(prepare(&png(48, 48), Use::Message).unwrap().kind == PictureKind::Png);
    }

    #[test]
    fn sec10_junk_and_bombs_are_refused() {
        assert!(prepare(b"<svg onload=alert(1)>", Use::Message).is_err());
        assert!(prepare(&png(10, 10)[..30], Use::Message).is_err());
        // A tiny file that claims to be enormous.
        let mut bomb = png(1, 1);
        bomb[16..20].copy_from_slice(&60_000u32.to_be_bytes());
        assert!(prepare(&bomb, Use::Message).is_err());
    }
}

use anyhow::Context;
use std::fmt;
use std::io::{Cursor, Read};
use std::path::Path;

pub const MAX_PAGE_BYTES: u64 = 32 * 1024 * 1024;
pub const MAX_METADATA_BYTES: u64 = 2 * 1024 * 1024;
pub const MAX_IMAGE_PIXELS: u64 = 64_000_000;
pub const MAX_IMAGE_DIMENSION: u32 = 65_535;
pub const MAX_DECODE_ALLOC_BYTES: u64 = 512 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImageDataError {
    FileTooLarge {
        limit_bytes: u64,
    },
    PixelsTooLarge {
        width: u32,
        height: u32,
        max_pixels: u64,
    },
    InvalidImage(String),
}

impl fmt::Display for ImageDataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::FileTooLarge { limit_bytes } => {
                if *limit_bytes >= 1024 * 1024 {
                    write!(f, "文件超过大小上限（{} MB）", limit_bytes / 1024 / 1024)
                } else {
                    write!(f, "文件超过大小上限（{limit_bytes} 字节）")
                }
            }
            Self::PixelsTooLarge {
                width,
                height,
                max_pixels,
            } => write!(
                f,
                "图片像素过大（{width}×{height}），请使用较小的图片（上限 {} 万像素）",
                max_pixels / 10_000
            ),
            Self::InvalidImage(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for ImageDataError {}

pub fn image_decode_limits() -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_IMAGE_DIMENSION);
    limits.max_image_height = Some(MAX_IMAGE_DIMENSION);
    limits.max_alloc = Some(MAX_DECODE_ALLOC_BYTES);
    limits
}

pub fn read_limited(reader: impl Read, declared_size: u64, limit: u64) -> anyhow::Result<Vec<u8>> {
    if declared_size > limit {
        return Err(anyhow::Error::new(ImageDataError::FileTooLarge {
            limit_bytes: limit,
        }));
    }
    let mut bytes = Vec::new();
    reader
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .context("读取文件失败")?;
    if bytes.len() as u64 > limit {
        return Err(anyhow::Error::new(ImageDataError::FileTooLarge {
            limit_bytes: limit,
        }));
    }
    Ok(bytes)
}

pub fn read_image(path: &Path) -> anyhow::Result<Vec<u8>> {
    let file = std::fs::File::open(path)?;
    let bytes = read_limited(&file, file.metadata()?.len(), MAX_PAGE_BYTES)?;
    validate_image(&bytes)?;
    Ok(bytes)
}

pub fn validate_image(bytes: &[u8]) -> anyhow::Result<()> {
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| anyhow::Error::new(ImageDataError::InvalidImage("无法识别图片内容".into())))?;
    let (width, height) = reader
        .into_dimensions()
        .map_err(|_| anyhow::Error::new(ImageDataError::InvalidImage("无法识别图片内容".into())))?;
    validate_dimensions(width, height)
}

fn validate_dimensions(width: u32, height: u32) -> anyhow::Result<()> {
    if width == 0 || height == 0 {
        return Err(anyhow::Error::new(ImageDataError::InvalidImage(
            "图片尺寸无效".into(),
        )));
    }
    if u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS {
        return Err(anyhow::Error::new(ImageDataError::PixelsTooLarge {
            width,
            height,
            max_pixels: MAX_IMAGE_PIXELS,
        }));
    }
    Ok(())
}

/// 在落盘前逐张解码，拒绝只有文件头、像素已损坏的页面。
pub(crate) fn verify_pixels(bytes: &[u8], format: image::ImageFormat) -> anyhow::Result<()> {
    use image::{AnimationDecoder, ImageDecoder, ImageFormat};
    match format {
        ImageFormat::Png => verify_png_pixels(bytes)?,
        ImageFormat::WebP => verify_webp_pixels(bytes)?,
        ImageFormat::Gif => {
            validate_image(bytes)?;
            let mut decoder = image::codecs::gif::GifDecoder::new(Cursor::new(bytes))?;
            decoder.set_limits(image_decode_limits())?;
            let mut frames = decoder.into_frames();
            frames.next().context("GIF 缺少图帧")??;
            for frame in frames {
                frame?;
            }
        }
        _ => {
            decode_image_limited(bytes)?;
        }
    }
    Ok(())
}

/// 逐帧复用原始像素缓冲，包含独立封面及 16 位 APNG。
fn verify_png_pixels(bytes: &[u8]) -> anyhow::Result<()> {
    let limits = png::Limits {
        bytes: usize::try_from(MAX_DECODE_ALLOC_BYTES)?,
    };
    let mut reader = png::Decoder::new_with_limits(Cursor::new(bytes), limits).read_info()?;
    let info = reader.info();
    validate_dimensions(info.width, info.height)?;
    image_decode_limits().check_dimensions(info.width, info.height)?;
    let frame_count = info.animation_control.map_or(1, |animation| {
        // 默认图像可独立于动画（首个 IDAT 之前没有 fcTL），也须验证。
        u64::from(animation.num_frames) + u64::from(info.frame_control.is_none())
    });
    let mut pixels = frame_buffer(reader.output_buffer_size())?;
    for _ in 0..frame_count {
        reader.next_frame(&mut pixels)?;
    }
    reader.finish()?;
    Ok(())
}

fn verify_webp_pixels(bytes: &[u8]) -> anyhow::Result<()> {
    let mut decoder = image_webp::WebPDecoder::new(Cursor::new(bytes))?;
    let (width, height) = decoder.dimensions();
    validate_dimensions(width, height)?;
    image_decode_limits().check_dimensions(width, height)?;
    let mut pixels = frame_buffer(decoder.output_buffer_size())?;
    if decoder.is_animated() {
        anyhow::ensure!(decoder.num_frames() > 0, "WebP 动画缺少图帧");
        for _ in 0..decoder.num_frames() {
            decoder.read_frame(&mut pixels)?;
        }
    } else {
        decoder.read_image(&mut pixels)?;
    }
    Ok(())
}

fn frame_buffer(size: Option<usize>) -> anyhow::Result<Vec<u8>> {
    let size = size.context("图像帧过大")?;
    image_decode_limits().reserve_usize(size)?;
    Ok(vec![0; size])
}

pub fn decode_image_limited(bytes: &[u8]) -> anyhow::Result<image::DynamicImage> {
    validate_image(bytes)?;
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| anyhow::Error::new(ImageDataError::InvalidImage("无法识别图片内容".into())))?;
    reader.limits(image_decode_limits());
    reader.decode().context("解码图片失败")
}

pub(crate) fn encode_thumbnail(image: &image::DynamicImage) -> anyhow::Result<Vec<u8>> {
    let mut output = Cursor::new(Vec::new());
    image
        .thumbnail(240, 320)
        .write_to(&mut output, image::ImageFormat::Jpeg)?;
    Ok(output.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_preview_is_a_bounded_jpeg_for_tall_and_wide_pages() {
        use image::GenericImageView;
        for (w, h) in [(720, 3600), (2048, 512)] {
            let page = image::DynamicImage::new_rgb8(w, h);
            let thumbnail = encode_thumbnail(&page).unwrap();
            assert_eq!(
                image::guess_format(&thumbnail).unwrap(),
                image::ImageFormat::Jpeg
            );
            let (width, height) = image::load_from_memory(&thumbnail).unwrap().dimensions();
            assert!(width <= 240 && height <= 320);
            assert_eq!(width * h, height * w);
        }
    }

    fn minimal_png_header(width: u32, height: u32) -> Vec<u8> {
        use image::ImageEncoder;
        fn crc32(bytes: &[u8]) -> u32 {
            let mut crc: u32 = 0xffff_ffff;
            for &b in bytes {
                crc ^= u32::from(b);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xedb8_8320 & mask);
                }
            }
            !crc
        }

        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(&[0, 0, 0], 1, 1, image::ExtendedColorType::Rgb8)
            .unwrap();
        png[16..20].copy_from_slice(&width.to_be_bytes());
        png[20..24].copy_from_slice(&height.to_be_bytes());
        let crc = crc32(&png[12..29]);
        png[29..33].copy_from_slice(&crc.to_be_bytes());
        png
    }

    #[test]
    fn actual_read_limit_is_enforced_even_when_declared_size_is_small() {
        let small_overrun = read_limited(&b"12345"[..], 1, 4).unwrap_err();
        assert_eq!(
            small_overrun.downcast_ref::<ImageDataError>(),
            Some(&ImageDataError::FileTooLarge { limit_bytes: 4 })
        );
        assert_eq!(read_limited(&b"1234"[..], 4, 4).unwrap(), b"1234");
        let declared_overrun = read_limited(&b"x"[..], u64::MAX, 4).unwrap_err();
        assert_eq!(
            declared_overrun.downcast_ref::<ImageDataError>(),
            Some(&ImageDataError::FileTooLarge { limit_bytes: 4 })
        );
    }

    #[test]
    fn pixel_limit_allows_64mp_and_rejects_larger_or_zero_dimensions() {
        assert_eq!(MAX_IMAGE_PIXELS, 64_000_000);
        // 8000 x 8000 = 64_000_000 (放宽后的精确上限)
        assert!(validate_image(&minimal_png_header(8000, 8000)).is_ok());
        // 长条漫 1000 x 60000 = 60_000_000 也应放行
        assert!(validate_image(&minimal_png_header(1000, 60_000)).is_ok());

        let err = validate_image(&minimal_png_header(8001, 8000)).unwrap_err();
        assert_eq!(
            err.downcast_ref::<ImageDataError>(),
            Some(&ImageDataError::PixelsTooLarge {
                width: 8001,
                height: 8000,
                max_pixels: MAX_IMAGE_PIXELS,
            })
        );

        let zero_dim = validate_image(&minimal_png_header(0, 800)).unwrap_err();
        assert!(matches!(
            zero_dim.downcast_ref::<ImageDataError>(),
            Some(ImageDataError::InvalidImage(_))
        ));

        let garbage = validate_image(b"not an image").unwrap_err();
        assert!(matches!(
            garbage.downcast_ref::<ImageDataError>(),
            Some(ImageDataError::InvalidImage(_))
        ));
    }
}

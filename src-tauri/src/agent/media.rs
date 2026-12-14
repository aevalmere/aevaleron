//! Pictures the agent keeps on disk: a screenshot saved as a file (to
//! attach somewhere with `file_upload`), and a recording's frames written
//! as an animated GIF (`gif_creator`).

use std::path::{Path, PathBuf};

use base64::Engine;

/// `Pictures\Aevaleron` in the person's profile, else the temp folder.
pub fn pictures_dir() -> PathBuf {
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let pictures = home.map(|h| h.join("Pictures")).filter(|p| p.is_dir());
    let base = pictures.unwrap_or_else(std::env::temp_dir);
    base.join("Aevaleron")
}

fn stamp() -> String {
    chrono::Local::now().format("%Y%m%d-%H%M%S-%3f").to_string()
}

/// `data:image/png;base64,...` as its type and bytes.
fn bytes_of(data_url: &str) -> Option<(String, Vec<u8>)> {
    let rest = data_url.strip_prefix("data:")?;
    let (head, data) = rest.split_once(',')?;
    let mime = head.strip_suffix(";base64")?.to_string();
    let engine = base64::engine::general_purpose::STANDARD;
    let bytes = engine.decode(data.trim().as_bytes()).ok()?;
    Some((mime, bytes))
}

/// Writes a screenshot's data URL into `dir` and returns the file.
pub fn save_image(data_url: &str, dir: &Path) -> Result<PathBuf, String> {
    let (mime, bytes) = bytes_of(data_url).ok_or("the image could not be read")?;
    let ext = match mime.as_str() {
        "image/png" => "png",
        "image/webp" => "webp",
        _ => "jpg",
    };
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("screenshot-{}.{ext}", stamp()));
    std::fs::write(&path, bytes).map_err(|e| e.to_string())?;
    Ok(path)
}

/// A file name for a recording: the one asked for, kept to plain
/// characters and ending in `.gif`, else `recording-<time>.gif`.
pub fn gif_name(wanted: &str) -> String {
    let plain = |c: &char| c.is_alphanumeric() || matches!(c, '-' | '_' | ' ' | '.');
    let stem = wanted.trim().trim_end_matches(".gif");
    let stem: String = stem.chars().filter(plain).take(80).collect();
    let stem = stem.trim_matches(['.', ' ']);
    if stem.is_empty() {
        format!("recording-{}.gif", stamp())
    } else {
        format!("{stem}.gif")
    }
}

struct Pixels {
    width: u16,
    height: u16,
    rgba: Vec<u8>,
}

fn rgba_from(width: usize, height: usize, data: &[u8], step: usize) -> Option<Pixels> {
    let fits = width > 0 && height > 0 && width <= 0xffff && height <= 0xffff;
    if !fits || data.len() < width * height * step {
        return None;
    }
    let mut rgba = Vec::with_capacity(width * height * 4);
    for px in data.chunks_exact(step).take(width * height) {
        match step {
            1 => rgba.extend_from_slice(&[px[0], px[0], px[0], 255]),
            3 => rgba.extend_from_slice(&[px[0], px[1], px[2], 255]),
            _ => rgba.extend_from_slice(&[px[0], px[1], px[2], 255]),
        }
    }
    Some(Pixels {
        width: width as u16,
        height: height as u16,
        rgba,
    })
}

fn decode(data_url: &str) -> Option<Pixels> {
    let (mime, bytes) = bytes_of(data_url)?;
    if mime == "image/png" {
        let mut reader = png::Decoder::new(std::io::Cursor::new(bytes))
            .read_info()
            .ok()?;
        let mut buf = vec![0; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buf).ok()?;
        if info.bit_depth != png::BitDepth::Eight {
            return None;
        }
        let step = match info.color_type {
            png::ColorType::Rgb => 3,
            png::ColorType::Rgba => 4,
            png::ColorType::Grayscale => 1,
            _ => return None,
        };
        let (w, h) = (info.width as usize, info.height as usize);
        return rgba_from(w, h, &buf[..info.buffer_size()], step);
    }
    let mut dec = jpeg_decoder::Decoder::new(&bytes[..]);
    let data = dec.decode().ok()?;
    let info = dec.info()?;
    let step = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => 3,
        jpeg_decoder::PixelFormat::L8 => 1,
        _ => return None,
    };
    rgba_from(info.width as usize, info.height as usize, &data, step)
}

/// Writes the frames (screenshot data URLs) as one looping GIF, each shown
/// for `delay_cs` hundredths of a second. Frames that cannot be read, or
/// are not the size of the first one, are left out. Returns how many went
/// in.
pub fn write_gif(frames: &[String], path: &Path, delay_cs: u16) -> Result<usize, String> {
    let mut decoded = frames.iter().filter_map(|f| decode(f));
    let first = decoded.next().ok_or("no frame could be read")?;
    let (width, height) = (first.width, first.height);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let file = std::fs::File::create(path).map_err(|e| e.to_string())?;
    let out = std::io::BufWriter::new(file);
    let mut enc = gif::Encoder::new(out, width, height, &[]).map_err(|e| e.to_string())?;
    enc.set_repeat(gif::Repeat::Infinite)
        .map_err(|e| e.to_string())?;
    let mut written = 0;
    let same = |p: &Pixels| p.width == width && p.height == height;
    for mut px in std::iter::once(first).chain(decoded.filter(same)) {
        let mut frame = gif::Frame::from_rgba_speed(width, height, &mut px.rgba, 10);
        frame.delay = delay_cs;
        enc.write_frame(&frame).map_err(|e| e.to_string())?;
        written += 1;
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png_url(width: u32, height: u32, rgb: [u8; 3]) -> String {
        let mut bytes = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut bytes, width, height);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            let data: Vec<u8> = (0..width * height).flat_map(|_| rgb).collect();
            w.write_image_data(&data).unwrap();
        }
        let b64 = base64::engine::general_purpose::STANDARD.encode(bytes);
        format!("data:image/png;base64,{b64}")
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir()
            .join("aevaleron-media-tests")
            .join(format!("{name}-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_screenshot_is_saved_as_a_file() {
        let d = dir("save");
        let path = save_image(&png_url(4, 3, [9, 9, 9]), &d).unwrap();
        assert_eq!(path.extension().unwrap(), "png");
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[1..4], b"PNG");
        assert!(save_image("https://example.com/a.png", &d).is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn frames_become_one_gif() {
        let d = dir("gif");
        let frames = vec![
            png_url(8, 6, [255, 0, 0]),
            "data:image/png;base64,AAAA".to_string(),
            png_url(8, 6, [0, 255, 0]),
            // Another size: left out.
            png_url(4, 4, [0, 0, 255]),
        ];
        let path = d.join("clip.gif");
        assert_eq!(write_gif(&frames, &path, 80), Ok(2));
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(&bytes[..6], b"GIF89a");
        assert_eq!(u16::from_le_bytes([bytes[6], bytes[7]]), 8);
        assert!(write_gif(&[], &path, 80).is_err());
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn gif_names_are_kept_plain() {
        assert_eq!(gif_name("demo run.gif"), "demo run.gif");
        assert_eq!(gif_name(r"..\..\evil"), "evil.gif");
        assert!(gif_name("  ").starts_with("recording-"));
        assert!(gif_name("///").ends_with(".gif"));
    }
}

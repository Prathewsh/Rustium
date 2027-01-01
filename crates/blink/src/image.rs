use crate::css::Color;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedImage {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Color>,
}

pub fn decode(bytes: &[u8]) -> Result<DecodedImage, String> {
    if is_svg(bytes) {
        return decode_svg(bytes);
    }

    let img = image::load_from_memory(bytes)
        .map_err(|e| format!("image decode failed: {e}"))?
        .to_rgba8();
    let (w, h) = img.dimensions();
    let pixels = img
        .pixels()
        .map(|p| Color {
            r: p[0],
            g: p[1],
            b: p[2],
            a: p[3],
        })
        .collect();
    Ok(DecodedImage {
        width: w as usize,
        height: h as usize,
        pixels,
    })
}

pub fn decode_favicon(bytes: &[u8], size: usize) -> Result<DecodedImage, String> {
    if is_svg(bytes) {
        return rasterize_svg(bytes, Some(size as f32));
    }
    decode(bytes)
}

fn is_svg(bytes: &[u8]) -> bool {
    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let trimmed = bytes.trim_ascii_start();
    trimmed.starts_with(b"<svg") || trimmed.starts_with(b"<?xml") || trimmed.starts_with(b"<!DOCTYPE svg")
}

pub fn decode_svg(bytes: &[u8]) -> Result<DecodedImage, String> {
    rasterize_svg(bytes, None)
}

fn rasterize_svg(bytes: &[u8], target: Option<f32>) -> Result<DecodedImage, String> {
    let opt = resvg::usvg::Options::default();
    let resolvers = resvg::usvg::Resolvers::default();
    let tree = resvg::usvg::Tree::from_data(bytes, &opt, &resolvers)
        .map_err(|e| format!("svg parse failed: {e}"))?;
    let size = tree.size();
    let scale = target.map_or(1.0, |target| target / size.width().max(size.height()));
    let width = (size.width() * scale).round().max(1.0) as u32;
    let height = (size.height() * scale).round().max(1.0) as u32;
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| "invalid svg dimensions".to_string())?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    let pixels = pixmap
        .pixels()
        .iter()
        .map(|p| p.demultiply())
        .map(|p| Color {
            r: p.red(),
            g: p.green(),
            b: p.blue(),
            a: p.alpha(),
        })
        .collect();
    Ok(DecodedImage {
        width: width as usize,
        height: height as usize,
        pixels,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_svg_rect() {
        let svg = br##"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4" fill="#ff0000"/></svg>"##;
        let img = decode(svg).unwrap();
        assert_eq!(img.width, 4);
        assert_eq!(img.height, 4);
        assert_eq!(img.pixels[0].r, 255);
        assert_eq!(img.pixels[0].g, 0);
        assert_eq!(img.pixels[0].b, 0);
    }
}

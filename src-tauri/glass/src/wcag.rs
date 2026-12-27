//! WCAG 2 contrast, for the bounds text needs and for the tests.

/// One sRGB channel (0..255) as linear light.
pub fn linear(c: f32) -> f32 {
    let c = (c / 255.0).clamp(0.0, 1.0);
    if c <= 0.040_45 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Relative luminance of an sRGB colour.
pub fn luminance(rgb: [f32; 3]) -> f32 {
    0.2126 * linear(rgb[0]) + 0.7152 * linear(rgb[1]) + 0.0722 * linear(rgb[2])
}

/// The contrast ratio between two sRGB colours, 1..21.
pub fn ratio(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    let (hi, lo) = if la > lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

pub fn rgb(c: [u8; 3]) -> [f32; 3] {
    [f32::from(c[0]), f32::from(c[1]), f32::from(c[2])]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn black_on_white_is_twenty_one() {
        let r = ratio([0.0; 3], [255.0; 3]);
        assert!((r - 21.0).abs() < 0.01, "{r}");
    }

    #[test]
    fn the_theme_colours_read_on_paper() {
        let paper = rgb(crate::PAPER);
        let c = crate::Tone::Light.colours();
        assert!(ratio(rgb(c.ink), paper) > 10.0);
        assert!(ratio(rgb(c.label_3), paper) > 4.5);
    }
}

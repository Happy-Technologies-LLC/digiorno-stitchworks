use serde::{Deserialize, Serialize};
use std::fmt;

/// An sRGB color triplet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Rgb {
    pub r: u8,
    pub g: u8,
    pub b: u8,
}

impl Rgb {
    /// Construct an RGB color from byte channels.
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Return the color channels as a `[r, g, b]` array.
    pub const fn to_array(self) -> [u8; 3] {
        [self.r, self.g, self.b]
    }

    /// Format the color as lowercase `#rrggbb`.
    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }

    /// Parse `#rrggbb`, `#rgb`, `#rrggbbaa`, `rgb(r, g, b)`, or an SHV color name.
    pub fn parse(value: &str) -> Option<Self> {
        let trimmed = value.trim();
        if trimmed.is_empty() {
            return None;
        }

        if let Some(rgb) = parse_rgb_function(trimmed) {
            return Some(rgb);
        }

        if let Some(rgb) = parse_hex_color(trimmed) {
            return Some(rgb);
        }

        shv_color_by_name(trimmed).map(|color| color.rgb)
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

/// An entry in the Husqvarna/Viking SHV built-in thread color table.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ShvColor {
    pub index: u8,
    pub name: &'static str,
    pub rgb: Rgb,
}

impl ShvColor {
    /// Return true when this entry is an achromatic neutral (black, grays, white).
    pub const fn is_neutral(self) -> bool {
        matches!(self.index, 0 | 6 | 12 | 22 | 38)
    }
}

/// Default SHV Black entry (index 0).
pub const SHV_BLACK: ShvColor = ShvColor {
    index: 0,
    name: "Black",
    rgb: Rgb::new(0, 0, 0),
};

/// Verified 29-color Husqvarna/Viking SHV palette indices and reference RGBs.
pub const SHV_PALETTE: [ShvColor; 29] = [
    ShvColor {
        index: 0,
        name: "Black",
        rgb: Rgb::new(0, 0, 0),
    },
    ShvColor {
        index: 1,
        name: "Blue",
        rgb: Rgb::new(0, 0, 231),
    },
    ShvColor {
        index: 2,
        name: "Green",
        rgb: Rgb::new(0, 175, 65),
    },
    ShvColor {
        index: 3,
        name: "Red",
        rgb: Rgb::new(235, 0, 0),
    },
    ShvColor {
        index: 4,
        name: "Purple",
        rgb: Rgb::new(140, 0, 165),
    },
    ShvColor {
        index: 5,
        name: "Yellow",
        rgb: Rgb::new(255, 240, 0),
    },
    ShvColor {
        index: 6,
        name: "Gray",
        rgb: Rgb::new(128, 128, 128),
    },
    ShvColor {
        index: 7,
        name: "Light Blue",
        rgb: Rgb::new(70, 185, 255),
    },
    ShvColor {
        index: 8,
        name: "Light Green",
        rgb: Rgb::new(80, 235, 80),
    },
    ShvColor {
        index: 9,
        name: "Orange",
        rgb: Rgb::new(255, 130, 0),
    },
    ShvColor {
        index: 10,
        name: "Pink",
        rgb: Rgb::new(255, 145, 180),
    },
    ShvColor {
        index: 11,
        name: "Brown",
        rgb: Rgb::new(140, 75, 25),
    },
    ShvColor {
        index: 12,
        name: "White",
        rgb: Rgb::new(255, 255, 255),
    },
    ShvColor {
        index: 19,
        name: "Light Red",
        rgb: Rgb::new(255, 105, 105),
    },
    ShvColor {
        index: 20,
        name: "Light Purple",
        rgb: Rgb::new(215, 125, 240),
    },
    ShvColor {
        index: 21,
        name: "Light Yellow",
        rgb: Rgb::new(255, 255, 155),
    },
    ShvColor {
        index: 22,
        name: "Light Gray",
        rgb: Rgb::new(200, 200, 200),
    },
    ShvColor {
        index: 25,
        name: "Light Orange",
        rgb: Rgb::new(255, 175, 95),
    },
    ShvColor {
        index: 26,
        name: "Light Pink",
        rgb: Rgb::new(255, 205, 220),
    },
    ShvColor {
        index: 27,
        name: "Light Brown",
        rgb: Rgb::new(195, 150, 105),
    },
    ShvColor {
        index: 33,
        name: "Dark Blue",
        rgb: Rgb::new(0, 0, 130),
    },
    ShvColor {
        index: 34,
        name: "Dark Green",
        rgb: Rgb::new(0, 115, 0),
    },
    ShvColor {
        index: 35,
        name: "Dark Red",
        rgb: Rgb::new(140, 0, 0),
    },
    ShvColor {
        index: 36,
        name: "Dark Purple",
        rgb: Rgb::new(85, 0, 95),
    },
    ShvColor {
        index: 37,
        name: "Dark Yellow",
        rgb: Rgb::new(195, 175, 0),
    },
    ShvColor {
        index: 38,
        name: "Dark Gray",
        rgb: Rgb::new(72, 72, 72),
    },
    ShvColor {
        index: 41,
        name: "Dark Orange",
        rgb: Rgb::new(195, 75, 0),
    },
    ShvColor {
        index: 42,
        name: "Dark Pink",
        rgb: Rgb::new(225, 55, 145),
    },
    ShvColor {
        index: 43,
        name: "Dark Brown",
        rgb: Rgb::new(82, 45, 10),
    },
];

/// Look up an SHV palette entry by its raw color index byte.
pub fn shv_color_by_index(index: u8) -> Option<ShvColor> {
    SHV_PALETTE
        .iter()
        .copied()
        .find(|entry| entry.index == index)
}

/// Look up an SHV palette entry by name (case-insensitive, `"grey"` -> `"gray"`).
pub fn shv_color_by_name(name: &str) -> Option<ShvColor> {
    let normalized = normalize_color_name(name);
    if normalized.is_empty() {
        return None;
    }
    SHV_PALETTE
        .iter()
        .copied()
        .find(|entry| normalize_color_name(entry.name) == normalized)
}

/// Select the perceptually closest SHV palette color in Oklab space.
pub fn nearest_shv_color(rgb: Rgb) -> ShvColor {
    let (l, a, b) = rgb_to_oklab(rgb);
    let is_neutral = is_neutral_oklab(l, a, b);

    SHV_PALETTE
        .iter()
        .copied()
        .filter(|entry| entry.is_neutral() == is_neutral)
        .min_by(|lhs, rhs| {
            let dl = oklab_distance(l, a, b, lhs.rgb);
            let dr = oklab_distance(l, a, b, rhs.rgb);
            dl.total_cmp(&dr)
        })
        .unwrap_or(SHV_BLACK)
}

pub(crate) fn is_neutral_oklab(l: f64, a: f64, b: f64) -> bool {
    let c = a.hypot(b);
    c < 0.032 || (l < 0.20 && c < 0.09) || (l > 0.96 && c < 0.045)
}

fn parse_rgb_function(value: &str) -> Option<Rgb> {
    if value.len() < 5 || !value[..3].eq_ignore_ascii_case("rgb") {
        return None;
    }
    let rest = value[3..].trim_start();
    let inner = rest.strip_prefix('(')?.strip_suffix(')')?;
    let mut parts = inner.split(',').map(|part| part.trim());
    let r = parts.next()?.parse::<u8>().ok()?;
    let g = parts.next()?.parse::<u8>().ok()?;
    let b = parts.next()?.parse::<u8>().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(Rgb::new(r, g, b))
}

fn parse_hex_color(value: &str) -> Option<Rgb> {
    let hex = value.strip_prefix('#').unwrap_or(value);
    match hex.len() {
        3 => {
            let r = u8::from_str_radix(&hex[0..1], 16).ok()? * 17;
            let g = u8::from_str_radix(&hex[1..2], 16).ok()? * 17;
            let b = u8::from_str_radix(&hex[2..3], 16).ok()? * 17;
            Some(Rgb::new(r, g, b))
        }
        6 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            Some(Rgb::new(r, g, b))
        }
        8 => {
            let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
            let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
            let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
            let _a = u8::from_str_radix(&hex[6..8], 16).ok()?;
            Some(Rgb::new(r, g, b))
        }
        _ => None,
    }
}

fn normalize_color_name(name: &str) -> String {
    let spaced: String = name
        .chars()
        .map(|ch| match ch {
            '-' | '_' => ' ',
            other => other.to_ascii_lowercase(),
        })
        .collect();
    let collapsed = spaced.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.replace("grey", "gray")
}

fn srgb_to_linear(channel: u8) -> f64 {
    let c = channel as f64 / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

pub(crate) fn rgb_to_oklab(rgb: Rgb) -> (f64, f64, f64) {
    let r = srgb_to_linear(rgb.r);
    let g = srgb_to_linear(rgb.g);
    let b = srgb_to_linear(rgb.b);

    let l = 0.4122214708 * r + 0.5363325363 * g + 0.0514459929 * b;
    let m = 0.2119034982 * r + 0.6806995451 * g + 0.1073969566 * b;
    let s = 0.0883024619 * r + 0.2817188376 * g + 0.6299787005 * b;

    let l_ = l.cbrt();
    let m_ = m.cbrt();
    let s_ = s.cbrt();

    (
        0.2104542553 * l_ + 0.7936177850 * m_ - 0.0040720468 * s_,
        1.9779984951 * l_ - 2.4285922050 * m_ + 0.4505937099 * s_,
        0.0259040371 * l_ + 0.7827717662 * m_ - 0.8086757660 * s_,
    )
}

fn oklab_distance(l: f64, a: f64, b: f64, candidate: Rgb) -> f64 {
    let (lb, ab, bb) = rgb_to_oklab(candidate);
    (l - lb).powi(2) + 2.5 * ((a - ab).powi(2) + (b - bb).powi(2))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_rgb_and_names() {
        assert_eq!(Rgb::parse("#ffffff"), Some(Rgb::new(255, 255, 255)));
        assert_eq!(Rgb::parse("  0E5FBB "), Some(Rgb::new(14, 95, 187)));
        assert_eq!(Rgb::parse("#f80"), Some(Rgb::new(255, 136, 0)));
        assert_eq!(Rgb::parse("#904f1dff"), Some(Rgb::new(144, 79, 29)));
        assert_eq!(Rgb::parse("rgb(27, 236, 35)"), Some(Rgb::new(27, 236, 35)));
        assert_eq!(
            Rgb::parse("RGB ( 14 , 95 , 187 )"),
            Some(Rgb::new(14, 95, 187))
        );
        assert_eq!(Rgb::parse("Light Grey"), Some(Rgb::new(200, 200, 200)));
        assert_eq!(Rgb::parse("not-a-color"), None);
        assert_eq!(Rgb::parse("#123456zz"), None);
        assert_eq!(Rgb::parse("rgb(256, 0, 0)"), None);
    }

    #[test]
    fn palette_entries_self_match() {
        for entry in SHV_PALETTE {
            assert_eq!(
                nearest_shv_color(entry.rgb),
                entry,
                "palette entry {} ({}) did not self-match",
                entry.name,
                entry.index
            );
        }
    }

    #[test]
    fn looks_up_by_index_and_normalized_name() {
        assert_eq!(shv_color_by_index(0).map(|c| c.name), Some("Black"));
        assert_eq!(shv_color_by_index(43).map(|c| c.name), Some("Dark Brown"));
        assert_eq!(shv_color_by_index(13), None);

        assert_eq!(shv_color_by_name("dark-grey").map(|c| c.index), Some(38));
        assert_eq!(shv_color_by_name("  LIGHT_BLUE ").map(|c| c.index), Some(7));
        assert_eq!(shv_color_by_name("Grey").map(|c| c.name), Some("Gray"));
        assert_eq!(shv_color_by_name("unknown"), None);
    }

    #[test]
    fn matches_real_design_svg_colors() {
        let cases = [
            ("#ffffff", 12, "White"),
            ("#000000", 0, "Black"),
            ("#878787", 6, "Gray"),
            ("#9d9d9d", 6, "Gray"),
            ("#904f1d", 11, "Brown"),
            ("#df5bd7", 20, "Light Purple"),
            ("#0e5fbb", 1, "Blue"),
            ("#30ae30", 2, "Green"),
            ("#1bec23", 8, "Light Green"),
            ("#f28f00", 9, "Orange"),
            ("#003ef2", 1, "Blue"),
            ("#f20000", 3, "Red"),
            ("#ec1515", 3, "Red"),
            ("#5db4cd", 7, "Light Blue"),
        ];

        for (hex, expected_index, expected_name) in cases {
            let rgb = Rgb::parse(hex).unwrap();
            let matched = nearest_shv_color(rgb);
            assert_eq!(matched.index, expected_index, "for {hex}");
            assert_eq!(matched.name, expected_name, "for {hex}");
        }
    }

    #[test]
    fn matches_edge_colors_sensibly() {
        let cases = [
            ("#00ffff", "Light Blue"),
            ("#d2b48c", "Light Brown"),
            ("#4a2500", "Dark Brown"),
            ("#dc143c", "Red"),
            ("#800000", "Dark Red"),
            ("#000080", "Dark Blue"),
            ("#228b22", "Dark Green"),
            ("#001a00", "Black"),
            ("#333333", "Dark Gray"),
            ("#cccccc", "Light Gray"),
            ("#f5f5f5", "White"),
        ];

        for (hex, expected_name) in cases {
            let rgb = Rgb::parse(hex).unwrap();
            let matched = nearest_shv_color(rgb);
            assert_eq!(matched.name, expected_name, "for {hex}");
        }
    }
}

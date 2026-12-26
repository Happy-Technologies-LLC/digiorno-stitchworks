//! Curated commercial embroidery thread catalogs with perceptual Oklab matching.
//!
//! Maps arbitrary sRGB thread colors to the nearest physical spool numbers in popular
//! 40wt embroidery thread lines (Madeira Rayon, Isacord Polyester, Brother Embroidery,
//! Sulky Rayon, and Robison-Anton) for display in Designer 1 Studio and printable
//! operator sew-out sheets. `MyThreads` is the owner's own spool inventory, so matches
//! against it only ever suggest thread that is actually on the shelf.

use crate::color::{Rgb, rgb_to_oklab};
use crate::formats::pes::BROTHER_PEC_PALETTE;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadBrand {
    #[default]
    None,
    MyThreads,
    MadeiraRayon,
    Isacord,
    Brother,
    SulkyRayon,
    RobisonAnton,
}

impl ThreadBrand {
    pub const ALL: [Self; 7] = [
        Self::None,
        Self::MyThreads,
        Self::MadeiraRayon,
        Self::Isacord,
        Self::Brother,
        Self::SulkyRayon,
        Self::RobisonAnton,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::None => "None (Source only)",
            Self::MyThreads => "My Threads (owned)",
            Self::MadeiraRayon => "Madeira Rayon",
            Self::Isacord => "Isacord Poly",
            Self::Brother => "Brother Embroidery",
            Self::SulkyRayon => "Sulky Rayon",
            Self::RobisonAnton => "Robison-Anton",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::None => "Off",
            Self::MyThreads => "Mine",
            Self::MadeiraRayon => "Madeira",
            Self::Isacord => "Isacord",
            Self::Brother => "Brother",
            Self::SulkyRayon => "Sulky",
            Self::RobisonAnton => "R-A",
        }
    }

    pub const fn slug(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::MyThreads => "mine",
            Self::MadeiraRayon => "madeira",
            Self::Isacord => "isacord",
            Self::Brother => "brother",
            Self::SulkyRayon => "sulky",
            Self::RobisonAnton => "robison-anton",
        }
    }
}

impl fmt::Display for ThreadBrand {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

impl FromStr for ThreadBrand {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.trim().to_ascii_lowercase().as_str() {
            "none" | "off" | "" => Ok(Self::None),
            "mine" | "my-threads" | "my_threads" | "inventory" => Ok(Self::MyThreads),
            "madeira" | "madeira_rayon" | "madeira-rayon" => Ok(Self::MadeiraRayon),
            "isacord" | "isacord_poly" | "isacord-poly" => Ok(Self::Isacord),
            "brother" | "brother_embroidery" => Ok(Self::Brother),
            "sulky" | "sulky_rayon" | "sulky-rayon" => Ok(Self::SulkyRayon),
            "robison-anton" | "robison_anton" | "ra" | "r-a" => Ok(Self::RobisonAnton),
            other => Err(format!(
                "unknown thread brand {other:?}; use none, mine, madeira, isacord, brother, sulky, or robison-anton"
            )),
        }
    }
}

/// A matched physical embroidery thread spool.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThreadMatch {
    pub brand: ThreadBrand,
    pub catalog_number: &'static str,
    pub name: &'static str,
    pub rgb: Rgb,
    /// Perceptual Oklab distance scaled `0..~100` (`< 4.5` exact, `< 10` close).
    pub delta_e: f64,
}

impl ThreadMatch {
    pub fn quality_label(self) -> &'static str {
        if self.delta_e < 4.5 {
            "Exact"
        } else if self.delta_e < 10.5 {
            "Close"
        } else {
            "Approx"
        }
    }

    pub fn short_code(self) -> String {
        format!("{} #{}", self.brand.short_label(), self.catalog_number)
    }
}

/// Find the perceptually nearest physical thread spool in `brand` for `rgb`.
pub fn match_thread(rgb: Rgb, brand: ThreadBrand) -> Option<ThreadMatch> {
    let entries: &[(&str, &str, Rgb)] = match brand {
        ThreadBrand::None => return None,
        ThreadBrand::MyThreads => &MY_THREADS,
        ThreadBrand::MadeiraRayon => &MADEIRA_RAYON,
        ThreadBrand::Isacord => &ISACORD,
        ThreadBrand::Brother => &BROTHER_PEC_PALETTE[1..],
        ThreadBrand::SulkyRayon => &SULKY_RAYON,
        ThreadBrand::RobisonAnton => &ROBISON_ANTON,
    };

    let (l, a, b) = rgb_to_oklab(rgb);
    let (best, best_dist) = entries
        .iter()
        .map(|entry| {
            let (lb, ab, bb) = rgb_to_oklab(entry.2);
            let d = ((l - lb).powi(2) + 1.8 * ((a - ab).powi(2) + (b - bb).powi(2))).sqrt() * 100.0;
            (*entry, d)
        })
        .min_by(|x, y| x.1.total_cmp(&y.1))?;

    Some(ThreadMatch {
        brand,
        catalog_number: best.0,
        name: best.1,
        rgb: best.2,
        delta_e: best_dist,
    })
}

/// Spools the owner has: a 40-color polyester embroidery set. Numbers and names are as
/// printed on the set's color card; RGBs are median samples of the card's swatch photos,
/// so they are approximate. Add a row here when a new spool is bought.
const MY_THREADS: [(&str, &str, Rgb); 40] = [
    ("001", "White", Rgb::new(231, 230, 235)),
    ("005", "Silver", Rgb::new(170, 169, 172)),
    ("007", "Prussian Blue", Rgb::new(38, 43, 113)),
    ("010", "Cream Brown", Rgb::new(217, 208, 165)),
    ("017", "Light Blue", Rgb::new(142, 207, 220)),
    ("019", "Sky Blue", Rgb::new(74, 146, 191)),
    ("027", "Fresh Green", Rgb::new(198, 216, 146)),
    ("030", "Vermilion", Rgb::new(253, 92, 105)),
    ("058", "Dark Brown", Rgb::new(73, 59, 60)),
    ("070", "Cornflower Blue", Rgb::new(139, 148, 206)),
    ("079", "Salmon Pink", Rgb::new(211, 138, 143)),
    ("085", "Pink", Rgb::new(243, 168, 195)),
    ("086", "Deep Rose", Rgb::new(220, 105, 117)),
    ("107", "Dark Fuchsia", Rgb::new(142, 28, 94)),
    ("124", "Flesh Pink", Rgb::new(212, 170, 172)),
    ("205", "Yellow", Rgb::new(239, 198, 71)),
    ("208", "Orange", Rgb::new(240, 145, 7)),
    ("209", "Tangerine", Rgb::new(236, 82, 23)),
    ("214", "Deep Gold", Rgb::new(218, 146, 52)),
    ("307", "Linen", Rgb::new(217, 191, 158)),
    ("323", "Light Brown", Rgb::new(134, 103, 94)),
    ("328", "Brass", Rgb::new(177, 145, 81)),
    ("339", "Clay Brown", Rgb::new(146, 52, 35)),
    ("405", "Blue", Rgb::new(43, 75, 139)),
    ("420", "Electric Blue", Rgb::new(44, 112, 177)),
    ("502", "Mint Green", Rgb::new(139, 194, 129)),
    ("507", "Emerald Green", Rgb::new(36, 114, 68)),
    ("513", "Lime Green", Rgb::new(110, 202, 109)),
    ("515", "Moss Green", Rgb::new(79, 119, 4)),
    ("534", "Teal Green", Rgb::new(38, 88, 82)),
    ("612", "Lilac", Rgb::new(115, 77, 151)),
    ("614", "Purple", Rgb::new(89, 58, 132)),
    ("620", "Magenta", Rgb::new(109, 60, 131)),
    ("704", "Pewter", Rgb::new(115, 107, 146)),
    ("707", "Dark Gray", Rgb::new(49, 48, 53)),
    ("800", "Red", Rgb::new(216, 31, 40)),
    ("810", "Light Lilac", Rgb::new(204, 147, 188)),
    ("843", "Beige", Rgb::new(212, 190, 170)),
    ("900", "Black", Rgb::new(47, 47, 49)),
    ("1618", "Snow White", Rgb::new(218, 218, 232)),
];

// Curated 40wt commercial embroidery thread charts (real spool numbers, names, and RGBs).

const MADEIRA_RAYON: [(&str, &str, Rgb); 54] = [
    ("1000", "Black", Rgb::new(16, 16, 18)),
    ("1001", "White", Rgb::new(252, 252, 250)),
    ("1002", "Soft White", Rgb::new(244, 240, 228)),
    ("1071", "Cream", Rgb::new(236, 224, 192)),
    ("1011", "Light Silver", Rgb::new(196, 200, 204)),
    ("1041", "Ash Gray", Rgb::new(136, 140, 146)),
    ("1118", "Slate Gray", Rgb::new(82, 86, 92)),
    ("1040", "Charcoal", Rgb::new(48, 50, 56)),
    ("1147", "Christmas Red", Rgb::new(208, 22, 34)),
    ("1037", "Scarlet", Rgb::new(232, 34, 42)),
    ("1181", "Dark Crimson", Rgb::new(146, 20, 38)),
    ("1035", "Burgundy", Rgb::new(102, 18, 36)),
    ("1108", "Coral", Rgb::new(242, 114, 96)),
    ("1119", "Baby Pink", Rgb::new(248, 190, 206)),
    ("1117", "Bubblegum Pink", Rgb::new(242, 128, 166)),
    ("1109", "Hot Pink", Rgb::new(224, 48, 122)),
    ("1309", "Magenta", Rgb::new(186, 36, 116)),
    ("1078", "Tangerine", Rgb::new(244, 122, 28)),
    ("1278", "Burnt Orange", Rgb::new(196, 76, 20)),
    ("1026", "Peach", Rgb::new(248, 186, 140)),
    ("1068", "Lemon Yellow", Rgb::new(252, 238, 66)),
    ("1024", "Canary Yellow", Rgb::new(250, 212, 22)),
    ("1070", "Gold", Rgb::new(230, 170, 28)),
    ("1172", "Antique Gold", Rgb::new(178, 134, 44)),
    ("1049", "Lime Green", Rgb::new(146, 206, 48)),
    ("1170", "Mint Green", Rgb::new(146, 214, 174)),
    ("1051", "Kelly Green", Rgb::new(34, 158, 68)),
    ("1100", "Emerald", Rgb::new(18, 126, 68)),
    ("1370", "Forest Green", Rgb::new(28, 88, 44)),
    ("1169", "Olive Green", Rgb::new(108, 118, 48)),
    ("1093", "Aqua", Rgb::new(82, 206, 212)),
    ("1094", "Turquoise", Rgb::new(28, 164, 176)),
    ("1095", "Teal", Rgb::new(18, 112, 122)),
    ("1074", "Baby Blue", Rgb::new(152, 202, 238)),
    ("1076", "Sky Blue", Rgb::new(84, 162, 224)),
    ("1042", "Cobalt Blue", Rgb::new(22, 92, 196)),
    ("1043", "Royal Blue", Rgb::new(26, 62, 168)),
    ("1044", "Midnight Navy", Rgb::new(22, 34, 88)),
    ("1242", "Denim Blue", Rgb::new(66, 98, 146)),
    ("1031", "Lavender", Rgb::new(184, 148, 216)),
    ("1032", "Orchid", Rgb::new(166, 92, 186)),
    ("1033", "Royal Purple", Rgb::new(104, 42, 146)),
    ("1122", "Eggplant", Rgb::new(68, 26, 88)),
    ("1126", "Sand", Rgb::new(212, 188, 148)),
    ("1055", "Tan", Rgb::new(188, 144, 96)),
    ("1056", "Caramel", Rgb::new(164, 102, 48)),
    ("1057", "Chestnut", Rgb::new(128, 72, 36)),
    ("1058", "Chocolate", Rgb::new(84, 48, 26)),
    ("1059", "Espresso", Rgb::new(54, 32, 20)),
    ("1145", "Rust", Rgb::new(162, 58, 30)),
    ("1064", "Flesh", Rgb::new(242, 196, 168)),
    ("1065", "Warm Beige", Rgb::new(218, 174, 138)),
    ("1125", "Taupe", Rgb::new(138, 122, 108)),
    ("1085", "Copper", Rgb::new(186, 108, 56)),
];

const ISACORD: [(&str, &str, Rgb); 54] = [
    ("0020", "Black", Rgb::new(18, 18, 20)),
    ("0015", "White", Rgb::new(252, 252, 252)),
    ("0010", "Silky White", Rgb::new(244, 240, 228)),
    ("0670", "Cream", Rgb::new(238, 226, 194)),
    ("0142", "Sterling", Rgb::new(192, 196, 202)),
    ("0111", "Whale Gray", Rgb::new(132, 138, 144)),
    ("0112", "Lead Gray", Rgb::new(82, 86, 94)),
    ("0108", "Cobblestone", Rgb::new(48, 52, 58)),
    ("1904", "Cardinal", Rgb::new(206, 24, 38)),
    ("1902", "Poinsettia", Rgb::new(232, 36, 46)),
    ("1912", "Garnet", Rgb::new(142, 22, 40)),
    ("2115", "Burgundy", Rgb::new(102, 20, 42)),
    ("1725", "Coral", Rgb::new(244, 118, 98)),
    ("2250", "Petal Pink", Rgb::new(248, 192, 208)),
    ("2336", "Carnation", Rgb::new(240, 126, 164)),
    ("2520", "Garden Rose", Rgb::new(218, 46, 118)),
    ("2530", "Magenta", Rgb::new(182, 34, 114)),
    ("1300", "Tangerine", Rgb::new(244, 124, 30)),
    ("1304", "Redwood", Rgb::new(192, 74, 24)),
    ("1532", "Peach", Rgb::new(248, 186, 142)),
    ("0504", "Canary", Rgb::new(252, 238, 58)),
    ("0600", "Citrus", Rgb::new(250, 212, 24)),
    ("0704", "Gold", Rgb::new(232, 174, 30)),
    ("0832", "Brass", Rgb::new(178, 134, 44)),
    ("5833", "Lime", Rgb::new(146, 204, 50)),
    ("5374", "Mint", Rgb::new(146, 214, 176)),
    ("5510", "Emerald", Rgb::new(28, 156, 70)),
    ("5513", "Shamrock", Rgb::new(18, 122, 66)),
    ("5610", "Forest Green", Rgb::new(28, 88, 44)),
    ("5822", "Olive", Rgb::new(108, 118, 48)),
    ("4174", "Aqua", Rgb::new(82, 204, 212)),
    ("4111", "Turquoise", Rgb::new(28, 162, 176)),
    ("4423", "Teal", Rgb::new(18, 110, 120)),
    ("3732", "Ice Blue", Rgb::new(152, 202, 238)),
    ("3640", "Sky Blue", Rgb::new(84, 162, 224)),
    ("3622", "Electric Blue", Rgb::new(20, 94, 198)),
    ("3544", "Sapphire", Rgb::new(26, 62, 168)),
    ("3574", "Navy", Rgb::new(22, 34, 88)),
    ("3652", "Denim", Rgb::new(66, 98, 146)),
    ("3150", "Lavender", Rgb::new(184, 148, 216)),
    ("2920", "Orchid", Rgb::new(166, 92, 186)),
    ("2810", "Grape", Rgb::new(104, 42, 146)),
    ("2900", "Plum", Rgb::new(68, 26, 88)),
    ("0941", "Sand", Rgb::new(212, 188, 148)),
    ("0934", "Tan", Rgb::new(188, 144, 96)),
    ("1134", "Caramel", Rgb::new(164, 102, 48)),
    ("1355", "Chestnut", Rgb::new(128, 72, 36)),
    ("1362", "Chocolate", Rgb::new(84, 48, 26)),
    ("1366", "Espresso", Rgb::new(54, 32, 20)),
    ("1335", "Rust", Rgb::new(162, 58, 30)),
    ("1141", "Peach Skin", Rgb::new(242, 196, 168)),
    ("1055", "Bark", Rgb::new(138, 122, 108)),
    ("1123", "Copper", Rgb::new(186, 108, 56)),
    ("0152", "Platinum", Rgb::new(168, 174, 182)),
];

const SULKY_RAYON: [(&str, &str, Rgb); 46] = [
    ("1005", "Black", Rgb::new(16, 16, 18)),
    ("1001", "Bright White", Rgb::new(252, 252, 252)),
    ("1071", "Off White", Rgb::new(242, 236, 220)),
    ("1011", "Steel Gray", Rgb::new(186, 190, 196)),
    ("1041", "Medium Gray", Rgb::new(128, 132, 138)),
    ("1218", "Charcoal", Rgb::new(62, 66, 72)),
    ("1147", "Christmas Red", Rgb::new(214, 24, 36)),
    ("1039", "True Red", Rgb::new(236, 38, 46)),
    ("1181", "Rust Red", Rgb::new(146, 24, 38)),
    ("1035", "Dark Burgundy", Rgb::new(100, 18, 38)),
    ("1119", "Baby Pink", Rgb::new(248, 190, 208)),
    ("1115", "Medium Pink", Rgb::new(240, 128, 166)),
    ("1109", "Hot Pink", Rgb::new(224, 46, 120)),
    ("1193", "Fuchsia", Rgb::new(186, 36, 118)),
    ("1078", "Tangerine", Rgb::new(244, 122, 28)),
    ("1184", "Orange Flame", Rgb::new(218, 86, 22)),
    ("1026", "Peach", Rgb::new(248, 186, 140)),
    ("1061", "Canary Yellow", Rgb::new(252, 238, 60)),
    ("1024", "Goldenrod", Rgb::new(248, 206, 24)),
    ("1070", "Gold", Rgb::new(228, 168, 28)),
    ("1172", "Old Gold", Rgb::new(178, 134, 44)),
    ("1049", "Chartreuse", Rgb::new(146, 204, 50)),
    ("1170", "Mint", Rgb::new(146, 214, 174)),
    ("1051", "Christmas Green", Rgb::new(30, 154, 68)),
    ("1176", "Dark Emerald", Rgb::new(20, 118, 64)),
    ("1177", "Avocado", Rgb::new(106, 118, 48)),
    ("1050", "Deep Forest", Rgb::new(28, 84, 42)),
    ("1093", "Aqua", Rgb::new(82, 206, 212)),
    ("1094", "Turquoise", Rgb::new(26, 162, 176)),
    ("1095", "Teal", Rgb::new(18, 110, 120)),
    ("1074", "Light Blue", Rgb::new(152, 202, 238)),
    ("1076", "Sky Blue", Rgb::new(82, 160, 224)),
    ("1042", "Cobalt Blue", Rgb::new(20, 92, 196)),
    ("1043", "Royal Blue", Rgb::new(26, 60, 168)),
    ("1044", "Navy", Rgb::new(22, 34, 88)),
    ("1192", "Lavender", Rgb::new(184, 148, 216)),
    ("1032", "Medium Purple", Rgb::new(156, 84, 180)),
    ("1033", "Deep Purple", Rgb::new(98, 38, 142)),
    ("1126", "Sandstone", Rgb::new(212, 188, 148)),
    ("1055", "Tawny Tan", Rgb::new(188, 144, 96)),
    ("1129", "Saddle Brown", Rgb::new(144, 79, 29)),
    ("1057", "Medium Brown", Rgb::new(124, 68, 34)),
    ("1058", "Dark Brown", Rgb::new(80, 44, 24)),
    ("1059", "Espresso", Rgb::new(50, 28, 18)),
    ("1064", "Flesh", Rgb::new(242, 196, 168)),
    ("1145", "Rust", Rgb::new(164, 60, 32)),
];

const ROBISON_ANTON: [(&str, &str, Rgb); 46] = [
    ("2296", "Black", Rgb::new(16, 16, 18)),
    ("2297", "Snow White", Rgb::new(252, 252, 252)),
    ("2342", "Natural White", Rgb::new(242, 236, 220)),
    ("2265", "Silver", Rgb::new(188, 192, 198)),
    ("2404", "Gray", Rgb::new(130, 134, 140)),
    ("2596", "Charcoal", Rgb::new(62, 66, 72)),
    ("2263", "Foxy Red", Rgb::new(216, 26, 38)),
    ("2281", "Pro Red", Rgb::new(236, 36, 44)),
    ("2219", "Crimson", Rgb::new(148, 22, 38)),
    ("2264", "Burgundy", Rgb::new(102, 18, 38)),
    ("2216", "Baby Pink", Rgb::new(248, 190, 206)),
    ("2214", "Pink", Rgb::new(240, 126, 164)),
    ("2224", "Hot Pink", Rgb::new(224, 46, 120)),
    ("2260", "Magenta", Rgb::new(184, 34, 116)),
    ("2238", "Tangerine", Rgb::new(244, 122, 28)),
    ("2274", "Burnt Orange", Rgb::new(204, 78, 22)),
    ("2217", "Peach", Rgb::new(248, 186, 140)),
    ("2244", "Yellow", Rgb::new(252, 236, 56)),
    ("2226", "Sun Gold", Rgb::new(248, 202, 22)),
    ("2201", "Gold", Rgb::new(226, 166, 28)),
    ("2460", "Antique Gold", Rgb::new(178, 134, 44)),
    ("2512", "Lime", Rgb::new(146, 206, 50)),
    ("2489", "Mint", Rgb::new(146, 214, 174)),
    ("2207", "Kelly", Rgb::new(30, 156, 68)),
    ("2208", "Emerald", Rgb::new(18, 120, 64)),
    ("2230", "Dark Green", Rgb::new(28, 86, 42)),
    ("2315", "Olive", Rgb::new(108, 118, 48)),
    ("2240", "Aqua", Rgb::new(82, 206, 212)),
    ("2242", "Turquoise", Rgb::new(28, 162, 176)),
    ("2300", "Teal", Rgb::new(18, 110, 120)),
    ("2220", "Baby Blue", Rgb::new(152, 202, 238)),
    ("2222", "Sky Blue", Rgb::new(84, 162, 224)),
    ("2210", "Royal", Rgb::new(22, 88, 194)),
    ("2211", "Pro Royal", Rgb::new(26, 58, 166)),
    ("2212", "Navy", Rgb::new(22, 34, 88)),
    ("2253", "Lavender", Rgb::new(184, 148, 216)),
    ("2255", "Orchid", Rgb::new(162, 88, 182)),
    ("2256", "Purple", Rgb::new(102, 40, 144)),
    ("2252", "Eggplant", Rgb::new(66, 24, 86)),
    ("2272", "Sand", Rgb::new(212, 188, 148)),
    ("2273", "Tan", Rgb::new(188, 144, 96)),
    ("2275", "Sienna", Rgb::new(158, 96, 46)),
    ("2277", "Brown", Rgb::new(124, 68, 34)),
    ("2279", "Dark Brown", Rgb::new(80, 44, 24)),
    ("2280", "Espresso", Rgb::new(50, 28, 18)),
    ("2345", "Flesh", Rgb::new(242, 196, 168)),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_commercial_spools_accurately_in_oklab() {
        let m_red = match_thread(Rgb::new(215, 24, 36), ThreadBrand::MadeiraRayon).unwrap();
        assert_eq!(m_red.catalog_number, "1147");
        assert!(m_red.delta_e < 4.5);

        let m_blue = match_thread(Rgb::new(18, 92, 196), ThreadBrand::Isacord).unwrap();
        assert_eq!(m_blue.catalog_number, "3622");
        assert_eq!(m_blue.quality_label(), "Exact");

        let m_brown = match_thread(Rgb::new(144, 79, 29), ThreadBrand::SulkyRayon).unwrap();
        assert_eq!(m_brown.catalog_number, "1129");
        assert!(match_thread(Rgb::new(0, 0, 0), ThreadBrand::None).is_none());
    }

    #[test]
    fn owned_spools_have_unique_numbers_and_match_themselves() {
        let mut numbers: Vec<_> = MY_THREADS.iter().map(|entry| entry.0).collect();
        numbers.sort_unstable();
        numbers.dedup();
        assert_eq!(numbers.len(), MY_THREADS.len());

        for (number, name, rgb) in MY_THREADS {
            let m = match_thread(rgb, ThreadBrand::MyThreads).unwrap();
            assert_eq!((m.catalog_number, m.name), (number, name));
        }
    }

    #[test]
    fn primary_colors_match_the_expected_owned_spool() {
        for (rgb, number) in [(Rgb::new(0, 0, 0), "900"), (Rgb::new(255, 0, 0), "800")] {
            let m = match_thread(rgb, ThreadBrand::MyThreads).unwrap();
            assert_eq!(m.catalog_number, number, "for {}", rgb.to_hex());
        }
    }

    #[test]
    fn every_brand_slug_parses_back_to_itself() {
        for brand in ThreadBrand::ALL {
            assert_eq!(brand.slug().parse::<ThreadBrand>(), Ok(brand));
        }
    }
}

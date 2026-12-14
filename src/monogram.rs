//! Project monograms: the name's first letter or digit, on a background colour picked from a fixed palette by a hash
//! of the name, so a project keeps its colour across runs and machines.

pub type Rgb = [u8; 3];

const PALETTE: [(Rgb, Rgb); 8] = [
    ([0x3b, 0x2f, 0x73], [0xc9, 0xbb, 0xff]),
    ([0x14, 0x50, 0x3f], [0x8f, 0xf0, 0xcf]),
    ([0x5a, 0x2a, 0x3d], [0xff, 0xb3, 0xcd]),
    ([0x4d, 0x43, 0x20], [0xf5, 0xdc, 0x8a]),
    ([0x1f, 0x3f, 0x6b], [0xa9, 0xcf, 0xff]),
    ([0x5a, 0x34, 0x20], [0xff, 0xc4, 0x9e]),
    ([0x16, 0x4a, 0x55], [0x93, 0xe6, 0xf5]),
    ([0x5c, 0x26, 0x26], [0xff, 0xb0, 0xa8]),
];

pub fn colours(name: &str) -> (Rgb, Rgb) {
    let hash = name
        .bytes()
        .fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    PALETTE[hash as usize % PALETTE.len()]
}

pub fn letter(name: &str) -> char {
    name.chars()
        .find(char::is_ascii_alphanumeric)
        .map_or('?', |c| c.to_ascii_uppercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_always_gets_the_same_colour_and_names_spread_over_the_palette() {
        assert_eq!(colours("playground"), colours("playground"));
        let used: std::collections::BTreeSet<Rgb> = (0..64).map(|i| colours(&format!("project-{i}")).0).collect();
        assert_eq!(used.len(), PALETTE.len());
    }

    #[test]
    fn the_letter_is_the_first_letter_or_digit_in_upper_case() {
        assert_eq!(letter("playground"), 'P');
        assert_eq!(letter("9lives"), '9');
        assert_eq!(letter("_x"), 'X');
        assert_eq!(letter(""), '?');
    }
}

//! Generated values: 16 characters with at least one upper-case letter, lower-case letter, digit and symbol. Each
//! character is drawn without modulo bias from random bytes the caller supplies; a draw missing a class starts over.

use zeroize::Zeroizing;

pub const LENGTH: usize = 16;
pub const SYMBOLS: &str = "-_.:+=@%,";
const CLASSES: [&str; 4] = [
    "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
    "abcdefghijklmnopqrstuvwxyz",
    "0123456789",
    SYMBOLS,
];

pub fn generate(mut random_byte: impl FnMut() -> u8) -> Zeroizing<String> {
    let alphabet: Vec<u8> = CLASSES.iter().flat_map(|c| c.bytes()).collect();
    let limit = 256 - 256 % alphabet.len();
    loop {
        let mut out = Zeroizing::new(String::with_capacity(LENGTH));
        while out.len() < LENGTH {
            let b = usize::from(random_byte());
            if b < limit {
                out.push(char::from(alphabet[b % alphabet.len()]));
            }
        }
        if CLASSES
            .iter()
            .all(|class| out.bytes().any(|b| class.as_bytes().contains(&b)))
        {
            return out;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn xorshift(mut state: u64) -> impl FnMut() -> u8 {
        move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state.to_le_bytes()[0]
        }
    }

    #[test]
    fn every_value_has_the_length_alphabet_and_all_four_classes() {
        for seed in 1..2000 {
            let value = generate(xorshift(seed));
            assert_eq!(value.len(), LENGTH);
            assert!(value.chars().any(|c| c.is_ascii_uppercase()), "{}", *value);
            assert!(value.chars().any(|c| c.is_ascii_lowercase()), "{}", *value);
            assert!(value.chars().any(|c| c.is_ascii_digit()), "{}", *value);
            assert!(value.chars().any(|c| SYMBOLS.contains(c)), "{}", *value);
            assert!(
                value.chars().all(|c| c.is_ascii_alphanumeric() || SYMBOLS.contains(c)),
                "{}",
                *value
            );
        }
    }

    #[test]
    fn symbols_are_safe_in_shells_and_dotenv_files() {
        for c in [
            '"', '\'', '\\', '$', ' ', '`', '#', '!', '&', '|', ';', '<', '>', '*', '?', '~',
        ] {
            assert!(!SYMBOLS.contains(c), "{c:?} is unsafe");
        }
    }

    #[test]
    fn bytes_past_the_last_whole_alphabet_are_rejected() {
        let alphabet_len = 26 + 26 + 10 + SYMBOLS.len();
        let limit = 256 - 256 % alphabet_len;
        let wanted = [0u8, 26, 52, 62, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12];
        let mut feed = wanted
            .iter()
            .flat_map(|b| [u8::try_from(limit).unwrap(), 255, *b])
            .collect::<Vec<u8>>()
            .into_iter();
        let value = generate(move || feed.next().unwrap());
        assert_eq!(value.as_str(), "Aa0-BCDEFGHIJKLM");
    }

    #[test]
    fn a_draw_missing_a_class_is_thrown_away() {
        let mut feed = [[0u8; 16].as_slice(), &[0, 26, 52, 62], &[1; 12]].concat().into_iter();
        let value = generate(move || feed.next().unwrap());
        assert_eq!(value.as_str(), "Aa0-BBBBBBBBBBBB");
    }
}

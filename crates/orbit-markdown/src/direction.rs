//! Text direction per block, as HTML's `dir="auto"` reads it: the first
//! strong character decides, so an Arabic or Hebrew paragraph reads right
//! to left in an otherwise English reply.

/// A block's direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Ltr,
    Rtl,
}

/// Whether `c` is a strong right-to-left character (Hebrew, Arabic, Syriac,
/// Thaana, N'Ko, Samaritan, Mandaic and their presentation forms).
fn rtl(c: char) -> bool {
    matches!(c as u32,
        0x0590..=0x08FF | 0xFB1D..=0xFDFF | 0xFE70..=0xFEFF | 0x10800..=0x10FFF | 0x1E800..=0x1EFFF)
}

/// The direction of `text`: that of its first strong character, skipping
/// Markdown syntax, digits, punctuation, code spans and link destinations.
pub fn detect(text: &str) -> Direction {
    let mut in_code = false;
    let mut in_dest = false;
    let mut prev = ' ';
    for c in text.chars() {
        match c {
            '`' => in_code = !in_code,
            '(' if prev == ']' => in_dest = true,
            ')' if in_dest => in_dest = false,
            _ if in_code || in_dest => {}
            _ if rtl(c) => return Direction::Rtl,
            _ if c.is_alphabetic() => return Direction::Ltr,
            _ => {}
        }
        prev = c;
    }
    Direction::Ltr
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_strong_character_decides() {
        assert_eq!(detect("שלום עולם, hello"), Direction::Rtl);
        assert_eq!(detect("1. **مرحبا** world"), Direction::Rtl);
        assert_eq!(detect("Hello مرحبا"), Direction::Ltr);
        assert_eq!(detect("`code` 123 שלום"), Direction::Rtl);
        assert_eq!(detect("123 !?"), Direction::Ltr);
    }
}

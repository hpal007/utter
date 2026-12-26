//! A rough token count for a transcript, each Devanagari character a whole token.

/// Tokens per Devanagari character.
pub const DEVANAGARI_TOKENS_PER_CHARACTER: f64 = 1.0;

/// The Devanagari block and its Extended block.
pub fn is_devanagari(c: char) -> bool {
    matches!(c as u32, 0x0900..=0x097F | 0xA8E0..=0xA8FF)
}

/// Estimated tokens in `text`: other scalars at `characters_per_token`, Devanagari ones at one
/// each; never below 1.
pub fn tokens(text: &str, characters_per_token: f64) -> usize {
    let devanagari = text.chars().filter(|&c| is_devanagari(c)).count();
    let other = text.chars().count() - devanagari;
    let estimate =
        devanagari as f64 * DEVANAGARI_TOKENS_PER_CHARACTER + other as f64 / characters_per_token;
    (estimate.floor() as usize).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devanagari_counts_a_token_a_character() {
        assert_eq!(tokens("", 3.5), 1);
        assert_eq!(tokens("abcdefg", 3.5), 2);
        assert_eq!(tokens("नमस्ते", 3.5), 6);
        assert_eq!(tokens("ok नमस्ते", 4.0), 6);
    }
}

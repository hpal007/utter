//! Devanagari read as Roman letters by a fixed table, for search only. Hindi's silent final `a`
//! is dropped (`राम` is `ram`); every other sound is spelt one way.

/// `text` with its Devanagari in Roman letters; everything else passes through.
pub fn roman(text: &str) -> String {
    let mut reading = Reading::default();
    for scalar in text.chars() {
        let value = scalar as u32;
        if let Some(consonant) = consonant(value) {
            reading.flush(None, false);
            reading.pending = Some(consonant.to_owned());
        } else if let Some(vowel) = matra(value) {
            reading.flush(Some(vowel), false);
        } else if let Some(vowel) = independent_vowel(value) {
            reading.flush(None, false);
            reading.out.push_str(vowel);
            reading.word_has_vowel = true;
        } else if value == 0x094D {
            // Virama: the consonant stands alone.
            if let Some(consonant) = reading.pending.take() {
                reading.out.push_str(&consonant);
            }
        } else if value == 0x093C {
            // A nukta on the consonant before it.
            if let Some(consonant) = reading.pending.as_mut()
                && let Some(form) = nukta_form(consonant)
            {
                *consonant = form.to_owned();
            }
        } else if value == 0x0902 || value == 0x0901 {
            reading.flush(None, false);
            reading.out.push('n');
        } else if value == 0x0903 {
            reading.flush(None, false);
            reading.out.push('h');
        } else if (0x0966..=0x096F).contains(&value) {
            reading.flush(None, true);
            reading.out.push(char::from(b'0' + (value - 0x0966) as u8));
        } else if value == 0x0964 || value == 0x0965 {
            reading.flush(None, true);
            reading.out.push('.');
        } else {
            reading.flush(None, true);
            reading.out.push(scalar);
            reading.word_has_vowel = false;
        }
    }
    reading.flush(None, true);
    reading.out
}

/// The transliteration in progress.
#[derive(Default)]
struct Reading {
    out: String,
    /// A consonant waiting for its vowel, without the inherent `a`.
    pending: Option<String>,
    /// Whether the word so far has a vowel, so a final inherent `a` can be dropped.
    word_has_vowel: bool,
}

impl Reading {
    /// Writes the pending consonant with `vowel`, or with the inherent `a` unless the word ends
    /// after an earlier vowel.
    fn flush(&mut self, vowel: Option<&str>, word_ends: bool) {
        let Some(consonant) = self.pending.take() else {
            return;
        };
        self.out.push_str(&consonant);
        if let Some(vowel) = vowel {
            self.out.push_str(vowel);
            self.word_has_vowel = true;
        } else if !(word_ends && self.word_has_vowel) {
            self.out.push('a');
            self.word_has_vowel = true;
        }
    }
}

/// The Roman form of a standalone vowel letter.
fn independent_vowel(value: u32) -> Option<&'static str> {
    Some(match value {
        0x0905 | 0x0906 => "a",
        0x0907 | 0x0908 => "i",
        0x0909 | 0x090A => "u",
        0x090B => "ri",
        0x090D..=0x090F => "e",
        0x0910 => "ai",
        0x0911..=0x0913 => "o",
        0x0914 => "au",
        _ => return None,
    })
}

/// The Roman form of a vowel sign (matra) on a consonant.
fn matra(value: u32) -> Option<&'static str> {
    Some(match value {
        0x093E => "a",
        0x093F | 0x0940 => "i",
        0x0941 | 0x0942 => "u",
        0x0943 => "ri",
        0x0945..=0x0947 => "e",
        0x0948 => "ai",
        0x0949..=0x094B => "o",
        0x094C => "au",
        _ => return None,
    })
}

/// The Roman form of a consonant, without its inherent `a`.
fn consonant(value: u32) -> Option<&'static str> {
    Some(match value {
        0x0915 => "k",
        0x0916 => "kh",
        0x0917 => "g",
        0x0918 => "gh",
        0x0919 => "ng",
        0x091A => "ch",
        0x091B => "chh",
        0x091C => "j",
        0x091D => "jh",
        0x091E => "ny",
        0x091F => "t",
        0x0920 => "th",
        0x0921 => "d",
        0x0922 => "dh",
        0x0923 => "n",
        0x0924 => "t",
        0x0925 => "th",
        0x0926 => "d",
        0x0927 => "dh",
        0x0928 => "n",
        0x092A => "p",
        0x092B => "ph",
        0x092C => "b",
        0x092D => "bh",
        0x092E => "m",
        0x092F => "y",
        0x0930 => "r",
        0x0932 | 0x0933 => "l",
        0x0935 => "v",
        0x0936 | 0x0937 => "sh",
        0x0938 => "s",
        0x0939 => "h",
        0x0958 => "q",
        0x0959 => "kh",
        0x095A => "g",
        0x095B => "z",
        0x095C => "r",
        0x095D => "rh",
        0x095E => "f",
        0x095F => "y",
        _ => return None,
    })
}

/// What a nukta makes of a consonant: the sounds Urdu and English brought in.
fn nukta_form(consonant: &str) -> Option<&'static str> {
    Some(match consonant {
        "k" => "q",
        "j" => "z",
        "ph" => "f",
        "d" => "r",
        "dh" => "rh",
        _ => return None,
    })
}

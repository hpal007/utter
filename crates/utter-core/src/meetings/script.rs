//! The alphabet a transcribed turn is written in: which turns read with language detection
//! ("Detect") came out in the wrong one, or are too short to trust in Latin letters, so they are
//! read again as English, and what each becomes. A turn with a Hindi word in it is never read again.
//! A dictation is judged here too ([`english_in_devanagari`], [`has_hindi`]).

use crate::models::token_estimate::is_devanagari;

/// Hindi words a Hindi sentence seldom goes without: postpositions, pronouns, particles and the
/// commonest verbs, without the nukta. None is how Nemotron writes an English word: "इस" ("is"),
/// "इन" ("in"), "ही" ("he"), "दे" ("they"), "सो" ("so"), "या" ("yeah") and "पर" ("per") are left
/// out.
const COMMON_HINDI_WORDS: &[&str] = &[
    "है",
    "हैं",
    "था",
    "थी",
    "थे",
    "का",
    "की",
    "के",
    "को",
    "में",
    "मैं",
    "मैंने",
    "से",
    "भी",
    "और",
    "नहीं",
    "ना",
    "तो",
    "ये",
    "यह",
    "वो",
    "वह",
    "उस",
    "उसे",
    "उसको",
    "उसका",
    "उसकी",
    "उसके",
    "उसमें",
    "इसे",
    "इसको",
    "इसका",
    "इसकी",
    "इसके",
    "इसमें",
    "क्या",
    "कैसे",
    "कब",
    "कहाँ",
    "कहां",
    "क्यों",
    "कौन",
    "जो",
    "जब",
    "तब",
    "अब",
    "अभी",
    "फिर",
    "कुछ",
    "सब",
    "बहुत",
    "ज्यादा",
    "थोडा",
    "एक",
    "दो",
    "तीन",
    "चार",
    "पांच",
    "पाँच",
    "हम",
    "आप",
    "तुम",
    "मुझे",
    "मेरा",
    "मेरे",
    "मेरी",
    "हमें",
    "हमारा",
    "हमारे",
    "आपको",
    "आपका",
    "आपके",
    "आपकी",
    "तुम्हें",
    "तुम्हारा",
    "अपना",
    "अपने",
    "अपनी",
    "कर",
    "करो",
    "करना",
    "करके",
    "करते",
    "करती",
    "करता",
    "करेंगे",
    "करेगा",
    "करोगे",
    "किया",
    "कि",
    "हो",
    "होगा",
    "होगी",
    "होंगे",
    "हुआ",
    "हुई",
    "हुए",
    "गया",
    "गई",
    "गए",
    "गये",
    "रहा",
    "रही",
    "रहे",
    "रहेगा",
    "दिया",
    "दिए",
    "दीजिए",
    "लिया",
    "लिए",
    "लेंगे",
    "लो",
    "ले",
    "देंगे",
    "देना",
    "देख",
    "देखो",
    "देखते",
    "बोल",
    "बोलो",
    "बोला",
    "बोलते",
    "चल",
    "चलो",
    "चलेगा",
    "चलेगी",
    "चाहिए",
    "सकते",
    "सकता",
    "सकती",
    "वाला",
    "वाले",
    "वाली",
    "लेकिन",
    "मतलब",
    "यार",
    "भाई",
    "हाँ",
    "हां",
    "ठीक",
    "अच्छा",
    "सिर्फ",
    "साथ",
    "बाद",
    "पहले",
    "वापस",
    "दोबारा",
    "उधर",
    "इधर",
    "यहाँ",
    "यहां",
    "वहाँ",
    "वहां",
    "ऐसा",
    "ऐसे",
    "वैसे",
    "जैसे",
    "कोई",
    "किसी",
    "आएगा",
    "आएगी",
    "जाएगा",
    "जाएगी",
    "जाएंगे",
    "जाता",
    "जाती",
    "जाते",
    "बताओ",
    "बताइए",
    "समझ",
    "पता",
    "अगर",
    "मगर",
    "क्योंकि",
];

/// English words as Nemotron writes them in Devanagari, without the nukta: the commonest small
/// words, numbers and a few letters.
const ENGLISH_IN_DEVANAGARI: &[&str] = &[
    "द",
    "दी",
    "ए",
    "एन",
    "इज",
    "आर",
    "वाज",
    "वास",
    "वर",
    "बी",
    "बीन",
    "हैव",
    "हैज",
    "हैड",
    "डू",
    "डज",
    "डिड",
    "डोंट",
    "विल",
    "वुड",
    "कैन",
    "कुड",
    "शुड",
    "आई",
    "यू",
    "वी",
    "दे",
    "शी",
    "इट",
    "इट्स",
    "दिस",
    "दैट",
    "दैट्स",
    "दीज",
    "दोज",
    "देयर",
    "देर",
    "व्हाट",
    "वाट",
    "व्हेन",
    "व्हेयर",
    "व्हाई",
    "हाउ",
    "व्हिच",
    "हू",
    "एंड",
    "एन्ड",
    "बट",
    "ऑर",
    "ऑफ",
    "ऑन",
    "टू",
    "फॉर",
    "फ्रॉम",
    "विद",
    "विथ",
    "बाय",
    "एज",
    "इफ",
    "देन",
    "नॉट",
    "नो",
    "यस",
    "येस",
    "ओके",
    "ऑल",
    "सम",
    "एनी",
    "वन",
    "थ्री",
    "फोर",
    "फाइव",
    "सिक्स",
    "सेवन",
    "एट",
    "नाइन",
    "टेन",
    "फिफ्टीन",
    "ट्वेंटी",
    "थर्टी",
    "फोर्टी",
    "फिफ्टी",
    "हंड्रेड",
    "थाउजेंड",
    "जीरो",
    "डबल",
    "ट्रिपल",
    "माय",
    "योर",
    "अवर",
    "देम",
    "हिम",
    "हिज",
    "लेट",
    "लेट्स",
    "जस्ट",
    "अलसो",
    "ऑलसो",
    "ऑल्सो",
    "वेरी",
    "राइट",
    "गुड",
    "बिकॉज",
    "थिंक",
    "गेट",
    "गो",
    "गोइंग",
    "कम",
    "नाउ",
    "हियर",
    "आफ्टर",
    "बिफोर",
    "अबाउट",
    "ओनली",
    "स्टिल",
    "प्लीज",
    "थैंक",
    "थैंक्स",
    "सॉरी",
];

/// A turn this long or shorter, with no Devanagari, is read again as English and kept only when
/// the two reads agree.
pub const SHORT_TURN_SECONDS: f64 = 2.5;

/// Whether `text` has a Hindi word in it, so it is kept as Detect read it.
pub fn has_hindi(text: &str) -> bool {
    text.split_whitespace()
        .any(|w| COMMON_HINDI_WORDS.contains(&bare(w).as_str()))
}

/// Whether `text` is English that Detect wrote in Devanagari: an English word in those letters,
/// and no Hindi word.
pub fn english_in_devanagari(text: &str) -> bool {
    !has_hindi(text)
        && text
            .split_whitespace()
            .any(|w| ENGLISH_IN_DEVANAGARI.contains(&bare(w).as_str()))
}

/// Why a turn Detect read is read again as English.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadAgain {
    /// English words written in Devanagari and no Hindi word: English said with an Indian
    /// accent, which Detect wrote as Hindi.
    EnglishInDevanagari,
    /// Letters of neither English nor Hindi ("các", "Ō") and no Hindi word: the first word the
    /// meeting's first-token penalty draws out of a sound too short to tell the language by.
    OtherLetters,
    /// A turn of [`SHORT_TURN_SECONDS`] or less with letters and no Devanagari: "Okay", or a
    /// word of another language the first-token penalty drew out of a short sound ("Voz",
    /// "Parco reprimió", "¿K"). The English read of a real word agrees with Detect's; of a stray
    /// it does not.
    ShortInLatin,
}

impl ReadAgain {
    /// Why `text`, a turn as Detect read it from `seconds` of audio, is read again as English;
    /// `None` keeps it as read.
    pub fn of(text: &str, seconds: f64) -> Option<Self> {
        if has_hindi(text) {
            return None;
        }
        if english_in_devanagari(text) {
            return Some(Self::EnglishInDevanagari);
        }
        if seconds <= SHORT_TURN_SECONDS
            && text.chars().any(char::is_alphabetic)
            && !text.chars().any(is_devanagari)
        {
            return Some(Self::ShortInLatin);
        }
        text.chars()
            .any(|c| c.is_alphabetic() && !c.is_ascii() && !is_devanagari(c))
            .then_some(Self::OtherLetters)
    }

    /// The turn's words once read again as `english`. A short turn in Latin letters keeps what
    /// was `heard` when at least half its words are in the English read, and is dropped
    /// otherwise. Any other takes the English read when it has words; with none, English in
    /// Devanagari keeps what was `heard`, and other letters leave nothing, so the turn is dropped.
    pub fn settle(self, heard: String, english: String) -> String {
        let english = english.trim();
        match self {
            Self::ShortInLatin if agrees(&heard, english) => heard,
            Self::ShortInLatin => String::new(),
            _ if !english.is_empty() => english.to_owned(),
            Self::EnglishInDevanagari => heard,
            Self::OtherLetters => String::new(),
        }
    }
}

/// Whether at least half the words `heard` has are in `english` too, case and punctuation aside.
fn agrees(heard: &str, english: &str) -> bool {
    let words = |text: &str| -> Vec<String> {
        text.split_whitespace()
            .map(|w| bare(w).to_lowercase())
            .filter(|w| !w.is_empty())
            .collect()
    };
    let (heard, english) = (words(heard), words(english));
    let found = heard.iter().filter(|w| english.contains(w)).count();
    !heard.is_empty() && found * 2 >= heard.len()
}

/// `text` without a stray first word, one with a letter of neither alphabet ("Ō", "cáन", "Ád")
/// at the front of a turn kept in Devanagari: the meeting's first-token penalty drew it before
/// the sound told the language. Any other turn is returned as it is.
pub fn without_stray_start(text: &str) -> &str {
    let trimmed = text.trim_start();
    let (first, rest) = trimmed
        .split_once(char::is_whitespace)
        .unwrap_or((trimmed, ""));
    let stray = first
        .chars()
        .any(|c| c.is_alphabetic() && !c.is_ascii() && !is_devanagari(c));
    if stray && rest.chars().any(is_devanagari) {
        rest.trim_start()
    } else {
        text
    }
}

/// A word without the punctuation around it or a nukta.
fn bare(word: &str) -> String {
    word.trim_matches(|c: char| !c.is_alphanumeric() && !('\u{0900}'..='\u{0963}').contains(&c))
        .chars()
        .filter(|&c| c != '\u{093C}')
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A turn too long to be read again for its length alone.
    const LONG: f64 = 5.0;

    /// Made-up turns, written as Detect writes a call's.
    #[test]
    fn english_written_in_devanagari_is_read_again() {
        for heard in [
            "नॉट टुडे, बट शी विल वॉटर द रोज़ेस व्हेन यू आर इन द गार्डन",
            "वी हैव पेंटेड द थ्री चेयर्स व्हिस डुरिंग वी एंड गार्डन",
            "छाइव वन टू थ्री फोर",
            "माया दैट इज़ फॉर द गार्डन पार्टी",
            "Or if you press it again, जस्ट टर्न इट एंड इट विल स्टॉप",
            "ओके नाउ आई थिंक यू आर फाइन विथ पेंटिंग",
        ] {
            assert_eq!(
                ReadAgain::of(heard, LONG),
                Some(ReadAgain::EnglishInDevanagari),
                "{heard}"
            );
        }
    }

    /// Dictations as Detect read them: the rule a dictation is judged by.
    #[test]
    fn a_dictation_is_english_in_devanagari_only_without_a_hindi_word() {
        assert!(english_in_devanagari(
            "लेट्स कुक टुमॉरो एट सेवन पी एम एंड वॉश द प्लेट्स इन थर्टी मिनट्स"
        ));
        let hindi = "कल की दावत पोस्टपोन कर दो और मिठाई फ्राइडे तक भेज दूंगा";
        assert!(has_hindi(hindi));
        for kept in [hindi, "Let's meet tomorrow", "छत्तीसगढ़", ""] {
            assert!(!english_in_devanagari(kept), "{kept}");
        }
    }

    /// A turn with a Hindi word in it is kept as read, English words in Devanagari and all.
    #[test]
    fn a_turn_with_hindi_in_it_is_kept() {
        for heard in [
            "तो माया आव जस्ट क्लोज दैट विंडो और पंखा बंद कर दो",
            "So yeah, the story is अगर एक मेहमान आ गया एंड ही वेट्स इन द सेकंड रूम",
            "हाँ वन टू थ्री जीरो",
            "I think एक फ्री टिकट है माया बिकॉज़ ऑफ़ द फेस्टिवल",
            "cáगर आपने लाल रंग के लिए और नए होटल के लिए भेजा होगा",
            "स्टेम चलेगा करेक्ट ओके",
            "जी हाँ आपकी बात दुकान से हो रही है",
        ] {
            assert_eq!(ReadAgain::of(heard, LONG), None, "{heard}");
        }
    }

    /// Devanagari with neither a Hindi nor an English word is kept: a name, a loanword.
    #[test]
    fn devanagari_with_no_word_either_way_is_kept() {
        for heard in ["हॉस्पिटैलिटी", "ऑर्डर टेबल", "घर", "पत्नी"]
        {
            assert_eq!(ReadAgain::of(heard, LONG), None, "{heard}");
        }
    }

    #[test]
    fn letters_of_neither_alphabet_are_read_again() {
        for heard in ["Ō", "các né one two three four", "A fondős", "Sí, como"] {
            assert_eq!(
                ReadAgain::of(heard, LONG),
                Some(ReadAgain::OtherLetters),
                "{heard}"
            );
        }
    }

    #[test]
    fn english_and_dictated_turns_are_kept() {
        for heard in [
            "Have you proposed",
            "(dictated)",
            "",
            "₹500, 2 crore",
            "OK, 42",
        ] {
            assert_eq!(ReadAgain::of(heard, LONG), None, "{heard}");
        }
    }

    /// Short turns, as Detect and then English read them.
    #[test]
    fn a_short_turn_in_latin_letters_is_kept_when_both_reads_agree() {
        for (heard, english) in [
            ("Okay", "Okay"),
            ("Correct", "Correct"),
            ("By the way", "By the way"),
            ("My", "my"),
            ("Self", "Uh self"),
            ("Well yeah", "Well yeah."),
        ] {
            assert_eq!(ReadAgain::of(heard, 0.7), Some(ReadAgain::ShortInLatin));
            assert_eq!(
                ReadAgain::ShortInLatin.settle(heard.into(), english.into()),
                heard,
                "{heard}"
            );
        }
        for (heard, english) in [
            ("Voz", "Wenn"),
            ("Parco reprimió", "barremi"),
            ("A ver, a ver", "Ave"),
            ("Yes, siintää tuli niistä", "Yes,"),
            ("Llegan", ""),
            ("Ō", "correct"),
            ("¿K", "Okay"),
        ] {
            assert_eq!(ReadAgain::of(heard, 1.0), Some(ReadAgain::ShortInLatin));
            assert_eq!(
                ReadAgain::ShortInLatin.settle(heard.into(), english.into()),
                "",
                "{heard}"
            );
        }
    }

    /// Only a short turn with letters and no Devanagari is read again for its length.
    #[test]
    fn a_long_turn_or_one_with_devanagari_is_not_short_in_latin() {
        assert_eq!(ReadAgain::of("Okay, so we ship it", 2.6), None);
        assert_eq!(ReadAgain::of("42", 0.5), None);
        assert_eq!(ReadAgain::of("ऑर्डर टेबल", 1.0), None);
        assert_eq!(
            ReadAgain::of("Sí, como", 4.0),
            Some(ReadAgain::OtherLetters)
        );
    }

    #[test]
    fn the_english_read_replaces_the_turn_when_it_has_words() {
        let heard = || "नॉट टुडे".to_owned();
        assert_eq!(
            ReadAgain::EnglishInDevanagari.settle(heard(), " Not today. ".into()),
            "Not today."
        );
        assert_eq!(
            ReadAgain::EnglishInDevanagari.settle(heard(), " ".into()),
            "नॉट टुडे"
        );
        assert_eq!(
            ReadAgain::OtherLetters.settle("các".into(), "Room".into()),
            "Room"
        );
        assert_eq!(
            ReadAgain::OtherLetters.settle("Ō".into(), String::new()),
            ""
        );
    }

    /// Turns kept in Devanagari with a stray first word.
    #[test]
    fn a_stray_first_word_goes_from_a_turn_kept_in_devanagari() {
        for (heard, kept) in [
            ("Ō भी ये गाना गा सकता है", "भी ये गाना गा सकता है"),
            ("cáन का पक्चर चेंज", "का पक्चर चेंज"),
            ("É so दूसर नंबर रहता", "so दूसर नंबर रहता"),
            (
                "Ád also he has a bicycle, कोई भी",
                "also he has a bicycle, कोई भी",
            ),
        ] {
            assert_eq!(without_stray_start(heard), kept, "{heard}");
        }
        for heard in [
            "Ō one two three four five",
            "हाँ वन टू थ्री जीरो",
            "Oh that is fine colour उसका",
            "cá",
        ] {
            assert_eq!(without_stray_start(heard), heard, "{heard}");
        }
    }

    #[test]
    fn words_are_matched_without_punctuation_or_nukta() {
        assert_eq!(bare("इज़,"), "इज");
        assert_eq!(bare("है।"), "है");
        assert_eq!(bare("\u{201C}ठीक?\u{201D}"), "ठीक");
        assert_eq!(bare("ज़ीरो"), "जीरो");
    }
}

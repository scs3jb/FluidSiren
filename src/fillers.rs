//! Remove spoken fillers ("uh", "um", "ah", "er") from a transcript. Parakeet
//! writes them out; Whisper mostly drops them itself. Also remove words said twice
//! by mistake ("the um the" -> "the"); see [`Repeats`].

use crate::numbers::{is_english, is_number_word};

/// Fillers in every language Parakeet v3 knows. Spellings here and below have
/// repeated letters cut to one, so "uhhh" is "uh" and "hmm" is "hm".
const ALWAYS: &[&str] = &["uh", "uhm", "erm", "hm"];

/// Fillers in English, but real words elsewhere: "um" is German "around" and
/// Portuguese "one", "er" is German "he".
const IN_ENGLISH: &[&str] = &["um", "ah", "ahm", "er", "eh", "ehm"];

/// Whether `core` (a word without its punctuation) is a filler.
/// `pause` is true when punctuation follows it or it ends the text.
fn is_filler(core: &str, prev: Option<&str>, english: bool, pause: bool) -> bool {
    let lower = core.to_lowercase();
    // "to err" is a verb.
    if lower == "err" {
        return false;
    }
    let mut short: Vec<char> = lower.chars().collect();
    short.dedup();
    let short: String = short.into_iter().collect();
    if short == "m" && lower.len() > 1 {
        // "mm", but not the unit in "5 mm".
        return !prev.is_some_and(|p| {
            p.ends_with(|c: char| c.is_ascii_digit()) || is_number_word(&p.to_lowercase())
        });
    }
    if ALWAYS.contains(&short.as_str()) {
        return true;
    }
    // Without the English check, "um" needs a pause: "we should, um, go".
    // "umm" is not a word in any of them.
    if short == "um" && (pause || lower != "um") {
        return true;
    }
    // "ER" in capitals is the emergency room.
    let capitals = core.chars().all(char::is_uppercase);
    english && !capitals && IN_ENGLISH.contains(&short.as_str())
}

/// Drop fillers and fix the commas, full stops and capitals around them.
pub fn remove_fillers(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    // "um" counts as a foreign word in `is_english`, so leave it out.
    let without_um: Vec<&str> =
        words.iter().copied().filter(|w| !split_tail(w).0.eq_ignore_ascii_case("um")).collect();
    let english = is_english(&without_um.join(" "));
    let mut out = Repeats { words: Vec::new(), english };
    let mut after_filler = false;
    // True when the next kept word starts a sentence.
    let mut sentence_start = true;
    let mut capitalize_next = false;
    for (i, word) in words.iter().enumerate() {
        let (core, tail) = split_tail(word);
        let is_last = i + 1 == words.len();
        let prev = i.checked_sub(1).map(|p| words[p]);
        let filler = is_filler(core, prev, english, !tail.is_empty() || is_last);
        if !filler {
            let mut w = word.to_string();
            if capitalize_next {
                w = capitalize(&w);
                capitalize_next = false;
            }
            sentence_start = tail.ends_with(['.', '!', '?']);
            out.push(Word { text: w, after_filler });
            after_filler = false;
            continue;
        }
        after_filler = true;
        // A filler that ended a sentence hands its full stop to the word before.
        // "um..." in mid-sentence is a pause, not an end.
        let trails_off = !is_last && (tail.contains("..") || tail.contains('\u{2026}'));
        let end = tail.chars().find(|c| ".!?".contains(*c));
        if let Some(end) = end.filter(|_| !trails_off) {
            if let Some(Word { text: prev, .. }) = out.words.last_mut() {
                let trimmed = prev.trim_end_matches([',', ';', ':']).to_string();
                *prev = if trimmed.ends_with(['.', '!', '?']) {
                    trimmed
                } else {
                    format!("{trimmed}{end}")
                };
            }
            sentence_start = true;
        }
        if sentence_start {
            capitalize_next = true;
        }
    }
    let texts: Vec<&str> = out.words.iter().map(|w| w.text.as_str()).collect();
    texts.join(" ")
}

/// Short words a speaker says again while thinking. A repeated phrase must hold
/// one of these to count as a slip.
const SMALL: &[&str] = &[
    "the", "a", "an", "i", "we", "you", "he", "she", "it", "they", "to", "of", "in", "on", "at",
    "for", "from", "with", "and", "or", "but", "so", "if", "then", "that", "this", "is", "are",
    "was", "were", "be", "can", "could", "will", "would", "should", "have", "has", "had", "do",
    "does", "did", "my", "your", "our", "their", "i'm", "it's", "we're", "not", "what", "when",
    "where", "how",
];

/// Said twice on purpose: "very very big", "no, no", "bye bye".
const EMPHASIS: &[&str] = &[
    "very", "really", "much", "many", "far", "long", "never", "way", "more", "no", "yes", "yeah",
    "yep", "ok", "okay", "right", "bye", "ha", "hey", "well", "now", "there", "please", "blah",
    "knock", "big",
];

/// Can meet themselves in a good sentence: "I think that that is", "log in in
/// the morning", "if you do it it breaks", "I told you you could".
const CAN_MEET: &[&str] = &[
    "that", "had", "is", "it", "you", "her", "in", "on", "do", "so", "up", "out", "over",
];

/// "It is what it is it is ..." : a clause can end here and the next begin.
const CLAUSE_END: &[&str] = &[
    "is", "are", "was", "were", "do", "does", "did", "can", "could", "will", "would", "should",
    "have", "has", "had",
];

/// "When I go I go fast": after these, the second phrase is a new clause.
const CLAUSE_START: &[&str] =
    &["if", "when", "what", "whatever", "where", "who", "how", "than", "as", "that"];

struct Word {
    text: String,
    /// A filler was removed just before this word.
    after_filler: bool,
}

/// Kept words. Drops a word or a phrase of two or three words that repeats the
/// one before it. English only: "nous nous" is good French.
struct Repeats {
    words: Vec<Word>,
    english: bool,
}

impl Repeats {
    fn push(&mut self, word: Word) {
        self.words.push(word);
        if !self.english {
            return;
        }
        for len in [3, 2, 1] {
            if self.is_slip(len) {
                // Keep the first copy, with the punctuation after the last.
                let last = self.words.last().unwrap();
                let tail = split_tail(&last.text).1.to_string();
                self.words.truncate(self.words.len() - len);
                // "it it it": the pair kept so far was a slip too.
                while len == 1 && matches!(&self.words[..], [.., a, b] if same(a, b)) {
                    self.words.pop();
                }
                let kept = &mut self.words.last_mut().unwrap().text;
                *kept = format!("{}{tail}", split_tail(kept).0);
                return;
            }
        }
    }

    /// Whether the last `len` words repeat the `len` before them by mistake.
    fn is_slip(&self, len: usize) -> bool {
        let Some(start) = self.words.len().checked_sub(2 * len) else {
            return false;
        };
        let (first, second) = self.words[start..].split_at(len);
        if !first.iter().zip(second).all(|(a, b)| same(a, b)) {
            return false;
        }
        let tails = |words: &[Word]| -> Vec<String> {
            words.iter().map(|w| split_tail(&w.text).1.to_string()).collect()
        };
        let (first_tails, second_tails) = (tails(first), tails(second));
        // Punctuation inside a phrase: "a, b a, b" is a list.
        let inside = |t: &[String]| t[..len - 1].iter().any(|t| !t.is_empty());
        if inside(&first_tails) || inside(&second_tails) {
            return false;
        }
        // Between the copies: nothing, a comma, a dash or "...".
        let between = first_tails[len - 1].as_str();
        let trails_off = between.contains("..") || between == "\u{2026}";
        if between.contains(['.', '!', '?', ';', ':']) && !trails_off {
            return false;
        }
        let before = start.checked_sub(1).map(|i| &self.words[i]);
        let sentence_start =
            before.is_none_or(|w| split_tail(&w.text).1.ends_with(['.', '!', '?']));
        let lower: Vec<String> = first.iter().map(lower).collect();
        if lower.iter().any(|w| w.bytes().any(|b| b.is_ascii_digit()) || is_number_word(w)) {
            return false;
        }
        if len == 1 {
            self.is_single_slip(&lower[0], &second[0], between, sentence_start)
        } else {
            let last = lower[len - 1].as_str();
            let has = |list: &[&str], w: &Word| list.contains(&self::lower(w).as_str());
            lower.iter().any(|w| SMALL.contains(&w.as_str()))
                // "on and on and on", "more and more and more".
                && !["and", "or"].contains(&last)
                && !before.is_some_and(|w| same(w, &first[len - 1]))
                && (sentence_start
                    || (between.is_empty()
                        && !CLAUSE_END.contains(&last)
                        && !before.is_some_and(|w| has(CLAUSE_START, w))))
        }
    }

    fn is_single_slip(&self, word: &str, second: &Word, between: &str, sentence_start: bool) -> bool {
        // Letters spelled out: "B B C".
        let letter = word.chars().count() == 1 && !["a", "i"].contains(&word);
        if letter || EMPHASIS.contains(&word) || !word.chars().any(char::is_alphabetic) {
            return false;
        }
        if CAN_MEET.contains(&word) {
            let n = self.words.len();
            let three = n >= 3 && same(&self.words[n - 3], second);
            return sentence_start || second.after_filler || three;
        }
        if SMALL.contains(&word) || second.after_filler {
            return true;
        }
        // "location, location" is on purpose; so is a name such as "Duran Duran".
        let is_name = second.text.starts_with(char::is_uppercase) && !word.starts_with("i'");
        between.is_empty() && !is_name
    }
}

/// A word in lower case, without the punctuation after it.
fn lower(w: &Word) -> String {
    split_tail(&w.text).0.to_lowercase().replace('\u{2019}', "'")
}

fn same(a: &Word, b: &Word) -> bool {
    lower(a) == lower(b)
}

/// Split a word from the punctuation after it.
fn split_tail(word: &str) -> (&str, &str) {
    let core = word.trim_end_matches([
        ',', '.', '!', '?', ';', ':', '-', '\u{2013}', '\u{2014}', '\u{2026}',
    ]);
    word.split_at(core.len())
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::remove_fillers;

    #[test]
    fn parakeet_transcript_of_the_espeak_clip() {
        // What Parakeet v3 wrote for a spoken clip on 2026-12-20.
        assert_eq!(
            remove_fillers("So, uh, I think we should, um, go to the store. Uh, however, it is late."),
            "So, I think we should, go to the store. However, it is late."
        );
    }

    #[test]
    fn filler_at_the_start_capitalizes_the_next_word() {
        assert_eq!(remove_fillers("Uh, however we go."), "However we go.");
        assert_eq!(remove_fillers("Um. Yes."), "Yes.");
        assert_eq!(remove_fillers("Uhm so"), "So");
    }

    #[test]
    fn filler_before_a_full_stop_hands_it_on() {
        assert_eq!(remove_fillers("It is late, uh."), "It is late.");
        assert_eq!(remove_fillers("Is it late, um?"), "Is it late?");
        assert_eq!(remove_fillers("it is late um"), "it is late");
    }

    #[test]
    fn um_without_a_pause_is_removed_in_english() {
        // A real dictation of 2026-12-23, as FluidSiren typed it.
        assert_eq!(
            remove_fillers(
                "I still see some um ums and ahs and um expressions when I'm talking, so be a bit \
                 more aggressive on the removal. Um and ah. Um all these mannerisms need to be \
                 removed. Um I'm dictating to you right now, so very likely within this sample \
                 there's a few of these um pauses that are um made their way in."
            ),
            "I still see some ums and ahs and expressions when I'm talking, so be a bit \
             more aggressive on the removal. And. All these mannerisms need to be \
             removed. I'm dictating to you right now, so very likely within this sample \
             there's a few of these pauses that are made their way in."
        );
        assert_eq!(remove_fillers("Um okay"), "Okay");
    }

    #[test]
    fn other_english_fillers_and_long_spellings_go() {
        assert_eq!(remove_fillers("Ah, so I er think, eh, it is ahh fine."), "So I think, it is fine.");
        assert_eq!(remove_fillers("Ummm we uhhh go hmmm there, mm, now."), "We go there, now.");
        assert_eq!(remove_fillers("I was um... thinking about it"), "I was thinking about it");
    }

    #[test]
    fn english_words_that_look_like_fillers_stay() {
        for text in ["The gap is 5 mm wide.", "It is ten mm.", "He went to the ER.", "To err is human."] {
            assert_eq!(remove_fillers(text), text);
        }
    }

    #[test]
    fn real_words_stay() {
        // German "um" (around) and Portuguese "um" (one) without a pause.
        assert_eq!(remove_fillers("Wir treffen uns um acht Uhr."), "Wir treffen uns um acht Uhr.");
        assert_eq!(remove_fillers("Eu tenho um carro."), "Eu tenho um carro.");
        for text in ["Es geht um Geld.", "Er kommt um acht.", "Ele comprou um livro.", "Isso foi um erro."] {
            assert_eq!(remove_fillers(text), text);
        }
        // Whole words only.
        assert_eq!(remove_fillers("Umbrella, uhuru, hummus, uh-huh."), "Umbrella, uhuru, hummus, uh-huh.");
    }

    #[test]
    fn repeated_words_go() {
        for (said, want) in [
            // Reported 2026-12-23.
            ("If I go the um the um the it would say.", "If I go the it would say."),
            ("Um the, uh, the build is broken.", "The build is broken."),
            ("We need to to fix the the the build build.", "We need to fix the build."),
            ("I, I think I'm I'm done, done.", "I think I'm done, done."),
            ("I think I think we should go to the go to the shop.", "I think we should go to the shop."),
            ("I think, I think we should.", "I think we should."),
            ("Do we have a... a test?", "Do we have a test?"),
            ("So so it it works.", "So it it works."),
            ("I said that um that it it it works.", "I said that it works."),
            ("Go to the the.", "Go to the."),
        ] {
            assert_eq!(remove_fillers(said), want);
        }
    }

    #[test]
    fn repeats_on_purpose_stay() {
        for text in [
            "It is very very big, and he had had enough.",
            "I think that that is fine.",
            "I told you you could log in in the morning.",
            "If you do it it breaks, but whatever it is, it is fine.",
            "Call me on five five five, or 5 5 5.",
            "No, no. Location, location, location.",
            "It went on and on and on, more and more and more.",
            "I know. I know it.",
            "I like Duran Duran and the B B C.",
            "When I go I go fast.",
            "Nous nous sommes vus et vous vous en souvenez, je pense.",
        ] {
            assert_eq!(remove_fillers(text), text);
        }
    }

    #[test]
    fn only_fillers_gives_empty_text() {
        assert_eq!(remove_fillers("Uh, um."), "");
        assert_eq!(remove_fillers(""), "");
    }
}

//! Remove spoken fillers ("uh", "um", "ah", "er") from a transcript. Parakeet
//! writes them out; Whisper mostly drops them itself.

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
    let mut out: Vec<String> = Vec::new();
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
            out.push(w);
            continue;
        }
        // A filler that ended a sentence hands its full stop to the word before.
        // "um..." in mid-sentence is a pause, not an end.
        let trails_off = !is_last && (tail.contains("..") || tail.contains('\u{2026}'));
        let end = tail.chars().find(|c| ".!?".contains(*c));
        if let Some(end) = end.filter(|_| !trails_off) {
            if let Some(prev) = out.last_mut() {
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
    out.join(" ")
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
    fn only_fillers_gives_empty_text() {
        assert_eq!(remove_fillers("Uh, um."), "");
        assert_eq!(remove_fillers(""), "");
    }
}

//! Remove spoken fillers ("uh", "um") from a transcript. Parakeet writes them
//! out; Whisper mostly drops them itself.

/// Always fillers, in every language Parakeet v3 knows.
const ALWAYS: &[&str] = &["uh", "uhh", "uhm", "umm", "erm", "hmm", "mm"];

/// "um" is also a real word (German "around", Portuguese "one"). Treat it as
/// a filler only when a comma or full stop follows it, or it ends the text:
/// "we should, um, go" but not "um acht Uhr".
const WITH_PAUSE: &[&str] = &["um"];

/// Drop fillers and fix the commas, full stops and capitals around them.
pub fn remove_fillers(text: &str) -> String {
    let words: Vec<&str> = text.split_whitespace().collect();
    let mut out: Vec<String> = Vec::new();
    // True when the next kept word starts a sentence.
    let mut sentence_start = true;
    let mut capitalize_next = false;
    for (i, word) in words.iter().enumerate() {
        let core = word.trim_end_matches(|c: char| ",.!?;:".contains(c));
        let tail = &word[core.len()..];
        let lower = core.to_lowercase();
        let is_last = i + 1 == words.len();
        let filler = ALWAYS.contains(&lower.as_str())
            || (WITH_PAUSE.contains(&lower.as_str()) && (!tail.is_empty() || is_last));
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
        if let Some(end) = tail.chars().find(|c| ".!?".contains(*c)) {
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
    fn real_words_stay() {
        // German "um" (around) and Portuguese "um" (one) without a pause.
        assert_eq!(remove_fillers("Wir treffen uns um acht Uhr."), "Wir treffen uns um acht Uhr.");
        assert_eq!(remove_fillers("Eu tenho um carro."), "Eu tenho um carro.");
        // Whole words only.
        assert_eq!(remove_fillers("Umbrella, uhuru, hummus, uh-huh."), "Umbrella, uhuru, hummus, uh-huh.");
    }

    #[test]
    fn only_fillers_gives_empty_text() {
        assert_eq!(remove_fillers("Uh, um."), "");
        assert_eq!(remove_fillers(""), "");
    }
}

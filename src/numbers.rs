//! Write spoken numbers and dates as digits ("twentieth" -> "20th") or in
//! words ("20th" -> "twentieth"), by setting. The speech models mix both forms,
//! so each setting converts in one direction when on and the other when off.
//! English only: text in another language is returned unchanged.

/// One whitespace- or hyphen-separated piece of the text.
struct Tok<'a> {
    /// Whitespace or "-" before the piece.
    sep: &'a str,
    raw: &'a str,
    lead: &'a str,
    core: &'a str,
    tail: &'a str,
    lower: String,
}

/// A number found in the text, in either form.
#[derive(Debug, Clone, PartialEq)]
enum Num {
    Cardinal(u64),
    Ordinal(u64),
    /// A year said in pairs: "nineteen eighty four".
    Year(u64),
    Time(u64, u64),
    /// Digits said one by one, such as a phone number.
    Digits(String),
    /// "3.5", kept as text so no digit is lost.
    Decimal(u64, String),
    /// Digits with a unit attached: ("$", "3.5", "") or ("", "12", "%").
    Unit(&'static str, Box<Num>, &'static str),
}

const ONES: [&str; 20] = [
    "zero", "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    "eleven", "twelve", "thirteen", "fourteen", "fifteen", "sixteen", "seventeen", "eighteen",
    "nineteen",
];
const TENS: [&str; 10] = [
    "", "", "twenty", "thirty", "forty", "fifty", "sixty", "seventy", "eighty", "ninety",
];
const SCALES: [(&str, u64); 4] = [
    ("trillion", 1_000_000_000_000),
    ("billion", 1_000_000_000),
    ("million", 1_000_000),
    ("thousand", 1_000),
];
/// Ordinals not formed by adding "th" (or "ieth" for "y").
const ODD_ORDINALS: [(&str, &str); 7] = [
    ("first", "one"),
    ("second", "two"),
    ("third", "three"),
    ("fifth", "five"),
    ("eighth", "eight"),
    ("ninth", "nine"),
    ("twelfth", "twelve"),
];
const CURRENCIES: [(&str, &str, &str); 3] =
    [("$", "dollar", "dollars"), ("£", "pound", "pounds"), ("€", "euro", "euros")];
const MONTHS: [&str; 12] = [
    "january", "february", "march", "april", "may", "june", "july", "august", "september",
    "october", "november", "december",
];
const WEEKDAYS: [&str; 7] =
    ["monday", "tuesday", "wednesday", "thursday", "friday", "saturday", "sunday"];
const BEFORE_TIME: [&str; 9] =
    ["at", "by", "until", "till", "around", "before", "after", "about", "from"];
const BEFORE_YEAR: [&str; 16] = [
    "in", "since", "by", "of", "from", "until", "till", "to", "during", "before", "after",
    "early", "late", "mid", "year", "for",
];
/// Words that can follow "the twentieth" when it is a day, not "the twentieth car".
const AFTER_DAY: [&str; 33] = [
    "at", "and", "to", "in", "for", "or", "if", "because", "is", "was", "so", "through", "until",
    "but", "we", "i", "you", "he", "she", "they", "it", "from", "by", "with", "then", "when",
    "should", "will", "would", "this", "next", "that", "the",
];
/// "one" is mostly a pronoun; after these it is a number.
const BEFORE_ONE: [&str; 12] = [
    "number", "version", "step", "chapter", "page", "item", "option", "phase", "level", "part",
    "line", "room",
];
/// A number before one of these stays in words: "two thirds", "nineteen nineties".
const FRACTIONS_AND_PLURALS: [&str; 22] = [
    "half", "halves", "thirds", "quarter", "quarters", "fourths", "fifths", "sixths", "eighths",
    "tenths", "hundredths", "twenties", "thirties", "forties", "fifties", "sixties", "seventies",
    "eighties", "nineties", "hundreds", "thousands", "millions",
];

/// Convert numbers and dates in `text`. `true` means digits, `false` words.
pub fn format_numbers(text: &str, numbers: bool, dates: bool) -> String {
    if !is_english(text) {
        return text.to_string();
    }
    let toks = tokenize(text);
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    // Index just after the last date, so "March 5th, 1984" finds its year.
    let mut date_end = None;
    while i < toks.len() {
        let spoken = parse_words(&toks, i);
        let from_words = spoken.is_some();
        let Some((num, mut len)) = spoken.or_else(|| parse_digits(&toks[i]).map(|n| (n, 1))) else {
            out.push_str(toks[i].sep);
            out.push_str(toks[i].raw);
            i += 1;
            continue;
        };
        let date = is_date(&toks, i, len, &num, from_words, date_end == Some(i));
        if date {
            date_end = Some(i + len);
        }
        let want_digits = if date { dates } else { numbers };
        let replacement = match (from_words, want_digits) {
            (true, true) => match keep_as_words(&toks, i, len, &num, date) {
                Some(keep) => {
                    len = keep;
                    None
                }
                None => {
                    let percent = toks[i + len - 1].tail.is_empty()
                        && toks.get(i + len).is_some_and(|t| t.lower == "percent");
                    len += usize::from(percent);
                    Some(to_digits(&num) + if percent { "%" } else { "" })
                }
            },
            (false, false) => {
                let (words, used) = to_words(&toks, i, &num, date);
                len = used;
                let starts_sentence =
                    i == 0 || toks[i - 1].tail.contains(['.', '!', '?']);
                Some(if starts_sentence { capitalize(&words) } else { words })
            }
            _ => None,
        };
        match replacement {
            Some(new) => {
                out.push_str(toks[i].sep);
                out.push_str(toks[i].lead);
                out.push_str(&new);
                out.push_str(toks[i + len - 1].tail);
            }
            None => {
                for t in &toks[i..i + len] {
                    out.push_str(t.sep);
                    out.push_str(t.raw);
                }
            }
        }
        i += len;
    }
    // Whitespace after the last word.
    out.push_str(&text[text.trim_end().len()..]);
    out
}

/// Rough check by common short words. "ten" is a Polish and Czech word, and
/// English number words do not belong in a Spanish sentence.
pub fn is_english(text: &str) -> bool {
    const ENGLISH: [&str; 34] = [
        "the", "and", "of", "to", "is", "it", "we", "i", "you", "have", "has", "for", "on", "at",
        "that", "this", "are", "was", "with", "be", "my", "by", "or", "there", "about", "from",
        "they", "he", "she", "not", "our", "were", "will", "an",
    ];
    const OTHER: [&str; 69] = [
        "el", "la", "los", "las", "de", "del", "que", "y", "en", "un", "una", "es", "con", "por",
        "para", "tengo", "le", "les", "des", "du", "et", "est", "une", "je", "nous", "il", "der",
        "das", "und", "ist", "ein", "eine", "wir", "ich", "um", "mit", "het",
        "een", "van", "ik", "di", "che", "sono", "os", "uma", "em", "jest", "na", "się",
        "nie", "se", "och", "att", "eu", "ele", "ela", "tenho", "tem", "foi", "isso", "mais",
        "uns", "uhr", "geht", "kommt", "nicht", "auf", "zu", "sie",
    ];
    let (mut english, mut other) = (0, 0);
    for word in text.to_lowercase().split(|c: char| !c.is_alphabetic()) {
        english += usize::from(ENGLISH.contains(&word));
        other += usize::from(OTHER.contains(&word));
        // Accented letters are rare in English.
        other += usize::from(word.chars().any(|c| !c.is_ascii()));
    }
    other <= english
}

fn tokenize(text: &str) -> Vec<Tok<'_>> {
    let mut toks = Vec::new();
    let mut rest = text;
    loop {
        let word_start = rest.len() - rest.trim_start().len();
        let (mut sep, body) = rest.split_at(word_start);
        if body.is_empty() {
            return toks;
        }
        let end = body.find(char::is_whitespace).unwrap_or(body.len());
        let (word, after) = body.split_at(end);
        rest = after;
        // Split "twenty-three" and "5-year-old", but not "one-on-one".
        let trimmed = trim_punctuation(word).1.to_lowercase();
        let spoken = trimmed.split('-').all(is_number_word);
        let aged = trimmed.split_once('-').is_some_and(|(n, unit)| {
            n.bytes().all(|b| b.is_ascii_digit()) && unit.starts_with(|c: char| c.is_alphabetic())
        });
        if trimmed.contains('-') && (spoken || aged) {
            let mut piece = word;
            while let Some(at) = piece.find('-') {
                toks.push(token(sep, &piece[..at]));
                sep = &piece[at..at + 1];
                piece = &piece[at + 1..];
            }
            toks.push(token(sep, piece));
        } else {
            toks.push(token(sep, word));
        }
    }
}

fn token<'a>(sep: &'a str, raw: &'a str) -> Tok<'a> {
    let (lead, core, tail) = trim_punctuation(raw);
    Tok { sep, raw, lead, core, tail, lower: core.to_lowercase() }
}

fn trim_punctuation(raw: &str) -> (&str, &str, &str) {
    let core = raw.trim_start_matches(['(', '[', '"', '\'', '\u{201c}', '\u{2018}']);
    let lead = &raw[..raw.len() - core.len()];
    let bare = core.trim_end_matches([
        ',', '.', '!', '?', ';', ':', ')', ']', '"', '\'', '\u{201d}', '\u{2019}', '\u{2026}',
    ]);
    (lead, bare, &core[bare.len()..])
}

pub fn is_number_word(w: &str) -> bool {
    small(w).is_some() || w == "hundred" || scale(w).is_some() || ordinal_base(w).is_some()
}

/// "seven" -> 7, "forty" -> 40.
fn small(w: &str) -> Option<u64> {
    let ones = ONES.iter().position(|x| *x == w);
    let tens = || TENS.iter().skip(2).position(|x| *x == w).map(|p| (p + 2) * 10);
    ones.or_else(tens).map(|v| v as u64)
}

fn scale(w: &str) -> Option<u64> {
    SCALES.iter().find(|(name, _)| *name == w).map(|(_, v)| *v)
}

/// "twentieth" -> "twenty", "fifth" -> "five".
fn ordinal_base(w: &str) -> Option<String> {
    if let Some((_, base)) = ODD_ORDINALS.iter().find(|(o, _)| *o == w) {
        return Some(base.to_string());
    }
    let base = match w.strip_suffix("ieth") {
        Some(stem) => format!("{stem}y"),
        None => w.strip_suffix("th")?.to_string(),
    };
    (small(&base).is_some() || base == "hundred" || scale(&base).is_some()).then_some(base)
}

/// A number below 100 at the start of `w`, and how many words it takes.
fn below_100(w: &[&str]) -> Option<(u64, usize)> {
    let first = small(w.first()?)?;
    if first >= 20 {
        if let Some(unit) = w.get(1).and_then(|x| small(x)).filter(|u| (1..10).contains(u)) {
            return Some((first + unit, 2));
        }
    }
    Some((first, 1))
}

/// A number up to "nine hundred and ninety nine" (or "nineteen hundred").
fn below_scale(w: &[&str]) -> Option<(u64, usize)> {
    let (mut value, mut len) = below_100(w)?;
    if value > 0 && w.get(len) == Some(&"hundred") {
        value *= 100;
        len += 1;
        let and = usize::from(w.get(len) == Some(&"and"));
        if let Some((more, used)) = below_100(&w[len + and..]) {
            // "one hundred and five hundred" is two numbers.
            if more > 0 && w.get(len + and + used) != Some(&"hundred") {
                value += more;
                len += and + used;
            }
        }
    }
    Some((value, len))
}

fn cardinal(w: &[&str]) -> Option<(u64, usize)> {
    let (mut total, mut len, mut limit) = (0u64, 0, u64::MAX);
    loop {
        let and = usize::from(len > 0 && w.get(len) == Some(&"and"));
        let Some((value, used)) = below_scale(&w[len + and..]) else { break };
        let after = len + and + used;
        match w.get(after).and_then(|x| scale(x)).filter(|_| value > 0) {
            Some(s) if s < limit && and == 0 => {
                total = total.checked_add(value.checked_mul(s)?)?;
                len = after + 1;
                limit = s;
            }
            Some(_) => break,
            None if len > 0 && (value == 0 || (and == 1 && value >= 100)) => break,
            None => {
                total = total.checked_add(value)?;
                len = after;
                break;
            }
        }
    }
    (len > 0).then_some((total, len))
}

/// The number spoken at `i`, and how many tokens it takes.
fn parse_words(toks: &[Tok], i: usize) -> Option<(Num, usize)> {
    let prev = i.checked_sub(1).map(|p| &toks[p]);
    // The words up to the next punctuation mark.
    let mut run: Vec<&str> = Vec::new();
    for t in toks[i..].iter().take(16) {
        if !run.is_empty() && !t.lead.is_empty() {
            break;
        }
        run.push(&t.lower);
        if !t.tail.is_empty() {
            break;
        }
    }
    // "a hundred" is 100, but not in "half a hundred".
    if run[0] == "a" && run.get(1) == Some(&"hundred") && prev.is_none_or(|p| p.lower != "half") {
        run[0] = "one";
    }
    let prev_is = |list: &[&str]| prev.is_some_and(|p| p.tail.is_empty() && list.contains(&p.lower.as_str()));
    let (first, first_len) = below_100(&run)
        .or_else(|| ordinal_base(run[0]).map(|_| (0, 0)))?;

    // Ordinal: a cardinal whose last word is an ordinal.
    if let Some(k) = run.iter().position(|w| ordinal_base(w).is_some()) {
        let base = ordinal_base(run[k])?;
        let mut words = run[..k].to_vec();
        words.push(&base);
        // "a twenty second clip" is 20 seconds; "the twenty second" is 22nd.
        let duration = run[k] == "second"
            && k > 0
            && !(prev_is(&["the"]) || prev.is_some_and(|p| is_month(p) || is_weekday(p)));
        // "hundredth" alone has no value to multiply.
        if !duration {
            if let Some((v, used)) = cardinal(&words) {
                if used == k + 1 && v > 0 {
                    return Some((Num::Ordinal(v), used));
                }
            }
        }
    }
    if first_len == 0 {
        return None;
    }

    let oh = |w: &[&str]| {
        (w.first() == Some(&"oh"))
            .then(|| w.get(1).and_then(|x| small(x)).filter(|u| (1..10).contains(u)))
            .flatten()
            .map(|u| (u, 2))
    };
    // "nineteen eighty four", "at five thirty".
    let rest = &run[first_len..];
    if let Some((second, used)) = below_100(rest).filter(|(v, _)| *v >= 10).or_else(|| oh(rest)) {
        let len = first_len + used;
        let next = run.get(len).copied().unwrap_or("");
        let whole = next != "hundred" && scale(next).is_none();
        let am_pm = ["am", "pm", "a.m", "p.m"].contains(&next);
        if whole && (1..=12).contains(&first) && second < 60 && (am_pm || prev_is(&BEFORE_TIME)) {
            return Some((Num::Time(first, second), len));
        }
        if whole && (17..=20).contains(&first) {
            return Some((Num::Year(first * 100 + second), len));
        }
    }
    // "five five five one two three four".
    let single = |w: &&str| small(w).filter(|v| *v < 10).or((*w == "oh").then_some(0));
    let digits: String = run.iter().map_while(single).map(|d| d.to_string()).collect();
    if digits.len() >= 3 {
        let len = digits.len();
        return Some((Num::Digits(digits), len));
    }
    let (value, mut len) = cardinal(&run)?;
    // "three point one four", "three point twenty five".
    if run.get(len) == Some(&"point") {
        let after = &run[len + 1..];
        let mut decimals: String = after.iter().map_while(single).map(|d| d.to_string()).collect();
        let mut used = decimals.len();
        if used == 0 {
            if let Some((v, n)) = below_100(after) {
                (decimals, used) = (v.to_string(), n);
            }
        }
        if used > 0 {
            len += 1 + used;
            return Some((Num::Decimal(value, decimals), len));
        }
    }
    // "between one hundred and five" is two numbers.
    if prev_is(&["between"]) {
        if let Some(and) = run[..len].iter().position(|w| *w == "and") {
            return cardinal(&run[..and]).map(|(v, n)| (Num::Cardinal(v), n));
        }
    }
    Some((Num::Cardinal(value), len))
}

/// The number written in digits in `t`, if the whole token is one.
fn parse_digits(t: &Tok) -> Option<Num> {
    let s = t.core;
    // "-5" and ".5" are left alone, and so is "MP3".
    if t.lead.contains('\'') {
        return None;
    }
    for (sign, _, _) in CURRENCIES {
        if let Some(amount) = s.strip_prefix(sign) {
            return plain_number(amount).map(|n| Num::Unit(sign, Box::new(n), ""));
        }
    }
    if let Some(n) = s.strip_suffix('%') {
        return plain_number(n).map(|n| Num::Unit("", Box::new(n), "%"));
    }
    for (suffix, name) in [("am", "am"), ("pm", "pm"), ("AM", "AM"), ("PM", "PM")] {
        if let Some(n) = s.strip_suffix(suffix) {
            return clock(n)
                .or_else(|| plain_number(n))
                .map(|n| Num::Unit("", Box::new(n), name));
        }
    }
    for suffix in ["st", "nd", "rd", "th"] {
        if let Some(n) = s.strip_suffix(suffix) {
            return match plain_number(n)? {
                Num::Cardinal(v) if v > 0 => Some(Num::Ordinal(v)),
                _ => None,
            };
        }
    }
    // Phone numbers: "555-1234", "800-555-1234".
    let groups: Vec<&str> = s.split('-').collect();
    let sizes: Vec<usize> = groups.iter().map(|g| g.len()).collect();
    if (sizes == [3, 4] || sizes == [3, 3, 4]) && groups.iter().all(|g| all_digits(g)) {
        return Some(Num::Digits(groups.concat()));
    }
    clock(s).or_else(|| plain_number(s))
}

fn all_digits(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn clock(s: &str) -> Option<Num> {
    let (h, m) = s.split_once(':')?;
    if !all_digits(h) || !all_digits(m) || h.len() > 2 || m.len() != 2 {
        return None;
    }
    let (h, m) = (h.parse().ok()?, m.parse().ok()?);
    (h < 24 && m < 60).then_some(Num::Time(h, m))
}

/// "1500", "1,500", "3.5" or a long string of digits.
fn plain_number(s: &str) -> Option<Num> {
    let (whole, decimals) = match s.split_once('.') {
        Some((w, d)) => (w, Some(d)),
        None => (s, None),
    };
    let groups: Vec<&str> = whole.split(',').collect();
    let grouped = groups.len() > 1;
    if !groups.iter().all(|g| all_digits(g))
        || (grouped && (groups[0].len() > 3 || groups[1..].iter().any(|g| g.len() != 3)))
    {
        return None;
    }
    let joined = groups.concat();
    if let Some(d) = decimals {
        return all_digits(d).then(|| Some(Num::Decimal(joined.parse().ok()?, d.to_string())))?;
    }
    // Codes and phone numbers: read digit by digit.
    if !grouped && joined.len() > 1 && (joined.starts_with('0') || joined.len() >= 7) {
        return Some(Num::Digits(joined));
    }
    joined.parse().ok().filter(|v| *v < 1_000_000_000_000_000).map(Num::Cardinal)
}

fn is_month(t: &Tok) -> bool {
    // "may" and "march" are also verbs.
    MONTHS.contains(&t.lower.as_str())
        && (!["may", "march"].contains(&t.lower.as_str()) || t.core.starts_with('M'))
}

fn is_weekday(t: &Tok) -> bool {
    WEEKDAYS.contains(&t.lower.as_str())
}

/// Whether the number at `i..i + len` is a day of the month or a year.
fn is_date(toks: &[Tok], i: usize, len: usize, num: &Num, from_words: bool, after_date: bool) -> bool {
    let back = |n: usize| i.checked_sub(n).map(|p| &toks[p]);
    let open = toks[i + len - 1].tail.is_empty();
    let ahead = |n: usize| if open { toks.get(i + len + n) } else { None };
    let word = |t: Option<&Tok>, list: &[&str]| t.is_some_and(|t| list.contains(&t.lower.as_str()));
    let after_month = back(1).is_some_and(|t| is_month(t) && t.tail.is_empty());
    let before_month = ahead(0).is_some_and(is_month);
    match num {
        Num::Year(_) => true,
        Num::Ordinal(v @ 1..=31) => {
            let the = word(back(1), &["the"]);
            let named = |t: Option<&Tok>| t.is_some_and(|t| is_month(t) || is_weekday(t));
            let of_month = word(ahead(0), &["of"])
                && (ahead(1).is_some_and(is_month)
                    || (word(ahead(1), &["the", "this", "next", "last", "each", "every"])
                        && word(ahead(2), &["month"])));
            // "the first" alone is rarely a day; "the 1st" is.
            let alone = the
                && (*v > 3 || !from_words)
                && (ahead(0).is_none() || word(ahead(0), &AFTER_DAY));
            named(back(1)) || (the && named(back(2))) || of_month || before_month || alone
        }
        Num::Cardinal(1..=31) => {
            let counted = word(ahead(0), &["percent", "hundred", "thousand", "million", "billion"]);
            (after_month || before_month) && !counted
        }
        Num::Cardinal(1700..=2099) if !toks[i].core.contains(',') => {
            // The month may have a comma: "the 20th of March, 2026".
            back(1).is_some_and(is_month) || after_date || word(back(1), &BEFORE_YEAR)
        }
        _ => false,
    }
}

/// For a spoken number that reads better in words: how many tokens to leave.
fn keep_as_words(toks: &[Tok], i: usize, len: usize, num: &Num, date: bool) -> Option<usize> {
    let open = toks[i + len - 1].tail.is_empty();
    let ahead = |n: usize| {
        toks.get(i + len + n).filter(|_| open).map_or("", |t| t.lower.as_str())
    };
    let next = ahead(0);
    match num {
        // "the first time", "a second look".
        Num::Ordinal(1..=3) if !date => return Some(len),
        Num::Cardinal(1) => {
            let counted = scale(next).is_some()
                || ["percent", "am", "pm", "a.m", "p.m", "o'clock"].contains(&next)
                || (i > 0 && BEFORE_ONE.contains(&toks[i - 1].lower.as_str()));
            let fraction = ordinal_base(next).is_some() && next != "second";
            if !counted {
                return Some(len + usize::from(fraction));
            }
        }
        _ => {}
    }
    if !matches!(num, Num::Cardinal(_)) {
        return None;
    }
    if FRACTIONS_AND_PLURALS.contains(&next) {
        return Some(len + 1);
    }
    // "point five" with no number before it.
    if i > 0 && toks[i - 1].lower == "point" {
        return Some(len);
    }
    // "two and a half".
    if next == "and" && ahead(1) == "a" && ["half", "quarter"].contains(&ahead(2)) {
        return Some(len);
    }
    // "three or four hundred": "3 or 400" would change the meaning.
    if len == 1 && ["or", "to"].contains(&next) && small(ahead(1)).is_some() {
        let scaled = ahead(2) == "hundred" || scale(ahead(2)).is_some();
        if scaled && toks[i + len].tail.is_empty() && toks[i + len + 1].tail.is_empty() {
            return Some(len + 3);
        }
    }
    None
}

fn to_digits(num: &Num) -> String {
    match num {
        Num::Cardinal(v) => {
            // "3 million", not "3,000,000".
            for (name, s) in &SCALES[..3] {
                if v % s == 0 && (1..1000).contains(&(v / s)) {
                    return format!("{} {name}", v / s);
                }
            }
            group_digits(*v)
        }
        Num::Ordinal(v) => {
            let suffix = match (v % 100, v % 10) {
                (11..=13, _) => "th",
                (_, 1) => "st",
                (_, 2) => "nd",
                (_, 3) => "rd",
                _ => "th",
            };
            format!("{}{suffix}", group_digits(*v))
        }
        Num::Year(v) => v.to_string(),
        Num::Time(h, m) => format!("{h}:{m:02}"),
        Num::Digits(d) => d.clone(),
        Num::Decimal(v, d) => format!("{v}.{d}"),
        Num::Unit(before, n, after) => format!("{before}{}{after}", to_digits(n)),
    }
}

/// Commas from 10,000 up, so years and codes stay plain.
fn group_digits(v: u64) -> String {
    let plain = v.to_string();
    if v < 10_000 {
        return plain;
    }
    let mut out = String::new();
    for (i, c) in plain.chars().enumerate() {
        if i > 0 && (plain.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The words for a number in digits at `i`, and how many tokens they replace.
fn to_words(toks: &[Tok], i: usize, num: &Num, date: bool) -> (String, usize) {
    let words = match num {
        Num::Cardinal(v @ 1..=31) if date => ordinal_words(*v),
        Num::Cardinal(v) if date => year_words(*v),
        Num::Decimal(h @ 1..=12, m)
            if m.len() == 2
                && m.as_str() < "60"
                && i > 0
                && toks[i - 1].lower == "at" =>
        {
            // Parakeet writes "at 5.30" for a time.
            spell(&Num::Time(*h, m.parse().unwrap_or(0)))
        }
        Num::Unit(before, n, after) => {
            let mut words = spell(n);
            let mut len = 1;
            if *after == "%" {
                words.push_str(" percent");
            } else if !after.is_empty() {
                words = format!("{words} {after}");
            }
            if let Some((_, one, many)) = CURRENCIES.iter().find(|(sign, _, _)| sign == before) {
                // "$3.5 million" -> "three point five million dollars".
                let scale_word = toks
                    .get(i + 1)
                    .filter(|t| toks[i].tail.is_empty() && scale(&t.lower).is_some());
                if let Some(t) = scale_word {
                    words = format!("{words} {}", t.lower);
                    len = 2;
                }
                words = match &**n {
                    // "$5.25" -> "five dollars and twenty-five cents".
                    Num::Decimal(v, c) if len == 1 && c.len() == 2 => {
                        let unit = if *v == 1 { one } else { many };
                        let cents: u64 = c.parse().unwrap_or(0);
                        let coin = match (*before, cents) {
                            ("£", _) => "pence",
                            (_, 1) => "cent",
                            _ => "cents",
                        };
                        let whole = format!("{} {unit}", cardinal_words(*v));
                        if cents == 0 {
                            whole
                        } else {
                            format!("{whole} and {} {coin}", cardinal_words(cents))
                        }
                    }
                    Num::Cardinal(1) if len == 1 => format!("{words} {one}"),
                    _ => format!("{words} {many}"),
                };
            }
            return (words, len);
        }
        other => spell(other),
    };
    (words, 1)
}

fn spell(num: &Num) -> String {
    let each = |d: &str| {
        let names: Vec<&str> = d.bytes().map(|b| ONES[usize::from(b - b'0')]).collect();
        names.join(" ")
    };
    match num {
        // Said in pairs, year or not: "nineteen eighty-four".
        Num::Cardinal(v @ 1100..=1999) if v % 100 != 0 => year_words(*v),
        Num::Cardinal(v) => cardinal_words(*v),
        Num::Ordinal(v) => ordinal_words(*v),
        Num::Year(v) => year_words(*v),
        Num::Time(h, 0) => cardinal_words(*h),
        Num::Time(h, m @ 1..=9) => format!("{} oh {}", cardinal_words(*h), cardinal_words(*m)),
        Num::Time(h, m) => format!("{} {}", cardinal_words(*h), cardinal_words(*m)),
        Num::Digits(d) => each(d),
        Num::Decimal(v, d) => format!("{} point {}", cardinal_words(*v), each(d)),
        Num::Unit(_, n, _) => spell(n),
    }
}

fn cardinal_words(v: u64) -> String {
    let join = |head: String, rest: u64| {
        if rest == 0 { head } else { format!("{head} {}", cardinal_words(rest)) }
    };
    for (name, s) in SCALES {
        if v >= s {
            return join(format!("{} {name}", cardinal_words(v / s)), v % s);
        }
    }
    match v {
        0..=19 => ONES[v as usize].to_string(),
        20..=99 if v % 10 == 0 => TENS[(v / 10) as usize].to_string(),
        20..=99 => format!("{}-{}", TENS[(v / 10) as usize], ONES[(v % 10) as usize]),
        _ => join(format!("{} hundred", ONES[(v / 100) as usize]), v % 100),
    }
}

fn ordinal_words(v: u64) -> String {
    let words = cardinal_words(v);
    let at = words.rfind([' ', '-']).map_or(0, |p| p + 1);
    let (head, last) = words.split_at(at);
    let last = match ODD_ORDINALS.iter().find(|(_, base)| *base == last) {
        Some((ordinal, _)) => ordinal.to_string(),
        None => match last.strip_suffix('y') {
            Some(stem) => format!("{stem}ieth"),
            None => format!("{last}th"),
        },
    };
    format!("{head}{last}")
}

fn year_words(v: u64) -> String {
    let (century, rest) = (v / 100, v % 100);
    match (century, rest) {
        (20, 0..=9) => cardinal_words(v),
        (_, 0) => format!("{} hundred", cardinal_words(century)),
        (_, 1..=9) => format!("{} oh {}", cardinal_words(century), cardinal_words(rest)),
        _ => format!("{} {}", cardinal_words(century), cardinal_words(rest)),
    }
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    chars.next().map_or(String::new(), |c| c.to_uppercase().chain(chars).collect())
}

#[cfg(test)]
mod tests {
    use super::format_numbers;

    #[track_caller]
    fn check(numbers: bool, dates: bool, cases: &[(&str, &str)]) {
        for (input, want) in cases {
            assert_eq!(format_numbers(input, numbers, dates), *want, "input: {input}");
        }
    }

    #[test]
    fn on_writes_dates_in_digits() {
        check(true, true, &[
            ("See you on the twentieth.", "See you on the 20th."),
            ("the twentieth of December", "the 20th of December"),
            ("The twenty-first of May, please.", "The 21st of May, please."),
            ("January third works", "January 3rd works"),
            ("Friday the thirteenth", "Friday the 13th"),
            ("the first of the month", "the 1st of the month"),
            ("I was born on March fifth, nineteen eighty four.", "I was born on March 5th, 1984."),
            ("in twenty twenty six", "in 2026"),
            ("on the fifth and sixth of May", "on the 5th and 6th of May"),
            ("the December twenty second party", "the December 22nd party"),
        ]);
    }

    #[test]
    fn on_writes_numbers_in_digits() {
        check(true, true, &[
            ("There are three apples and seven oranges.", "There are 3 apples and 7 oranges."),
            ("Twenty-three servers, one hundred and five users", "23 servers, 105 users"),
            ("two thousand twenty six reasons", "2026 reasons"),
            ("twenty five thousand three hundred", "25,300"),
            ("three million people", "3 million people"),
            ("three point five million, twelve percent more", "3.5 million, 12% more"),
            ("version two point one", "version 2.1"),
            ("the twenty first century", "the 21st century"),
            ("meet at five thirty or at ten oh five", "meet at 5:30 or at 10:05"),
            ("call five five five one two three four", "call 5551234"),
            ("about a hundred of them", "about 100 of them"),
            ("between one hundred and two hundred", "between 100 and 200"),
            ("between one hundred and fifty", "between 100 and 50"),
            ("a twenty second clip", "a 20 second clip"),
            ("step one is done", "step 1 is done"),
            ("Meeting ten am tomorrow", "Meeting 10 am tomorrow"),
            ("one million two hundred thousand and five", "1,200,005"),
            ("ten to fifteen people", "10 to 15 people"),
            ("(four) \"five\" six!", "(4) \"5\" 6!"),
        ]);
    }

    #[test]
    fn on_leaves_words_that_are_not_counts() {
        for text in [
            "One of them is mine, and this one is yours.",
            "This is the first time. Give me a second. He came in second.",
            "two thirds of it, one fifth of it, two and a half",
            "three or four hundred people",
            "music of the nineteen nineties, point five",
            "a one-on-one meeting, no-one came",
            "You may go. Often, someone weighs the tenths.",
            "",
        ] {
            check(true, true, &[(text, text)]);
        }
    }

    #[test]
    fn off_writes_numbers_and_dates_in_words() {
        // Inputs as Parakeet v3 and Whisper wrote them for spoken clips, 2026-12-22.
        check(false, false, &[
            (
                "The meeting is on the 20th of December, and the next is January 3.",
                "The meeting is on the twentieth of December, and the next is January third.",
            ),
            ("I was born on March 5th, 1984.", "I was born on March fifth, nineteen eighty-four."),
            ("We have 23 servers and 105 users.", "We have twenty-three servers and one hundred five users."),
            (
                "It costs $3.5 million, or about 12% more.",
                "It costs three point five million dollars, or about twelve percent more.",
            ),
            ("Let's meet at 5.30, or maybe at 10 o'clock.", "Let's meet at five thirty, or maybe at ten o'clock."),
            ("Version 2.1 has 420 bugs.", "Version two point one has four hundred twenty bugs."),
            ("The 21st century started in 2001.", "The twenty-first century started in two thousand one."),
            ("My number is 555-1234.", "My number is five five five one two three four."),
            ("2026 reasons", "Two thousand twenty-six reasons"),
            ("It is $1 or $5.25 at 5:30pm", "It is one dollar or five dollars and twenty-five cents at five thirty pm"),
            ("a 5-year-old, 25,300 of them", "a five-year-old, twenty-five thousand three hundred of them"),
            ("Three apples on the twentieth.", "Three apples on the twentieth."),
        ]);
    }

    #[test]
    fn off_leaves_codes_alone() {
        let text = "Play the MP3 on 192.168.1.1, f16, 2026-12-22 and v2.0.1.";
        check(false, false, &[(text, text)]);
    }

    #[test]
    fn each_setting_works_alone() {
        let mixed = "We need three servers and 23 disks by the 20th of March, 2026, or the twentieth of May.";
        check(true, false, &[(
            mixed,
            "We need 3 servers and 23 disks by the twentieth of March, twenty twenty-six, or the twentieth of May.",
        )]);
        check(false, true, &[(
            mixed,
            "We need three servers and twenty-three disks by the 20th of March, 2026, or the 20th of May.",
        )]);
    }

    #[test]
    fn other_languages_stay_as_they_are() {
        for text in [
            "Tengo 23 servidores en la oficina.",
            "Ten dom jest na sprzedaż.",
            "Wir treffen uns um 8 Uhr.",
        ] {
            check(true, true, &[(text, text)]);
            check(false, false, &[(text, text)]);
        }
    }

    #[test]
    fn a_second_pass_changes_nothing_and_spacing_stays() {
        let once = format_numbers("On the fifth\nwe had  two hundred and six.\n", true, true);
        assert_eq!(once, "On the 5th\nwe had  206.\n");
        assert_eq!(format_numbers(&once, true, true), once);
    }
}

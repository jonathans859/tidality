//! Telling which TIDAL track a song found elsewhere is: normalizing titles and artists,
//! and scoring candidates.
//!
//! Pure functions, no network, so every rule here is unit-tested.

use crate::TrackItem;

use super::SongHit;

/// Below this, a candidate's title isn't the song's.
const MIN_TITLE: f64 = 0.8;
/// Below this, none of a candidate's artists is the song's.
const MIN_ARTIST: f64 = 0.75;
/// Below this overall (title and artist weighed, version penalties taken off), a
/// candidate is dropped rather than shown as a wrong match.
const MIN_SCORE: f64 = 0.8;
const TITLE_WEIGHT: f64 = 0.6;
const ARTIST_WEIGHT: f64 = 0.4;

/// Words that make a recording something other than the song as released. Found in a
/// candidate's title, version or album but not in the song's own title, they cost
/// `STRONG_PENALTY` or `MILD_PENALTY`. Phrases are matched as whole words, normalized.
const STRONG: [&str; 12] = [
    "karaoke",
    "tribute",
    "cover",
    "covers",
    "made famous",
    "in the style of",
    "originally performed",
    "lullaby",
    "lullabies",
    "8 bit",
    "instrumental",
    "backing track",
];
const MILD: [&str; 8] = ["live", "remix", "acoustic", "demo", "sped up", "slowed", "unplugged", "rehearsal"];
const STRONG_PENALTY: f64 = 0.25;
const MILD_PENALTY: f64 = 0.1;
const NOT_STREAMABLE_PENALTY: f64 = 0.05;

/// What after " - " in a title makes it a version note ("Song - Live at Wembley",
/// "Song - 2011 Remaster") rather than part of the name.
const VERSION_NOTES: [&str; 21] = [
    "live",
    "remaster",
    "remastered",
    "version",
    "edit",
    "mix",
    "remix",
    "mono",
    "stereo",
    "demo",
    "acoustic",
    "instrumental",
    "karaoke",
    "single",
    "radio",
    "bonus",
    "unplugged",
    "deluxe",
    "extended",
    "session",
    "take",
];

/// Lowercase, accents and ligatures folded, apostrophes dropped, everything else that
/// isn't a letter or digit made a space, spaces collapsed. "Über sieben Brücken mußt du
/// geh’n" and "uber sieben brucken musst du gehn" come out the same.
pub fn normalize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars().flat_map(char::to_lowercase) {
        match c {
            // Apostrophes join: "don't" is "dont", "geh’n" is "gehn".
            '\'' | '\u{2019}' | '\u{2018}' | '\u{00b4}' | '`' | '\u{02bc}' => {}
            '&' => out.push_str(" and "),
            c => match fold(c) {
                Some(s) => out.push_str(s),
                None if c.is_alphanumeric() => out.push(c),
                None => out.push(' '),
            },
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Latin letters with marks, as plain ones. Not a full Unicode decomposition: enough for
/// the European languages titles come in, without a table crate.
fn fold(c: char) -> Option<&'static str> {
    Some(match c {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'ā' | 'ă' | 'ą' => "a",
        'æ' => "ae",
        'ç' | 'ć' | 'č' => "c",
        'ď' | 'đ' => "d",
        'è' | 'é' | 'ê' | 'ë' | 'ē' | 'ė' | 'ę' | 'ě' => "e",
        'ğ' => "g",
        'ì' | 'í' | 'î' | 'ï' | 'ī' | 'ı' => "i",
        'ł' | 'ľ' => "l",
        'ñ' | 'ń' | 'ň' => "n",
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'ō' | 'ő' => "o",
        'œ' => "oe",
        'ř' => "r",
        'ś' | 'š' | 'ş' => "s",
        'ß' => "ss",
        'ť' | 'ţ' => "t",
        'ù' | 'ú' | 'û' | 'ü' | 'ū' | 'ů' | 'ű' => "u",
        'ý' | 'ÿ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        'þ' => "th",
        'ð' => "d",
        _ => return None,
    })
}

/// The title without what isn't its name: anything in brackets ("(Remastered)", "[feat.
/// X]"), a featured-artist tail ("feat. X", "ft. X", "featuring X"), and a version note
/// after " - ". Keeps the original letters, for a search query; [`title_key`] normalizes.
/// A bare "with" stays: it's in too many real titles ("Stay with Me").
pub fn strip_extras(title: &str) -> String {
    let mut out = String::with_capacity(title.len());
    let mut depth = 0usize;
    for c in title.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            c if depth == 0 => out.push(c),
            _ => {}
        }
    }
    let mut out = cut_featuring(&out).to_owned();
    // A " - " tail is cut only when it reads as a version note, so "Part I - The Beginning"
    // keeps its name.
    for dash in [" - ", " \u{2013} ", " \u{2014} "] {
        if let Some(at) = out.find(dash) {
            let tail = normalize(&out[at + dash.len()..]);
            let note = tail.split(' ').any(|w| VERSION_NOTES.contains(&w) || is_year(w));
            if note {
                out.truncate(at);
            }
        }
    }
    let trimmed = out.trim();
    // A title that's all brackets ("(Untitled)") keeps them rather than vanish.
    if trimmed.is_empty() { title.trim().to_owned() } else { trimmed.to_owned() }
}

fn is_year(word: &str) -> bool {
    word.len() == 4 && word.bytes().all(|b| b.is_ascii_digit()) && (word.starts_with("19") || word.starts_with("20"))
}

/// Cuts "feat. X", "ft. X" or "featuring X" (as whole words) and everything after.
fn cut_featuring(text: &str) -> &str {
    // ASCII lowercasing keeps every byte offset, and the words looked for are ASCII.
    let lower = text.to_ascii_lowercase();
    let mut cut = text.len();
    for word in ["feat.", "feat ", "ft.", "ft ", "featuring "] {
        let mut from = 0;
        while let Some(i) = lower[from..].find(word) {
            let at = from + i;
            let starts_word = at == 0 || !lower.as_bytes()[at - 1].is_ascii_alphanumeric();
            if starts_word {
                cut = cut.min(at);
                break;
            }
            from = at + word.len();
        }
    }
    &text[..cut]
}

/// The title as compared: extras stripped, then normalized.
pub fn title_key(title: &str) -> String {
    normalize(&strip_extras(title))
}

/// The artist names in a credit line, normalized, the whole line first and then each part
/// it splits into: "Simon & Garfunkel" gives "simon and garfunkel", "simon", "garfunkel".
pub fn artist_keys(credit: &str) -> Vec<String> {
    let whole = normalize(credit);
    if whole.is_empty() {
        return Vec::new();
    }
    let mut keys = vec![whole.clone()];
    let mut parts = vec![whole];
    // " x " last, once "feat" and the rest are gone, so "Lil Nas X feat. ..." keeps its X.
    for sep in [" feat ", " ft ", " featuring ", " with ", " vs ", " and ", " x "] {
        parts = parts.iter().flat_map(|p| p.split(sep).map(str::to_owned).collect::<Vec<_>>()).collect();
    }
    for p in parts {
        let p = p.trim().to_owned();
        if !p.is_empty() && !keys.contains(&p) {
            keys.push(p);
        }
    }
    keys
}

fn similarity(a: &str, b: &str) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    if a == b {
        return 1.0;
    }
    strsim::normalized_levenshtein(a, b)
}

/// How much `track` is the song in `hit`: 0 to 1, or `None` when it's too far off to show.
pub fn score(hit: &SongHit, track: &TrackItem) -> Option<f64> {
    let want_title = title_key(&hit.title);
    let title = similarity(&want_title, &title_key(&track.title));
    if title < MIN_TITLE {
        return None;
    }
    let wanted: Vec<String> = std::iter::once(hit.artist.as_str())
        .chain(hit.credits.iter().map(String::as_str))
        .flat_map(artist_keys)
        .collect();
    let mut have: Vec<String> = track.artists.iter().flat_map(|a| artist_keys(&a.name)).collect();
    // All of TIDAL's credits as one line, for a duo TIDAL lists as two artists.
    if track.artists.len() > 1 {
        let joined = track.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(" & ");
        have.push(normalize(&joined));
    }
    let artist = wanted.iter().flat_map(|w| have.iter().map(move |h| similarity(w, h))).fold(0.0, f64::max);
    if artist < MIN_ARTIST {
        return None;
    }
    // The song's own full title, so its own "(Remix)" or "(Live)" isn't held against a match.
    let total = TITLE_WEIGHT * title + ARTIST_WEIGHT * artist - penalty(&normalize(&hit.title), track);
    (total >= MIN_SCORE).then_some(total)
}

/// What a candidate loses for being a live, karaoke, cover... recording the song isn't.
fn penalty(song_title: &str, track: &TrackItem) -> f64 {
    let about = normalize(&format!(
        "{} {} {}",
        track.title,
        track.version.as_deref().unwrap_or(""),
        track.album.as_deref().unwrap_or("")
    ));
    let mut p = 0.0;
    if STRONG.iter().any(|w| has_phrase(&about, w) && !has_phrase(song_title, w)) {
        p += STRONG_PENALTY;
    }
    if MILD.iter().any(|w| has_phrase(&about, w) && !has_phrase(song_title, w)) {
        p += MILD_PENALTY;
    }
    if !track.streamable {
        p += NOT_STREAMABLE_PENALTY;
    }
    p
}

/// `phrase` occurs in `text` as whole words (both normalized).
fn has_phrase(text: &str, phrase: &str) -> bool {
    let padded = format!(" {text} ");
    padded.contains(&format!(" {phrase} "))
}

/// The best of `candidates` for `hit`, with its score. Ties go to the earlier candidate,
/// as TIDAL lists the likelier one first.
pub fn best_match<'a>(hit: &SongHit, candidates: &'a [TrackItem]) -> Option<(&'a TrackItem, f64)> {
    let mut best: Option<(&TrackItem, f64)> = None;
    for t in candidates {
        if let Some(s) = score(hit, t)
            && best.is_none_or(|(_, b)| s > b + f64::EPSILON)
        {
            best = Some((t, s));
        }
    }
    best
}

/// The same song as far as finding it on TIDAL goes: its title and main artist, compared.
pub fn same_song(a: &SongHit, b: &SongHit) -> bool {
    title_key(&a.title) == title_key(&b.title) && normalize(&a.artist) == normalize(&b.artist)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ArtistItem;

    fn hit(title: &str, artist: &str) -> SongHit {
        SongHit { title: title.to_owned(), artist: artist.to_owned(), credits: Vec::new(), year: None }
    }

    fn track(id: u64, title: &str, version: Option<&str>, artists: &[&str], album: &str) -> TrackItem {
        TrackItem {
            id,
            title: title.to_owned(),
            version: version.map(str::to_owned),
            artists: artists.iter().enumerate().map(|(i, a)| ArtistItem { id: i as u64 + 1, name: (*a).to_owned() }).collect(),
            album: Some(album.to_owned()),
            album_id: Some(id * 10),
            duration_secs: 200,
            track_number: None,
            hires: false,
            audio_quality: "LOSSLESS".to_owned(),
            explicit: false,
            streamable: true,
        }
    }

    #[test]
    fn normalize_folds_case_accents_and_punctuation() {
        assert_eq!(normalize("Über sieben Brücken mußt du geh’n"), "uber sieben brucken musst du gehn");
        assert_eq!(normalize("Über sieben Brücken musst du geh'n"), "uber sieben brucken musst du gehn");
        assert_eq!(normalize("  Don't  Stop   Me Now!! "), "dont stop me now");
        assert_eq!(normalize("Simon & Garfunkel"), "simon and garfunkel");
        assert_eq!(normalize("Beyoncé"), "beyonce");
        assert_eq!(normalize("Motörhead"), "motorhead");
        assert_eq!(normalize("Sigur Rós – Hoppípolla"), "sigur ros hoppipolla");
        // Other scripts stay as they are, lowercased.
        assert_eq!(normalize("Кино"), "кино");
        assert_eq!(normalize("紅蓮華"), "紅蓮華");
    }

    #[test]
    fn strip_extras_drops_brackets_featuring_and_version_notes() {
        assert_eq!(strip_extras("Bohemian Rhapsody (2011 Remaster)"), "Bohemian Rhapsody");
        assert_eq!(strip_extras("Bohemian Rhapsody - Remastered 2011"), "Bohemian Rhapsody");
        assert_eq!(strip_extras("Under Pressure - Live at Wembley"), "Under Pressure");
        assert_eq!(strip_extras("Stay [feat. Justin Bieber]"), "Stay");
        assert_eq!(strip_extras("Peaches (with Justin Bieber)"), "Peaches");
        assert_eq!(strip_extras("Señorita feat. Camila Cabello"), "Señorita");
        assert_eq!(strip_extras("Old Town Road ft. Billy Ray Cyrus"), "Old Town Road");
        assert_eq!(strip_extras("Old Town Road featuring Billy Ray Cyrus"), "Old Town Road");
        assert_eq!(strip_extras("Über 7 Brücken musst du geh’n (Version 2010)"), "Über 7 Brücken musst du geh’n");
        // Kept: part of the name.
        assert_eq!(strip_extras("Stay with Me"), "Stay with Me");
        assert_eq!(strip_extras("Shine On You Crazy Diamond - Parts I-V"), "Shine On You Crazy Diamond - Parts I-V");
        assert_eq!(strip_extras("Left Behind"), "Left Behind");
        assert_eq!(strip_extras("Daft Punk Is Playing at My House"), "Daft Punk Is Playing at My House");
        assert_eq!(strip_extras("(Untitled)"), "(Untitled)");
    }

    #[test]
    fn featured_words_only_as_whole_words() {
        // "ft" inside a word ("Craft", "Left") isn't a featuring.
        assert_eq!(strip_extras("Craft Beer"), "Craft Beer");
        assert_eq!(strip_extras("Defeat the Odds"), "Defeat the Odds");
    }

    #[test]
    fn artist_keys_split_credits() {
        assert_eq!(artist_keys("Simon & Garfunkel"), ["simon and garfunkel", "simon", "garfunkel"]);
        assert_eq!(artist_keys("The Muppets & Queen"), ["the muppets and queen", "the muppets", "queen"]);
        assert_eq!(artist_keys("Lil Nas X feat. Billy Ray Cyrus"), ["lil nas x feat billy ray cyrus", "lil nas x", "billy ray cyrus"]);
        assert!(artist_keys("").is_empty());
    }

    #[test]
    fn original_beats_remaster_title_noise_and_live() {
        let h = hit("Bohemian Rhapsody", "Queen");
        let tracks = [
            track(1, "Bohemian Rhapsody", Some("Live Aid"), &["Queen"], "Live Aid"),
            track(2, "Bohemian Rhapsody", Some("Remastered 2011"), &["Queen"], "A Night At The Opera (2011 Remaster)"),
            track(3, "Bohemian Rhapsody", None, &["Queen Tribute Band"], "Queen Karaoke Hits"),
        ];
        let (best, s) = best_match(&h, &tracks).expect("a match");
        assert_eq!(best.id, 2, "the album version, remastered, not live");
        assert!(s > 0.95);
        assert!(score(&h, &tracks[0]).unwrap() < s);
        assert!(score(&h, &tracks[2]).is_none(), "a tribute band isn't Queen");
    }

    #[test]
    fn genius_remaster_title_finds_the_plain_track() {
        let h = hit("Bohemian Rhapsody (2011 Remaster)", "Queen");
        let t = track(7, "Bohemian Rhapsody", None, &["Queen"], "A Night At The Opera");
        assert!(score(&h, &t).is_some());
        assert!(same_song(&h, &hit("Bohemian Rhapsody", "Queen")));
    }

    #[test]
    fn same_title_different_artist_is_not_a_match() {
        let h = hit("Bohemian Rhapsody", "Panic! at the Disco");
        let queen = track(1, "Bohemian Rhapsody", None, &["Queen"], "A Night At The Opera");
        let panic = track(2, "Bohemian Rhapsody", None, &["Panic! At The Disco"], "Suicide Squad");
        assert!(score(&h, &queen).is_none());
        assert_eq!(best_match(&h, &[queen, panic]).map(|(t, _)| t.id), Some(2));
        assert!(!same_song(&h, &hit("Bohemian Rhapsody", "Queen")));
    }

    #[test]
    fn featured_artists_on_either_side() {
        // Genius credits the featured artist in its line; TIDAL lists both artists.
        let mut h = hit("Old Town Road (Remix)", "Lil Nas X");
        h.credits.push("Lil Nas X & Billy Ray Cyrus".to_owned());
        let t = track(1, "Old Town Road (feat. Billy Ray Cyrus)", Some("Remix"), &["Lil Nas X", "Billy Ray Cyrus"], "7 EP");
        assert!(score(&h, &t).is_some());
        // The song's own "remix" isn't held against a remix.
        assert!(score(&h, &t).unwrap() > 0.95);
    }

    #[test]
    fn primary_artist_differs_from_the_credit_line() {
        // Genius: primary "The Muppets", credits "The Muppets & Queen"; TIDAL lists Queen.
        let mut h = hit("Bohemian Rhapsody", "The Muppets");
        h.credits.push("The Muppets & Queen".to_owned());
        let t = track(1, "Bohemian Rhapsody", None, &["The Muppets"], "Bohemian Rhapsody");
        assert!(score(&h, &t).is_some());
    }

    #[test]
    fn german_spellings_and_typography_match() {
        let h = hit("Über sieben Brücken mußt du geh’n", "Karat");
        let t = track(1, "Über sieben Brücken musst du geh'n", None, &["Karat"], "Albatros");
        assert!(score(&h, &t).unwrap() > 0.95);
        // A digit for the number word is close enough.
        let h = hit("Über 7 Brücken musst du geh’n (Version 2010)", "Peter Maffay");
        let t = track(2, "Über sieben Brücken musst du gehn", None, &["Peter Maffay"], "Tabaluga");
        assert!(score(&h, &t).is_some());
    }

    #[test]
    fn non_latin_titles_compare_as_they_are() {
        let h = hit("Группа крови", "Кино");
        let t = track(1, "Группа крови", None, &["Кино"], "Группа крови");
        assert!(score(&h, &t).unwrap() > 0.99);
        let other = track(2, "Звезда по имени Солнце", None, &["Кино"], "Звезда по имени Солнце");
        assert!(score(&h, &other).is_none());
    }

    #[test]
    fn karaoke_and_covers_lose_to_the_original() {
        let h = hit("Halo", "Beyoncé");
        let karaoke = track(1, "Halo", Some("Karaoke Version"), &["Beyonce"], "Karaoke Hits Vol. 3");
        let original = track(2, "Halo", None, &["Beyoncé"], "I Am... Sasha Fierce");
        let both = [karaoke.clone(), original];
        let (best, _) = best_match(&h, &both).unwrap();
        assert_eq!(best.id, 2);
        // Alone, the karaoke recording is too far off to be shown at all.
        assert!(score(&h, &karaoke).is_none());
    }

    #[test]
    fn a_different_song_is_dropped() {
        let h = hit("Yesterday", "The Beatles");
        let t = track(1, "Yesterday Once More", None, &["Carpenters"], "Now & Then");
        assert!(score(&h, &t).is_none());
        let t = track(2, "Hey Jude", None, &["The Beatles"], "1");
        assert!(score(&h, &t).is_none());
    }

    #[test]
    fn unplayable_tracks_rank_lower() {
        let h = hit("Halo", "Beyoncé");
        let mut gone = track(1, "Halo", None, &["Beyoncé"], "I Am... Sasha Fierce");
        gone.streamable = false;
        let ok = track(2, "Halo", None, &["Beyoncé"], "I Am... Sasha Fierce (Deluxe)");
        assert_eq!(best_match(&h, &[gone, ok]).map(|(t, _)| t.id), Some(2));
    }
}

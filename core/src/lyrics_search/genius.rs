//! Finding songs from a line of their lyrics through Genius' search.
//!
//! `GET https://genius.com/api/search/lyric?q=..&per_page=N`: the web site's own API, no
//! token, the call lyricsgenius' `search_lyrics()` makes. Only each hit's song metadata is
//! read (title, artists, release year). Every hit also carries the matched lyric lines in
//! `highlights`; those are never parsed, kept or logged.

use std::time::{Duration, Instant};

use serde::Deserialize;

use super::{BoxFuture, SongHit, SongSource, SourceError};

const ENDPOINT: &str = "https://genius.com/api/search/lyric";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const TIMEOUT: Duration = Duration::from_secs(8);
/// At most one request this often, however fast queries come.
const MIN_INTERVAL: Duration = Duration::from_secs(1);

pub struct Genius {
    http: reqwest::Client,
    /// When the last request went out. Held across the wait, so requests queue up.
    last: tokio::sync::Mutex<Option<Instant>>,
}

impl Genius {
    pub fn new() -> Result<Self, SourceError> {
        let http = reqwest::Client::builder()
            .user_agent(concat!("Tidality/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(TIMEOUT)
            .build()
            .map_err(|e| SourceError::Unreachable(e.to_string()))?;
        Ok(Self { http, last: tokio::sync::Mutex::new(None) })
    }

    async fn fetch(&self, snippet: &str, limit: usize) -> Result<Vec<SongHit>, SourceError> {
        let url = reqwest::Url::parse_with_params(ENDPOINT, &[("q", snippet), ("per_page", &limit.to_string())])
            .map_err(|e| SourceError::BadResponse(e.to_string()))?;
        let response = {
            let mut last = self.last.lock().await;
            if let Some(at) = *last {
                let wait = MIN_INTERVAL.saturating_sub(at.elapsed());
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
            }
            *last = Some(Instant::now());
            self.http.get(url).send().await.map_err(|e| SourceError::Unreachable(e.to_string()))?
        };
        let status = response.status();
        if status == reqwest::StatusCode::TOO_MANY_REQUESTS {
            return Err(SourceError::RateLimited);
        }
        if !status.is_success() {
            return Err(SourceError::BadResponse(format!("HTTP {}", status.as_u16())));
        }
        let body = response.bytes().await.map_err(|e| SourceError::Unreachable(e.to_string()))?;
        parse(&body, limit)
    }
}

impl SongSource for Genius {
    fn search<'a>(&'a self, snippet: &'a str, limit: usize) -> BoxFuture<'a, Result<Vec<SongHit>, SourceError>> {
        Box::pin(self.fetch(snippet, limit))
    }
}

// Only the fields read. Everything else, `highlights` included, is skipped unparsed.
#[derive(Deserialize)]
struct Envelope {
    response: Option<Response>,
}

#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    sections: Vec<Section>,
}

#[derive(Deserialize)]
struct Section {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    hits: Vec<Hit>,
}

#[derive(Deserialize)]
struct Hit {
    #[serde(rename = "type")]
    kind: Option<String>,
    result: Option<Song>,
}

#[derive(Deserialize)]
struct Song {
    title: Option<String>,
    artist_names: Option<String>,
    primary_artist: Option<Artist>,
    #[serde(default)]
    instrumental: bool,
    release_date_components: Option<DateParts>,
}

#[derive(Deserialize)]
struct Artist {
    name: Option<String>,
}

#[derive(Deserialize)]
struct DateParts {
    year: Option<u16>,
}

/// The songs in a `search/lyric` answer, in Genius' order, at most `limit`.
fn parse(body: &[u8], limit: usize) -> Result<Vec<SongHit>, SourceError> {
    let envelope: Envelope = serde_json::from_slice(body).map_err(|e| SourceError::BadResponse(e.to_string()))?;
    let response = envelope.response.ok_or_else(|| SourceError::BadResponse("no response field".to_owned()))?;
    Ok(response
        .sections
        .into_iter()
        .filter(|s| s.kind == "lyric")
        .flat_map(|s| s.hits)
        .filter(|h| h.kind.as_deref().is_none_or(|k| k == "song"))
        .filter_map(|h| h.result)
        // An instrumental can't be what a line of lyrics was looking for.
        .filter(|s| !s.instrumental)
        .filter_map(|s| {
            let title = s.title.filter(|t| !t.trim().is_empty())?;
            let artist = s.primary_artist.and_then(|a| a.name).or_else(|| s.artist_names.clone())?;
            let credits = s.artist_names.into_iter().filter(|c| *c != artist).collect();
            Some(SongHit { title, artist, credits, year: s.release_date_components.and_then(|d| d.year) })
        })
        .take(limit)
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shape of a real answer (2026-11), trimmed. The lyric lines in `highlights` are
    /// replaced: no lyrics are kept in the repository either.
    const ANSWER: &str = r#"{"meta":{"status":200},"response":{"sections":[{"type":"lyric","hits":[
        {"highlights":[{"property":"lyrics","value":"(omitted)","snippet":true,"ranges":[{"start":0,"end":2}]}],
         "index":"lyric","type":"song","matched_words":["x"],"nb_exact_words":5,"nb_typos":0,
         "result":{"_type":"song","id":1,"title":"Bohemian Rhapsody","artist_names":"Queen","featured_artists":[],
           "instrumental":false,"primary_artist":{"_type":"artist","id":563,"name":"Queen","url":"https://genius.com/artists/Queen"},
           "release_date_components":{"year":1975,"month":10,"day":31},"url":"https://genius.com/x"}},
        {"highlights":[],"index":"lyric","type":"song",
         "result":{"title":"Bohemian Rhapsody","artist_names":"The Muppets & Queen","instrumental":false,
           "primary_artist":{"name":"The Muppets"},"release_date_components":{"year":2009,"month":11,"day":23}}},
        {"highlights":[],"index":"lyric","type":"song",
         "result":{"title":"Bohemian Rhapsody","artist_names":"G4","primary_artist":{"name":"G4"},"release_date_components":null}},
        {"highlights":[],"index":"lyric","type":"song",
         "result":{"title":"Bohemian Rhapsody (Instrumental)","artist_names":"Somebody","instrumental":true,"primary_artist":{"name":"Somebody"}}},
        {"highlights":[],"index":"lyric","type":"song","result":{"title":"","primary_artist":{"name":"Nobody"}}}
    ]}]}}"#;

    #[test]
    fn reads_the_songs_and_nothing_else() {
        let hits = parse(ANSWER.as_bytes(), 10).unwrap();
        assert_eq!(hits.len(), 3, "the instrumental and the untitled one are left out");
        assert_eq!(hits[0], SongHit { title: "Bohemian Rhapsody".into(), artist: "Queen".into(), credits: vec![], year: Some(1975) });
        assert_eq!(hits[1].artist, "The Muppets");
        assert_eq!(hits[1].credits, ["The Muppets & Queen"]);
        assert_eq!(hits[2].year, None);
    }

    #[test]
    fn keeps_to_the_limit() {
        assert_eq!(parse(ANSWER.as_bytes(), 2).unwrap().len(), 2);
    }

    #[test]
    fn other_sections_are_ignored() {
        let multi = r#"{"response":{"sections":[
            {"type":"top_hit","hits":[{"type":"song","result":{"title":"A","primary_artist":{"name":"B"}}}]},
            {"type":"artist","hits":[{"type":"artist","result":{"name":"Queen"}}]},
            {"type":"lyric","hits":[{"type":"song","result":{"title":"C","primary_artist":{"name":"D"}}}]}
        ]}}"#;
        let hits = parse(multi.as_bytes(), 5).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].title, "C");
    }

    #[test]
    fn broken_answers_are_errors_not_panics() {
        assert!(matches!(parse(b"<html>Cloudflare</html>", 5), Err(SourceError::BadResponse(_))));
        assert!(matches!(parse(br#"{"meta":{"status":500}}"#, 5), Err(SourceError::BadResponse(_))));
        assert_eq!(parse(br#"{"response":{"sections":[]}}"#, 5).unwrap(), vec![]);
        // Missing pieces inside a hit just drop that hit.
        assert_eq!(parse(br#"{"response":{"sections":[{"type":"lyric","hits":[{"type":"song"}]}]}}"#, 5).unwrap(), vec![]);
    }
}

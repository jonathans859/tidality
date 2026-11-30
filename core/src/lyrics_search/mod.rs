//! Searching by lyrics, which TIDAL itself can't do: ask a service that can for the songs
//! a line of lyrics belongs to, then find each song on TIDAL with a normal search.
//!
//! The service sits behind [`SongSource`] (Genius for now, see [`genius`]) and TIDAL
//! behind [`TrackFinder`], so both can be swapped, and are mocked in the tests.

pub mod genius;
pub mod matching;

use std::collections::{HashMap, HashSet, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use crate::TrackItem;

/// Songs asked of the source per search.
pub const SONGS_PER_SEARCH: usize = 5;
/// TIDAL tracks looked at per song.
pub const CANDIDATES_PER_SONG: u32 = 10;
/// Searches remembered, oldest forgotten first.
const CACHE_SIZE: usize = 100;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// A song a lyrics service found. Metadata only: never the lyrics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SongHit {
    pub title: String,
    /// The main artist.
    pub artist: String,
    /// Other credit lines naming it, such as "The Muppets & Queen".
    pub credits: Vec<String>,
    pub year: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SourceError {
    /// No answer: offline, timed out, refused.
    Unreachable(String),
    /// The service asks for fewer requests (HTTP 429).
    RateLimited,
    /// An answer that isn't what was expected.
    BadResponse(String),
}

/// Somewhere that finds songs from a line of their lyrics.
pub trait SongSource: Send + Sync {
    fn search<'a>(&'a self, snippet: &'a str, limit: usize) -> BoxFuture<'a, Result<Vec<SongHit>, SourceError>>;
}

/// TIDAL's track search, as this module needs it. The error is for logs.
pub trait TrackFinder: Send + Sync {
    fn find<'a>(&'a self, query: &'a str) -> BoxFuture<'a, Result<Vec<TrackItem>, String>>;
}

/// Where a match came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LyricsOrigin {
    Genius,
}

/// A TIDAL track found by its lyrics.
#[derive(Debug, Clone, PartialEq)]
pub struct LyricsHit {
    pub track: TrackItem,
    pub origin: LyricsOrigin,
    /// How sure the match is, from the threshold up to 1.
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LyricsSearchFailure {
    /// The lookup online is turned off in the settings, and there's nothing else to search.
    OnlineOff,
    SourceUnreachable(String),
    SourceRateLimited,
    SourceBadResponse(String),
    /// Every TIDAL search for the songs found failed.
    Tidal(String),
}

impl From<SourceError> for LyricsSearchFailure {
    fn from(e: SourceError) -> Self {
        match e {
            SourceError::Unreachable(d) => Self::SourceUnreachable(d),
            SourceError::RateLimited => Self::SourceRateLimited,
            SourceError::BadResponse(d) => Self::SourceBadResponse(d),
        }
    }
}

/// Runs lyrics searches, remembering recent ones.
pub struct LyricsSearcher {
    source: Arc<dyn SongSource>,
    origin: LyricsOrigin,
    cache: Mutex<Cache>,
}

#[derive(Default)]
struct Cache {
    hits: HashMap<String, Vec<LyricsHit>>,
    order: VecDeque<String>,
}

impl LyricsSearcher {
    pub fn new(source: Arc<dyn SongSource>, origin: LyricsOrigin) -> Self {
        Self { source, origin, cache: Mutex::new(Cache::default()) }
    }

    /// The TIDAL tracks `query`'s lyrics belong to, best first as the source ranks the
    /// songs, each track once. Empty when nothing matched well enough.
    pub async fn search(&self, query: &str, finder: Arc<dyn TrackFinder>) -> Result<Vec<LyricsHit>, LyricsSearchFailure> {
        let key = cache_key(query);
        if let Some(hits) = self.cached(&key) {
            tracing::debug!("lyrics search {key:?}: from the cache");
            return Ok(hits);
        }
        let songs = self.source.search(query, SONGS_PER_SEARCH).await?;
        // A song listed twice (the original and a remaster) costs one TIDAL search.
        let mut unique: Vec<SongHit> = Vec::new();
        for song in songs {
            if !unique.iter().any(|u| matching::same_song(u, &song)) {
                unique.push(song);
            }
        }
        tracing::debug!("lyrics search: {} songs to look for", unique.len());

        let mut lookups = tokio::task::JoinSet::new();
        for (i, song) in unique.iter().enumerate() {
            let finder = finder.clone();
            let query = format!("{} {}", song.artist, matching::strip_extras(&song.title));
            lookups.spawn(async move { (i, finder.find(&query).await) });
        }
        let mut found: Vec<Option<(TrackItem, f64)>> = vec![None; unique.len()];
        let mut errors = Vec::new();
        while let Some(joined) = lookups.join_next().await {
            let Ok((i, result)) = joined else { continue };
            match result {
                Ok(candidates) => {
                    let best = matching::best_match(&unique[i], &candidates);
                    if best.is_none() {
                        tracing::debug!("lyrics search: no TIDAL match for song {i}");
                    }
                    found[i] = best.map(|(t, s)| (t.clone(), s));
                }
                Err(e) => errors.push(e),
            }
        }
        if !errors.is_empty() && errors.len() == unique.len() {
            // Nothing to show, and nothing to remember: the next try may work.
            return Err(LyricsSearchFailure::Tidal(errors.swap_remove(0)));
        }
        let mut seen = HashSet::new();
        let hits: Vec<LyricsHit> = found
            .into_iter()
            .flatten()
            .filter(|(t, _)| seen.insert(t.id))
            .map(|(track, score)| LyricsHit { track, origin: self.origin, score })
            .collect();
        if errors.is_empty() {
            self.remember(key, hits.clone());
        }
        Ok(hits)
    }

    fn cached(&self, key: &str) -> Option<Vec<LyricsHit>> {
        self.cache.lock().ok()?.hits.get(key).cloned()
    }

    fn remember(&self, key: String, hits: Vec<LyricsHit>) {
        let Ok(mut cache) = self.cache.lock() else { return };
        if cache.hits.insert(key.clone(), hits).is_none() {
            cache.order.push_back(key);
        }
        while cache.order.len() > CACHE_SIZE {
            if let Some(old) = cache.order.pop_front() {
                cache.hits.remove(&old);
            }
        }
    }
}

/// Queries that differ only in case, spacing and punctuation are the same search.
fn cache_key(query: &str) -> String {
    matching::normalize(query)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::ArtistItem;

    struct FakeSource {
        answer: Result<Vec<SongHit>, SourceError>,
        calls: AtomicUsize,
    }

    impl SongSource for FakeSource {
        fn search<'a>(&'a self, _: &'a str, limit: usize) -> BoxFuture<'a, Result<Vec<SongHit>, SourceError>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            let answer = self.answer.clone().map(|mut v| {
                v.truncate(limit);
                v
            });
            Box::pin(async move { answer })
        }
    }

    /// Answers each query from a table; queries not in it fail.
    struct FakeTidal {
        tracks: Vec<(&'static str, Vec<TrackItem>)>,
        queries: Mutex<Vec<String>>,
    }

    impl TrackFinder for FakeTidal {
        fn find<'a>(&'a self, query: &'a str) -> BoxFuture<'a, Result<Vec<TrackItem>, String>> {
            self.queries.lock().unwrap().push(query.to_owned());
            let answer = self
                .tracks
                .iter()
                .find(|(q, _)| *q == query)
                .map(|(_, t)| t.clone())
                .ok_or_else(|| format!("no such query: {query}"));
            Box::pin(async move { answer })
        }
    }

    fn song(title: &str, artist: &str) -> SongHit {
        SongHit { title: title.into(), artist: artist.into(), credits: vec![], year: None }
    }

    fn track(id: u64, title: &str, artist: &str) -> TrackItem {
        TrackItem {
            id,
            title: title.into(),
            version: None,
            artists: vec![ArtistItem { id: 1, name: artist.into() }],
            album: Some(format!("Album {id}")),
            album_id: Some(id),
            duration_secs: 180,
            track_number: None,
            hires: false,
            audio_quality: "LOSSLESS".into(),
            explicit: false,
            streamable: true,
        }
    }

    fn searcher(answer: Result<Vec<SongHit>, SourceError>) -> (LyricsSearcher, Arc<FakeSource>) {
        let source = Arc::new(FakeSource { answer, calls: AtomicUsize::new(0) });
        (LyricsSearcher::new(source.clone(), LyricsOrigin::Genius), source)
    }

    fn tidal(tracks: Vec<(&'static str, Vec<TrackItem>)>) -> Arc<FakeTidal> {
        Arc::new(FakeTidal { tracks, queries: Mutex::new(Vec::new()) })
    }

    #[tokio::test]
    async fn finds_merges_and_keeps_the_sources_order() {
        let (s, _) = searcher(Ok(vec![
            song("Bohemian Rhapsody", "Queen"),
            song("Bohemian Rhapsody", "Panic! at the Disco"),
            song("Bohemian Rhapsody (2011 Remaster)", "Queen"),
            song("Bohemian Rhapsody", "G4"),
        ]));
        let t = tidal(vec![
            ("Queen Bohemian Rhapsody", vec![track(1, "Bohemian Rhapsody", "Queen")]),
            ("Panic! at the Disco Bohemian Rhapsody", vec![track(2, "Bohemian Rhapsody", "Panic! At The Disco")]),
            // TIDAL has only Queen's for G4's: dropped, not shown as G4's.
            ("G4 Bohemian Rhapsody", vec![track(1, "Bohemian Rhapsody", "Queen")]),
        ]);
        let hits = s.search("is this the real life", t.clone()).await.unwrap();
        assert_eq!(hits.iter().map(|h| h.track.id).collect::<Vec<_>>(), [1, 2]);
        assert!(hits.iter().all(|h| h.origin == LyricsOrigin::Genius));
        assert_eq!(t.queries.lock().unwrap().len(), 3, "the remaster cost no search of its own");
    }

    #[tokio::test]
    async fn the_same_track_twice_is_listed_once() {
        let (s, _) = searcher(Ok(vec![song("Halo", "Beyoncé"), song("Halo", "Beyonce")]));
        // Normalized alike, so one search; even if not, the track would be listed once.
        let t = tidal(vec![("Beyoncé Halo", vec![track(5, "Halo", "Beyoncé")])]);
        let hits = s.search("remember those walls", t).await.unwrap();
        assert_eq!(hits.len(), 1);
    }

    #[tokio::test]
    async fn remembers_a_search() {
        let (s, source) = searcher(Ok(vec![song("Halo", "Beyoncé")]));
        let t = tidal(vec![("Beyoncé Halo", vec![track(5, "Halo", "Beyoncé")])]);
        let first = s.search("Remember those walls I built", t.clone()).await.unwrap();
        let again = s.search("  remember those walls, I built! ", t.clone()).await.unwrap();
        assert_eq!(first, again);
        assert_eq!(source.calls.load(Ordering::SeqCst), 1);
        assert_eq!(t.queries.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn source_errors_come_through() {
        for (error, failure) in [
            (SourceError::Unreachable("timed out".into()), LyricsSearchFailure::SourceUnreachable("timed out".into())),
            (SourceError::RateLimited, LyricsSearchFailure::SourceRateLimited),
            (SourceError::BadResponse("HTTP 500".into()), LyricsSearchFailure::SourceBadResponse("HTTP 500".into())),
        ] {
            let (s, source) = searcher(Err(error));
            assert_eq!(s.search("x", tidal(vec![])).await, Err(failure));
            // A failure isn't remembered.
            let _ = s.search("x", tidal(vec![])).await;
            assert_eq!(source.calls.load(Ordering::SeqCst), 2);
        }
    }

    #[tokio::test]
    async fn tidal_failing_for_every_song_is_a_failure() {
        let (s, _) = searcher(Ok(vec![song("Halo", "Beyoncé"), song("Hello", "Adele")]));
        let result = s.search("x", tidal(vec![])).await;
        assert!(matches!(result, Err(LyricsSearchFailure::Tidal(_))));
    }

    #[tokio::test]
    async fn tidal_failing_for_some_songs_still_shows_the_rest_unremembered() {
        let (s, source) = searcher(Ok(vec![song("Halo", "Beyoncé"), song("Hello", "Adele")]));
        let t = tidal(vec![("Adele Hello", vec![track(9, "Hello", "Adele")])]);
        let hits = s.search("x", t.clone()).await.unwrap();
        assert_eq!(hits.iter().map(|h| h.track.id).collect::<Vec<_>>(), [9]);
        let _ = s.search("x", t).await;
        assert_eq!(source.calls.load(Ordering::SeqCst), 2, "a partial answer is asked again");
    }

    #[tokio::test]
    async fn nothing_found_is_an_empty_answer() {
        let (s, _) = searcher(Ok(vec![]));
        assert_eq!(s.search("nothing like this", tidal(vec![])).await, Ok(vec![]));
        let (s, _) = searcher(Ok(vec![song("Obscure Song", "Unknown Band")]));
        let t = tidal(vec![("Unknown Band Obscure Song", vec![track(3, "Something Else", "Other Band")])]);
        assert_eq!(s.search("x", t).await, Ok(vec![]));
    }

    #[tokio::test]
    async fn searches_tidal_without_the_title_extras() {
        let (s, _) = searcher(Ok(vec![song("Stay (feat. Justin Bieber)", "The Kid LAROI")]));
        let t = tidal(vec![("The Kid LAROI Stay", vec![track(4, "Stay (with Justin Bieber)", "The Kid LAROI")])]);
        let hits = s.search("x", t.clone()).await.unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(t.queries.lock().unwrap()[0], "The Kid LAROI Stay");
    }

    #[test]
    fn cache_forgets_the_oldest() {
        let (s, _) = searcher(Ok(vec![]));
        for i in 0..=CACHE_SIZE {
            s.remember(format!("q{i}"), vec![]);
        }
        assert!(s.cached("q0").is_none());
        assert!(s.cached(&format!("q{CACHE_SIZE}")).is_some());
        assert_eq!(s.cache.lock().unwrap().hits.len(), CACHE_SIZE);
    }
}

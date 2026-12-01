//! Reading tidal.com links: what a shared link points to.

/// Something a link points to that Tidality can open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Link {
    Track(u64),
    Album(u64),
    Artist(u64),
    Playlist(String),
    Mix(String),
}

impl Link {
    /// The tidal.com address, as TIDAL's apps and web player open it.
    pub fn url(&self) -> String {
        match self {
            Link::Track(id) => format!("https://tidal.com/browse/track/{id}"),
            Link::Album(id) => format!("https://tidal.com/browse/album/{id}"),
            Link::Artist(id) => format!("https://tidal.com/browse/artist/{id}"),
            Link::Playlist(uuid) => format!("https://tidal.com/browse/playlist/{uuid}"),
            Link::Mix(id) => format!("https://tidal.com/browse/mix/{id}"),
        }
    }
}

/// Reads `https://tidal.com/browse/album/123`, `https://listen.tidal.com/track/456`,
/// `https://tidal.com/track/456/u`, `tidal://playlist/<uuid>` and the like. `None` for
/// anything else, videos included.
pub fn parse(text: &str) -> Option<Link> {
    let text = text.trim();
    let rest = if let Some(rest) = strip_prefix_ignore_case(text, "tidal://") {
        rest
    } else {
        let rest = strip_prefix_ignore_case(text, "https://")
            .or_else(|| strip_prefix_ignore_case(text, "http://"))
            .unwrap_or(text);
        let (host, path) = rest.split_once('/')?;
        let host = host.to_ascii_lowercase();
        if host != "tidal.com" && !host.ends_with(".tidal.com") {
            return None;
        }
        path
    };
    let path = rest.split(['?', '#']).next().unwrap_or("");
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
    let id_after = |kind: &str| {
        parts.windows(2).find(|w| w[0].eq_ignore_ascii_case(kind)).map(|w| w[1])
    };
    // "album/1/track/2" is the track.
    if let Some(id) = id_after("track") {
        return id.parse().ok().map(Link::Track);
    }
    if let Some(id) = id_after("album") {
        return id.parse().ok().map(Link::Album);
    }
    if let Some(id) = id_after("artist") {
        return id.parse().ok().map(Link::Artist);
    }
    if let Some(id) = id_after("playlist") {
        let ok = id.len() >= 32 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-');
        return ok.then(|| Link::Playlist(id.to_ascii_lowercase()));
    }
    if let Some(id) = id_after("mix") {
        return id.bytes().all(|b| b.is_ascii_alphanumeric()).then(|| Link::Mix(id.to_owned()));
    }
    None
}

/// Whether `text` is a TIDAL address at all, opened or not: a video link is one, but
/// shouldn't be searched for as words.
pub fn is_tidal_address(text: &str) -> bool {
    let lower = text.trim().to_ascii_lowercase();
    lower.starts_with("tidal://")
        || ["https://", "http://", ""].iter().any(|scheme| {
            lower.strip_prefix(scheme).and_then(|rest| rest.split_once('/')).is_some_and(|(host, _)| {
                host == "tidal.com" || host.ends_with(".tidal.com")
            })
        })
}

fn strip_prefix_ignore_case<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let head = text.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix).then(|| &text[prefix.len()..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_usual_forms() {
        assert_eq!(parse("https://tidal.com/browse/track/77724039"), Some(Link::Track(77724039)));
        assert_eq!(parse("https://tidal.com/track/77724039/u"), Some(Link::Track(77724039)));
        assert_eq!(parse("https://listen.tidal.com/album/77724036"), Some(Link::Album(77724036)));
        assert_eq!(parse(" http://www.tidal.com/browse/artist/4236852?u "), Some(Link::Artist(4236852)));
        assert_eq!(parse("https://tidal.com/album/77724036/track/77724039"), Some(Link::Track(77724039)));
        assert_eq!(
            parse("https://tidal.com/browse/playlist/34C543C9-BB74-4B79-91A8-FEB6D815F43C"),
            Some(Link::Playlist("34c543c9-bb74-4b79-91a8-feb6d815f43c".into()))
        );
        assert_eq!(parse("tidal://mix/001801b882804f47fd00b4ac1be3a2"), Some(Link::Mix("001801b882804f47fd00b4ac1be3a2".into())));
    }

    #[test]
    fn addresses_read_back() {
        for link in [
            Link::Track(77724039),
            Link::Album(77724036),
            Link::Artist(4236852),
            Link::Playlist("34c543c9-bb74-4b79-91a8-feb6d815f43c".into()),
            Link::Mix("001801b882804f47fd00b4ac1be3a2".into()),
        ] {
            assert_eq!(parse(&link.url()), Some(link));
        }
    }

    #[test]
    fn leaves_the_rest() {
        assert_eq!(parse("Voces8"), None);
        assert_eq!(parse("https://example.com/browse/track/1"), None);
        assert_eq!(parse("https://nottidal.com/track/1"), None);
        assert_eq!(parse("https://tidal.com/browse/video/224275076"), None);
        assert_eq!(parse("https://tidal.com/browse/track/abc"), None);
        assert_eq!(parse("https://tidal.com/"), None);
        assert!(is_tidal_address("https://tidal.com/browse/video/224275076"));
        assert!(is_tidal_address("listen.tidal.com/x"));
        assert!(!is_tidal_address("Voces8 tidal.com"));
        assert!(!is_tidal_address("https://nottidal.com/track/1"));
    }
}

//! Discovery: TIDAL's personal home feed, its editorial pages (Explore, genres, moods, an
//! artist's page), mixes and radio, and what a tidal.com link points to.
//!
//! Pages are read when the user opens them, one request each.
//!
//! The page API answers in loose JSON, and tidlers' typed home feed rejects an item when
//! one of its many fields is missing (it then becomes `Unknown`). So items are read from
//! JSON here, through a few fields each, and the typed feed is turned back into JSON to
//! go the same way.

use serde_json::Value;
use tidlers::TidalError;
use tidlers::client::models::home::HomeItem;

use crate::catalog::{
    self, AlbumItem, ArtistItem, Container, Entry, MixItem, Page, PageLink, PageRef, PlaylistItem, RadioSeed, Section,
    TrackItem,
};
use crate::links::Link;
use crate::session::{Session, track_item};

/// How many sections the home feed is asked for.
const HOME_SECTIONS: u32 = 20;

/// What a link turned out to be.
#[derive(Debug, Clone)]
pub enum Resolved {
    Container(Container),
    Track(TrackItem),
    Artist(ArtistItem),
}

impl Session {
    pub async fn page(&self, page: &PageRef) -> Result<Page, TidalError> {
        match page {
            PageRef::Home => self.home().await,
            PageRef::Path(path) => self.page_at(path).await,
            PageRef::Artist(artist) => {
                let mut page = self.page_at(&format!("artist?artistId={}", artist.id)).await?;
                if page.title.is_empty() {
                    page.title = artist.name.clone();
                }
                // Opened from a link, the artist comes without a name: the page has it.
                let name = if artist.name.is_empty() { page.title.clone() } else { artist.name.clone() };
                page.artist = Some(ArtistItem { id: artist.id, name });
                Ok(page)
            }
            PageRef::Releases => self.releases().await,
            PageRef::Folder(folder) => {
                let entries = self.playlist_folder(&folder.id).await?;
                let sections = if entries.is_empty() {
                    Vec::new()
                } else {
                    vec![Section { title: folder.name.clone(), entries, more: None }]
                };
                Ok(Page { title: folder.name.clone(), sections, bio: None, artist: None })
            }
        }
    }

    async fn releases(&self) -> Result<Page, TidalError> {
        let feed = self.client.get_activity_feed_raw().await?;
        // tidlers' own reading of it keeps one artist and drops the ids, so read JSON.
        let entries = to_values(&feed.activities)
            .iter()
            .filter_map(|a| {
                let a = a.get("followableActivity")?;
                match a.get("activityType")?.as_str()? {
                    "NEW_ALBUM_RELEASE" => album_of(a.get("album")?).map(Entry::Album),
                    "NEW_HISTORY_MIX" => mix_of(a.get("historyMix")?).map(Entry::Mix),
                    _ => None,
                }
            })
            .collect::<Vec<_>>();
        let sections = if entries.is_empty() {
            Vec::new()
        } else {
            vec![Section { title: String::new(), entries, more: None }]
        };
        Ok(Page { title: String::new(), sections, bio: None, artist: None })
    }

    async fn home(&self) -> Result<Page, TidalError> {
        let feed = self.client.get_home_feed(HOME_SECTIONS).await?;
        let me = self.user_id();
        let mut sections = Vec::new();
        for item in feed.items {
            // Its "view all" pages are on an API tidlers doesn't reach, so no `more`.
            let (title, items) = match item {
                HomeItem::HomeShortcutList { inner } => (inner.title, to_values(&inner.items)),
                HomeItem::HomeHorizontalList { inner } => (inner.title, to_values(&inner.items)),
                HomeItem::HomeHorizontalListWithContext { inner } => (inner.title, to_values(&inner.items)),
                HomeItem::HomeVerticalListCard { inner } => (inner.title, to_values(&inner.items)),
                HomeItem::HomeTrackList { inner } => (inner.title, to_values(&inner.items)),
            };
            let entries: Vec<Entry> =
                items.iter().filter_map(|v| typed_entry(v.get("type")?.as_str()?, &v["data"], me)).collect();
            if !entries.is_empty() {
                sections.push(Section { title, entries, more: None });
            }
        }
        Ok(Page { title: String::new(), sections, bio: None, artist: None })
    }

    async fn page_at(&self, path: &str) -> Result<Page, TidalError> {
        let slug = path.trim_start_matches('/').trim_start_matches("v1/").trim_start_matches("pages/");
        let page = self.client.get_page(slug).await?;
        let me = self.user_id();
        let mut sections = Vec::new();
        let mut bio = None;
        for module in page.rows.iter().flat_map(|r| &r.modules) {
            if module.page_type == "ARTIST_HEADER" {
                bio = module.extra.get("bio").and_then(|b| b["text"].as_str()).map(plain_bio).filter(|b| !b.is_empty());
            }
            let paged = module.paged_list.as_ref();
            let items = module.items.as_ref().or_else(|| paged.and_then(|l| l.items.as_ref()));
            let Some(items) = items else { continue };
            let kind = module.page_type.as_str();
            let entries: Vec<Entry> = items
                .iter()
                .filter_map(|v| match kind {
                    "TRACK_LIST" => track_of(v).map(Entry::Track),
                    "ALBUM_LIST" => album_of(v).map(Entry::Album),
                    "ARTIST_LIST" => artist_of(v).map(Entry::Artist),
                    "PLAYLIST_LIST" => playlist_of(v, me).map(Entry::Playlist),
                    "MIX_LIST" => mix_of(v).map(Entry::Mix),
                    "MIXED_TYPES_LIST" => typed_entry(v.get("type")?.as_str()?, &v["item"], me),
                    "PAGE_LINKS" | "PAGE_LINKS_CLOUD" => link_of(v).map(Entry::Page),
                    // Videos, headers, promotions, credits.
                    _ => None,
                })
                .collect();
            if entries.is_empty() {
                continue;
            }
            let total = paged.and_then(|l| l.total_number_of_items).map_or(entries.len(), |t| t as usize);
            let more = module
                .show_more
                .as_ref()
                .and_then(|m| m.api_path.clone())
                .filter(|_| total > entries.len())
                .map(|path| PageLink { title: String::new(), path });
            sections.push(Section { title: module.title.clone().unwrap_or_default(), entries, more });
        }
        Ok(Page { title: page.title, sections, bio, artist: None })
    }

    /// The mix a radio plays: TIDAL's track or artist mix.
    pub async fn radio(&self, seed: &RadioSeed) -> Result<MixItem, TidalError> {
        Ok(match seed {
            RadioSeed::Track(t) => {
                let mix = self.client.get_track_mix(t.id.to_string(), None, None).await?;
                MixItem { id: mix.id, title: t.title.clone(), subtitle: None }
            }
            RadioSeed::Artist(a) => {
                let mix = self.client.get_artist_mix(a.id.to_string()).await?;
                MixItem { id: mix.id, title: a.name.clone(), subtitle: None }
            }
        })
    }

    /// Looks up what a link points to.
    pub async fn resolve(&self, link: &Link) -> Result<Resolved, TidalError> {
        let me = self.user_id();
        let missing = || TidalError::InvalidArgument("TIDAL's answer lacks the item".into());
        Ok(match link {
            Link::Track(id) => Resolved::Track(track_item(self.client.get_track(id.to_string()).await?)),
            Link::Album(id) => {
                let album = self.client.get_album(id.to_string()).await?;
                let value = serde_json::to_value(&album).map_err(|_| missing())?;
                Resolved::Container(Container::Album(album_of(&value).ok_or_else(missing)?))
            }
            Link::Artist(id) => {
                let artist = self.client.get_artist(id.to_string()).await?;
                Resolved::Artist(ArtistItem { id: artist.id, name: artist.name })
            }
            Link::Playlist(uuid) => {
                let playlist = self.client.get_playlist(uuid.as_str()).await?;
                let value = serde_json::to_value(&playlist).map_err(|_| missing())?;
                Resolved::Container(Container::Playlist(playlist_of(&value, me).ok_or_else(missing)?))
            }
            Link::Mix(id) => {
                // The mix's page has its title.
                let title = self.client.get_page(format!("mix?mixId={id}")).await.map(|p| p.title).unwrap_or_default();
                Resolved::Container(Container::Mix(MixItem { id: id.clone(), title, subtitle: None }))
            }
        })
    }
}

fn to_values<T: serde::Serialize>(items: &[T]) -> Vec<Value> {
    items.iter().filter_map(|i| serde_json::to_value(i).ok()).collect()
}

/// An item tagged with its type, as in the home feed and mixed lists.
fn typed_entry(kind: &str, v: &Value, me: Option<u64>) -> Option<Entry> {
    match kind {
        "TRACK" => track_of(v).map(Entry::Track),
        "ALBUM" => album_of(v).map(Entry::Album),
        "ARTIST" => artist_of(v).map(Entry::Artist),
        "PLAYLIST" => playlist_of(v, me).map(Entry::Playlist),
        "MIX" => mix_of(v).map(Entry::Mix),
        _ => None,
    }
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key)?.as_str().map(str::to_owned)
}

fn number(v: &Value, key: &str) -> Option<u64> {
    v.get(key)?.as_u64()
}

fn tags(v: &Value) -> Vec<String> {
    v.pointer("/mediaMetadata/tags")
        .and_then(Value::as_array)
        .map(|t| t.iter().filter_map(|t| t.as_str().map(str::to_owned)).collect())
        .unwrap_or_default()
}

fn artists(v: &Value) -> Vec<ArtistItem> {
    let mut list: Vec<ArtistItem> =
        v.get("artists").and_then(Value::as_array).map(|a| a.iter().filter_map(artist_of).collect()).unwrap_or_default();
    if list.is_empty()
        && let Some(a) = v.get("artist").and_then(artist_of)
    {
        list.push(a);
    }
    list
}

pub(crate) fn track_of(v: &Value) -> Option<TrackItem> {
    let album = v.get("album");
    Some(TrackItem {
        id: number(v, "id")?,
        title: text(v, "title")?,
        version: catalog::version(text(v, "version")),
        artists: artists(v),
        album: album.and_then(|a| text(a, "title")),
        album_id: album.and_then(|a| number(a, "id")),
        duration_secs: number(v, "duration").unwrap_or(0),
        track_number: number(v, "trackNumber").and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0),
        hires: catalog::has_hires(Some(tags(v).as_slice())),
        audio_quality: text(v, "audioQuality").unwrap_or_default(),
        explicit: v.get("explicit").and_then(Value::as_bool).unwrap_or(false),
        streamable: v.get("allowStreaming").and_then(Value::as_bool).unwrap_or(true)
            && v.get("streamReady").and_then(Value::as_bool).unwrap_or(true),
    })
}

fn album_of(v: &Value) -> Option<AlbumItem> {
    Some(AlbumItem {
        id: number(v, "id")?,
        title: text(v, "title")?,
        version: catalog::version(text(v, "version")),
        artists: artists(v),
        year: catalog::year(v.get("releaseDate").and_then(Value::as_str)),
        track_count: number(v, "numberOfTracks").and_then(|n| u32::try_from(n).ok()),
        hires: catalog::has_hires(Some(tags(v).as_slice())),
        explicit: v.get("explicit").and_then(Value::as_bool).unwrap_or(false),
    })
}

fn artist_of(v: &Value) -> Option<ArtistItem> {
    Some(ArtistItem { id: number(v, "id")?, name: text(v, "name")? })
}

pub(crate) fn playlist_of(v: &Value, me: Option<u64>) -> Option<PlaylistItem> {
    let creator = v.pointer("/creator/id").and_then(Value::as_u64);
    Some(PlaylistItem {
        uuid: text(v, "uuid")?,
        title: text(v, "title")?,
        track_count: number(v, "numberOfTracks").and_then(|n| u32::try_from(n).ok()),
        owned: me.is_some() && creator == me,
    })
}

fn mix_of(v: &Value) -> Option<MixItem> {
    let title = text(v, "title").or_else(|| v.pointer("/titleTextInfo/text")?.as_str().map(str::to_owned))?;
    let subtitle = text(v, "subTitle")
        .or_else(|| text(v, "subtitle"))
        .or_else(|| v.pointer("/subtitleTextInfo/text")?.as_str().map(str::to_owned))
        .or_else(|| v.pointer("/subTitleTextInfo/text")?.as_str().map(str::to_owned))
        .filter(|s| !s.trim().is_empty());
    Some(MixItem { id: text(v, "id")?, title, subtitle })
}

/// A biography as TIDAL writes it, with `<br/>` for line breaks and
/// `[wimpLink artistId="1"]Name[/wimpLink]` around names, as plain text.
fn plain_bio(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('[') {
        out.push_str(&rest[..at]);
        let tag = &rest[at..];
        let is_link = tag.starts_with("[wimpLink") || tag.starts_with("[/wimpLink");
        match tag.find(']') {
            Some(end) if is_link => rest = &tag[end + 1..],
            _ => {
                out.push('[');
                rest = &tag[1..];
            }
        }
    }
    out.push_str(rest);
    let out = out.replace("<br/>", "\n").replace("<br />", "\n").replace("<br>", "\n");
    out.trim().to_owned()
}

fn link_of(v: &Value) -> Option<PageLink> {
    Some(PageLink { title: text(v, "title")?, path: text(v, "apiPath")? })
}

#[cfg(test)]
mod bio_tests {
    #[test]
    fn plain_bio_drops_links_and_breaks_lines() {
        let text = r#"Formed in [wimpLink artistId="1"]Las Vegas[/wimpLink], [x] they rose.<br/><br/>Then more."#;
        assert_eq!(super::plain_bio(text), "Formed in Las Vegas, [x] they rose.\n\nThen more.");
        assert_eq!(super::plain_bio("  <br/>"), "");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_items_from_json() {
        let t = json!({"id": 5, "title": "Nimrod", "version": "", "artists": [{"id": 1, "name": "Voces8"}],
            "album": {"id": 9, "title": "Lux"}, "duration": 233, "trackNumber": 3, "audioQuality": "LOSSLESS",
            "mediaMetadata": {"tags": ["LOSSLESS", "HIRES_LOSSLESS"]}, "explicit": false,
            "allowStreaming": true, "streamReady": true});
        let t = track_of(&t).unwrap();
        assert_eq!((t.id, t.album_id, t.version, t.hires, t.track_number), (5, Some(9), None, true, Some(3)));
        assert_eq!(t.artists, vec![ArtistItem { id: 1, name: "Voces8".into() }]);

        let m = json!({"id": "abc", "titleTextInfo": {"text": "My Daily Discovery"}, "subtitleTextInfo": {"text": " "}});
        assert_eq!(mix_of(&m), Some(MixItem { id: "abc".into(), title: "My Daily Discovery".into(), subtitle: None }));

        let p = json!({"uuid": "u", "title": "Mine", "numberOfTracks": 4, "creator": {"id": 7}});
        assert!(playlist_of(&p, Some(7)).unwrap().owned);
        assert!(!playlist_of(&p, Some(8)).unwrap().owned);
        assert_eq!(typed_entry("VIDEO", &p, None), None);
    }
}

//! The user's collection ("My Collection"): favorite tracks, albums, artists and
//! playlists, and the user's own playlists.
//!
//! Lists are read when the user opens them, never ahead of time.

use std::collections::HashSet;

use serde_json::Value;
use tidlers::TidalError;
use tidlers::client::models::ResourceType;
use tidlers::client::models::playlist::PlaylistMedia;

use crate::catalog::{self, AlbumItem, ArtistItem, CollectionKind, Entry, Favorite, FolderItem, Listing, PlaylistItem};
use crate::session::{Session, track_item};

/// Most items one collection list loads. Beyond it the list is cut off, not paged.
const MAX_COLLECTION: u32 = 2000;
/// The v1 API's largest page.
const PAGE: u32 = 100;
/// The v2 collection's page for artists.
const ARTIST_PAGE: u32 = 50;
/// The v2 playlist folders' page.
const FOLDER_PAGE: u32 = 50;

impl Session {
    pub async fn collection(&self, kind: CollectionKind) -> Result<Listing, TidalError> {
        Ok(match kind {
            CollectionKind::Tracks => Listing::Tracks(self.favorite_tracks().await?),
            CollectionKind::Albums => Listing::Albums(self.favorite_albums().await?),
            CollectionKind::Artists => Listing::Artists(self.favorite_artists().await?),
            CollectionKind::Playlists => match self.playlist_folder("root").await {
                Ok(entries) => {
                    let (mut folders, mut playlists) = (Vec::new(), Vec::new());
                    for entry in entries {
                        match entry {
                            Entry::Folder(f) => folders.push(f),
                            Entry::Playlist(p) => playlists.push(p),
                            _ => {}
                        }
                    }
                    Listing::Playlists { folders, playlists }
                }
                // The folder view is v2; the flat list still works without it.
                Err(e) => {
                    tracing::warn!("playlist folders: {e}; listing playlists without them");
                    Listing::Playlists { folders: Vec::new(), playlists: self.collection_playlists().await? }
                }
            },
        })
    }

    /// What's in one of the user's playlist folders (`root` for the top): folders and
    /// playlists, their own and the ones they added, in TIDAL's order (newest first).
    pub(crate) async fn playlist_folder(&self, id: &str) -> Result<Vec<Entry>, TidalError> {
        let me = self.user_id();
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut params = vec![
                ("folderId", id.to_owned()),
                ("limit", FOLDER_PAGE.to_string()),
                ("order", "DATE".to_owned()),
                ("orderDirection", "DESC".to_owned()),
            ];
            if let Some(c) = &cursor {
                params.push(("cursor", c.clone()));
            }
            let page = self.client.get_any_json("/my-collection/playlists/folders", true, &params).await?;
            out.extend(page["items"].as_array().into_iter().flatten().filter_map(|item| folder_entry(item, me)));
            cursor = page["cursor"].as_str().filter(|c| !c.is_empty()).map(str::to_owned);
            if cursor.is_none() || out.len() as u32 >= MAX_COLLECTION {
                return Ok(out);
            }
        }
    }

    async fn favorite_tracks(&self) -> Result<Vec<catalog::TrackItem>, TidalError> {
        let mut out = Vec::new();
        let mut offset = 0;
        loop {
            let page = self.client.get_collection_track_favorites(Some(PAGE), Some(offset)).await?;
            let got = page.items.len() as u32;
            out.extend(page.items.into_iter().map(|e| track_item(e.item)));
            offset += got;
            if got == 0 || offset >= page.total_number_of_items.max(0) as u32 || offset >= MAX_COLLECTION {
                return Ok(out);
            }
        }
    }

    async fn favorite_albums(&self) -> Result<Vec<AlbumItem>, TidalError> {
        let mut out = Vec::new();
        let mut offset = 0;
        loop {
            let page = self.client.get_collection_album_favorites(Some(PAGE), Some(offset)).await?;
            let got = page.items.len() as u32;
            out.extend(page.items.into_iter().filter_map(|e| {
                let a = e.item;
                let mut artists: Vec<ArtistItem> =
                    a.artists.iter().map(|x| ArtistItem { id: x.id, name: x.name.clone() }).collect();
                if artists.is_empty()
                    && let Some(x) = &a.artist
                {
                    artists.push(ArtistItem { id: x.id, name: x.name.clone() });
                }
                Some(AlbumItem {
                    id: u64::try_from(a.id).ok()?,
                    year: catalog::year(a.release_date.as_deref()),
                    hires: catalog::has_hires(a.media_metadata.as_ref().map(|m| m.tags.as_slice())),
                    version: catalog::version(a.version),
                    track_count: a.number_of_tracks,
                    explicit: a.explicit.unwrap_or(false),
                    title: a.title,
                    artists,
                })
            }));
            offset += got;
            if got == 0 || offset >= page.total_number_of_items.max(0) as u32 || offset >= MAX_COLLECTION {
                return Ok(out);
            }
        }
    }

    async fn favorite_artists(&self) -> Result<Vec<ArtistItem>, TidalError> {
        let mut out = Vec::new();
        let mut cursor = None;
        loop {
            let page = self.client.get_collection_artists(ARTIST_PAGE, cursor).await?;
            out.extend(
                page.items
                    .into_iter()
                    .filter_map(|e| Some(ArtistItem { id: u64::try_from(e.data.id).ok()?, name: e.data.name })),
            );
            cursor = page.cursor.filter(|c| !c.is_empty());
            if cursor.is_none() || out.len() as u32 >= MAX_COLLECTION {
                return Ok(out);
            }
        }
    }

    /// The user's own playlists (v1, which names the creator).
    pub async fn own_playlists(&self) -> Result<Vec<PlaylistItem>, TidalError> {
        Ok(self.own_playlists_stamped().await?.into_iter().map(|(p, _)| p).collect())
    }

    /// The user's own playlists, each with a stamp that changes whenever the playlist does
    /// (its last change and length), to tell whether what's known of its tracks still holds.
    pub(crate) async fn own_playlists_stamped(&self) -> Result<Vec<(PlaylistItem, String)>, TidalError> {
        let me = self.user_id();
        let mut out = Vec::new();
        let mut offset = 0;
        loop {
            let page = self.client.list_playlists_page(PAGE, offset).await?;
            let got = page.items.len() as u32;
            out.extend(page.items.into_iter().filter(|p| Some(p.creator.id) == me).map(|p| {
                let stamp = format!("{} {}", p.last_updated, p.number_of_tracks);
                let item = PlaylistItem {
                    uuid: p.uuid,
                    title: p.title,
                    track_count: u32::try_from(p.number_of_tracks).ok(),
                    owned: true,
                };
                (item, stamp)
            }));
            offset += got;
            // The response has no total: a short page is the last.
            if got < PAGE || offset >= MAX_COLLECTION {
                return Ok(out);
            }
        }
    }

    /// Every playlist in the collection: the user's own and the ones they added. Through
    /// the OpenAPI, newest first, with the user's own marked from the v1 list.
    async fn collection_playlists(&self) -> Result<Vec<PlaylistItem>, TidalError> {
        let owned: HashSet<String> = self.own_playlists().await?.into_iter().map(|p| p.uuid).collect();
        let country = self.client.user_info.as_ref().map(|u| u.country_code.clone()).unwrap_or_default();
        let mut out = Vec::new();
        let mut cursor: Option<String> = None;
        loop {
            let mut params = vec![("include", "items"), ("countryCode", country.as_str())];
            if let Some(c) = &cursor {
                params.push(("page[cursor]", c.as_str()));
            }
            let page = self.client.openapi_get_user_collection_playlists_by_id_relationships_items("me", &params).await?;
            out.extend(openapi_playlists(&page, &owned));
            cursor = next_cursor(&page);
            if cursor.is_none() || out.len() as u32 >= MAX_COLLECTION {
                return Ok(out);
            }
        }
    }

    pub async fn set_favorite(&self, item: &Favorite, on: bool) -> Result<(), TidalError> {
        let (kind, id) = match item {
            Favorite::Track(id) => (ResourceType::Tracks, id.to_string()),
            Favorite::Album(id) => (ResourceType::Albums, id.to_string()),
            Favorite::Artist(id) => (ResourceType::Artists, id.to_string()),
            Favorite::Playlist(uuid) => (ResourceType::Playlists, uuid.clone()),
        };
        if on { self.client.add_to_favorites(kind, id).await } else { self.client.remove_from_favorites(kind, id).await }
    }

    /// Adds tracks to the end of one of the user's playlists. Returns the playlist's new
    /// length.
    pub async fn add_to_playlist(&self, uuid: &str, track_ids: &[u64]) -> Result<u64, TidalError> {
        // tidlers puts new items at index 0 (the start) unless told where.
        let length = self.client.get_playlist(uuid).await?.number_of_tracks;
        let ids = track_ids.iter().map(u64::to_string).collect();
        self.client.add_items_to_playlist(uuid, ids, Some(length)).await?;
        Ok(length + track_ids.len() as u64)
    }

    /// Removes the item at `index` from one of the user's playlists, after checking it is
    /// still `track_id`: the playlist may have changed since it was listed.
    pub async fn remove_from_playlist(&self, uuid: &str, index: u64, track_id: u64) -> Result<bool, TidalError> {
        let at = self.client.get_playlist_items_with_etag(uuid, Some(1), Some(index as u32), None, None).await?;
        let here = at.items.items.first().map(|i| match &i.item {
            PlaylistMedia::Track(t) => t.id,
            PlaylistMedia::Video(v) => v.id,
        });
        if here != Some(track_id) {
            return Ok(false);
        }
        self.client.remove_items_from_playlist_with_etag(uuid, vec![index], None, None, &at.etag).await?;
        Ok(true)
    }

    /// Makes an empty playlist folder at the top: TIDAL's folders don't nest.
    pub async fn create_folder(&self, name: &str) -> Result<FolderItem, TidalError> {
        let made = self.client.create_folder(name, None).await?;
        Ok(FolderItem { id: made.data.id, name: made.data.name, count: 0 })
    }

    pub async fn rename_folder(&self, id: &str, name: &str) -> Result<(), TidalError> {
        let params = [("trn", format!("trn:folder:{id}")), ("name", name.to_owned())];
        self.client.put_any_v2("/my-collection/playlists/folders/rename", &params).await.map(drop)
    }

    /// Moves playlists into a folder, or with `None` out of their folder to the top.
    pub async fn move_to_folder(&self, playlists: &[String], folder: Option<&str>) -> Result<(), TidalError> {
        let trns: Vec<String> = playlists.iter().map(|uuid| format!("trn:playlist:{uuid}")).collect();
        let params = [("folderId", folder.unwrap_or("root").to_owned()), ("trns", trns.join(","))];
        self.client.put_any_v2("/my-collection/playlists/folders/move", &params).await.map(drop)
    }

    pub async fn remove_folder(&self, id: &str) -> Result<(), TidalError> {
        self.client.remove_folder(id).await
    }

    /// Removes a folder after moving its playlists to the top: removed with the folder,
    /// they would still exist but drop out of the user's playlists. Returns how many moved.
    pub async fn delete_folder(&self, id: &str) -> Result<usize, TidalError> {
        let inside: Vec<String> = self
            .playlist_folder(id)
            .await?
            .into_iter()
            .filter_map(|e| if let Entry::Playlist(p) = e { Some(p.uuid) } else { None })
            .collect();
        if !inside.is_empty() {
            self.move_to_folder(&inside, None).await?;
        }
        self.remove_folder(id).await?;
        Ok(inside.len())
    }

    pub async fn delete_playlist(&self, uuid: &str) -> Result<(), TidalError> {
        self.client.delete_playlist(uuid).await
    }

    /// Makes a new private playlist.
    pub async fn create_playlist(&self, title: &str) -> Result<PlaylistItem, TidalError> {
        let made = self.client.create_playlist(title, "", None, None).await?;
        Ok(PlaylistItem { uuid: made.data.uuid, title: made.data.title, track_count: Some(0), owned: true })
    }
}

/// The playlists of one OpenAPI page: the order comes from `data`, the names from
/// `included`.
fn openapi_playlists(page: &Value, owned: &HashSet<String>) -> Vec<PlaylistItem> {
    let included = page["included"].as_array().map(Vec::as_slice).unwrap_or_default();
    page["data"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|d| d["type"] == "playlists")
        .filter_map(|d| {
            let uuid = d["id"].as_str()?;
            let attributes = &included.iter().find(|i| i["type"] == "playlists" && i["id"] == uuid)?["attributes"];
            Some(PlaylistItem {
                uuid: uuid.to_owned(),
                title: attributes["name"].as_str()?.to_owned(),
                track_count: attributes["numberOfTrackItems"]
                    .as_u64()
                    .or_else(|| attributes["numberOfItems"].as_u64())
                    .and_then(|n| u32::try_from(n).ok()),
                owned: owned.contains(uuid),
            })
        })
        .collect()
}

/// The cursor in `links.next` (`...&page[cursor]=abc`), if there is a next page.
/// One item of a playlist folder listing: `{"itemType": "FOLDER" | "PLAYLIST", "data": {..}}`.
fn folder_entry(item: &Value, me: Option<u64>) -> Option<Entry> {
    let data = &item["data"];
    match item["itemType"].as_str()? {
        "FOLDER" => Some(Entry::Folder(FolderItem {
            id: data["id"].as_str()?.to_owned(),
            name: data["name"].as_str()?.to_owned(),
            count: data["totalNumberOfItems"].as_u64().and_then(|n| u32::try_from(n).ok()).unwrap_or(0),
        })),
        "PLAYLIST" => crate::discover::playlist_of(data, me).map(Entry::Playlist),
        _ => None,
    }
}

fn next_cursor(page: &Value) -> Option<String> {
    let next = page["links"]["next"].as_str()?;
    let query = next.split_once('?')?.1;
    query.split('&').find_map(|pair| {
        let (key, value) = pair.split_once('=')?;
        matches!(key, "page[cursor]" | "page%5Bcursor%5D").then(|| percent_decode(value))
    })
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn playlists_from_an_openapi_page() {
        let page = json!({
            "data": [
                {"id": "b", "type": "playlists", "meta": {"addedAt": "2025"}},
                {"id": "a", "type": "playlists", "meta": {"addedAt": "2024"}},
                {"id": "gone", "type": "playlists"}
            ],
            "included": [
                {"id": "a", "type": "playlists", "attributes": {"name": "Mine", "numberOfItems": 45, "numberOfTrackItems": 44}},
                {"id": "b", "type": "playlists", "attributes": {"name": "Theirs", "numberOfItems": 3}}
            ],
            "links": {"self": "/x", "next": "/userCollectionPlaylists/me/relationships/items?include=items&page%5Bcursor%5D=ab%3D%3D"}
        });
        let owned: HashSet<String> = ["a".to_owned()].into();
        let got = openapi_playlists(&page, &owned);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].title.as_str(), got[0].track_count, got[0].owned), ("Theirs", Some(3), false));
        assert_eq!((got[1].title.as_str(), got[1].track_count, got[1].owned), ("Mine", Some(44), true));
        assert_eq!(next_cursor(&page).as_deref(), Some("ab=="));
    }

    #[test]
    fn no_next_link_is_the_last_page() {
        assert_eq!(next_cursor(&json!({"links": {"self": "/x"}})), None);
        assert_eq!(next_cursor(&json!({"links": {"next": "/x?page[cursor]=q"}})).as_deref(), Some("q"));
    }
}

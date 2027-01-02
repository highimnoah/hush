pub mod subsonic;
pub mod types;

use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::config::{namespace_server_id, split_server_namespace, ServerSource, Settings};
use crate::error::{HushError, Result};
use types::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AlbumSort {
    Newest,
    Recent,
    Frequent,
    Alphabetical,
    Random,
    Starred,
    ByYear,
}

impl AlbumSort {
    pub fn as_str(self) -> &'static str {
        match self {
            AlbumSort::Newest => "newest",
            AlbumSort::Recent => "recent",
            AlbumSort::Frequent => "frequent",
            AlbumSort::Alphabetical => "alphabeticalByName",
            AlbumSort::Random => "random",
            AlbumSort::Starred => "starred",
            AlbumSort::ByYear => "byYear",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "recent" => AlbumSort::Recent,
            "frequent" => AlbumSort::Frequent,
            "alphabetical" | "alphabeticalByName" => AlbumSort::Alphabetical,
            "random" => AlbumSort::Random,
            "starred" => AlbumSort::Starred,
            "byYear" => AlbumSort::ByYear,
            _ => AlbumSort::Newest,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StarKind {
    Song,
    Album,
}

/// Abstraction over a music server. Navidrome/Subsonic is the first
/// implementation; other backends can implement this trait later.
#[async_trait]
pub trait MusicServer: Send + Sync {
    async fn ping(&self) -> Result<ServerInfo>;
    async fn artists(&self) -> Result<Vec<Artist>>;
    async fn artists_page(&self, query: &str, size: u32, offset: u32) -> Result<Vec<Artist>>;
    async fn album_list(&self, sort: AlbumSort, size: u32, offset: u32) -> Result<Vec<Album>>;
    async fn album(&self, id: &str) -> Result<AlbumDetail>;
    async fn artist(&self, id: &str) -> Result<ArtistDetail>;
    async fn song(&self, id: &str) -> Result<Song>;
    async fn playlists(&self) -> Result<Vec<Playlist>>;
    async fn playlist(&self, id: &str) -> Result<PlaylistDetail>;
    async fn search(&self, query: &str) -> Result<SearchResults>;
    /// Paged song listing via `search3`. An empty query returns the whole
    /// library on OpenSubsonic servers (Navidrome supports this).
    async fn songs_page(&self, query: &str, size: u32, offset: u32) -> Result<Vec<Song>>;
    /// Paged album search via `search3`.
    async fn albums_page(&self, query: &str, size: u32, offset: u32) -> Result<Vec<Album>>;
    async fn starred(&self) -> Result<SearchResults>;
    async fn random_songs(&self, size: u32) -> Result<Vec<Song>>;
    async fn similar_songs(&self, id: &str, count: u32) -> Result<Vec<Song>>;
    async fn lyrics(&self, id: &str) -> Result<Lyrics>;
    async fn genres(&self) -> Result<Vec<Genre>>;
    async fn songs_by_genre(&self, genre: &str, size: u32, offset: u32) -> Result<Vec<Song>>;
    async fn albums_by_genre(&self, genre: &str, size: u32, offset: u32) -> Result<Vec<Album>>;
    async fn create_playlist(
        &self,
        name: Option<&str>,
        playlist_id: Option<&str>,
        song_ids: &[String],
    ) -> Result<PlaylistDetail>;
    async fn update_playlist(
        &self,
        id: &str,
        name: Option<&str>,
        comment: Option<&str>,
        song_ids_to_add: &[String],
        song_indexes_to_remove: &[u32],
    ) -> Result<()>;
    async fn delete_playlist(&self, id: &str) -> Result<()>;
    async fn scrobble(&self, id: &str, submission: bool) -> Result<()>;
    async fn set_star(&self, kind: StarKind, id: &str, starred: bool) -> Result<()>;
    /// Set the user rating for a song, album or artist (1-5, 0 clears it).
    async fn set_rating(&self, id: &str, rating: u32) -> Result<()>;

    fn stream_url(&self, id: &str) -> String;
    fn cover_url(&self, id: &str, size: u32) -> String;
}

/// Build a configured server from settings. When more than one source is
/// configured (the primary account plus any additional servers), the returned
/// adapter merges their libraries and routes item-scoped calls back to the
/// owning server.
pub fn build(settings: &Settings, http: reqwest::Client) -> Result<Arc<dyn MusicServer>> {
    let sources = settings.configured_server_sources();
    if sources.is_empty() {
        return Err(HushError::NotConfigured);
    }
    let mut clients: Vec<MergedSource> = Vec::with_capacity(sources.len());
    let mut first_error = None;
    for source in sources {
        let client: Arc<dyn MusicServer> =
            match subsonic::SubsonicClient::new_for(&source, http.clone()) {
                Ok(client) => Arc::new(client),
                // The primary owns every raw id (saved queues, offline files), so
                // a broken primary is still fatal rather than silently routing
                // those ids to an additional server.
                Err(err) if source.is_primary => return Err(err),
                Err(err) => {
                    // One malformed additional source (for example a disabled row
                    // left with a half-typed URL) must not take the whole library
                    // down.
                    log::warn!(
                        "skipping misconfigured music server `{}`: {err}",
                        source.display_name()
                    );
                    first_error.get_or_insert(err);
                    continue;
                }
            };
        clients.push(MergedSource { source, client });
    }
    if clients.is_empty() {
        return Err(first_error.unwrap_or(HushError::NotConfigured));
    }
    if clients.len() == 1 && clients[0].source.is_primary {
        return Ok(clients.pop().expect("one client").client);
    }
    Ok(Arc::new(MergedServer { sources: clients }))
}

struct MergedSource {
    source: ServerSource,
    client: Arc<dyn MusicServer>,
}

/// An adapter that fans list operations out to every enabled source and merges
/// the results into one library. List ids from additional servers are
/// namespaced (`@hush/{serverId}/{rawId}`) so later item-scoped calls and
/// stream/cover requests can be routed back to the correct server. The primary
/// server keeps its raw ids for compatibility with saved queues, offline
/// downloads, and local lyrics.
struct MergedServer {
    sources: Vec<MergedSource>,
}

impl MergedServer {
    fn enabled(&self) -> impl Iterator<Item = &MergedSource> {
        self.sources.iter().filter(|source| source.source.enabled)
    }

    /// The source that owns raw (unprefixed) ids: the primary account, or the
    /// first source when the library is backed only by additional servers.
    fn default_source(&self) -> &MergedSource {
        self.sources
            .iter()
            .find(|source| source.source.is_primary)
            .unwrap_or(&self.sources[0])
    }

    fn is_default(&self, source: &MergedSource) -> bool {
        self.default_source().source.id == source.source.id
    }

    /// Find the source that owns `id`. Unprefixed ids belong to the default
    /// source; disabled sources still resolve (so a queued track can finish
    /// playing), but a namespace whose server was removed is an explicit
    /// error instead of silently hitting the wrong server with a bogus id.
    fn route<'a>(&'a self, id: &'a str) -> Result<(&'a MergedSource, &'a str)> {
        if let Some((server_id, raw_id)) = split_server_namespace(id) {
            if let Some(source) = self
                .sources
                .iter()
                .find(|source| source.source.id == server_id)
            {
                return Ok((source, raw_id));
            }
            return Err(HushError::Other(
                "This item belongs to a music server that is no longer configured. Re-add it in Settings → Music server."
                    .into(),
            ));
        }
        Ok((self.default_source(), id))
    }

    /// Translate an id from the public namespace to the target source's raw
    /// id. `None` means the id belongs to another server.
    fn local_id<'a>(&self, source: &MergedSource, id: &'a str) -> Option<&'a str> {
        match split_server_namespace(id) {
            Some((server_id, raw_id)) => (server_id == source.source.id).then_some(raw_id),
            None => self.is_default(source).then_some(id),
        }
    }

    fn local_id_error(&self) -> HushError {
        HushError::Other(
            "A playlist can only contain tracks from one server. Create it on the server that owns these tracks."
                .into(),
        )
    }

    fn tag(&self, source: &MergedSource, id: &str) -> String {
        if self.is_default(source) {
            id.to_string()
        } else {
            namespace_server_id(&source.source.id, id)
        }
    }

    fn tag_song(&self, source: &MergedSource, mut song: Song) -> Song {
        song.id = self.tag(source, &song.id);
        song.album_id = song.album_id.map(|id| self.tag(source, &id));
        song.artist_id = song.artist_id.map(|id| self.tag(source, &id));
        song.cover_art = song.cover_art.map(|id| self.tag(source, &id));
        for contributor in song.contributors.iter_mut() {
            if let Some(id) = contributor.artist.id.as_mut() {
                *id = self.tag(source, id);
            }
        }
        song
    }

    fn tag_album(&self, source: &MergedSource, mut album: Album) -> Album {
        album.id = self.tag(source, &album.id);
        album.artist_id = album.artist_id.map(|id| self.tag(source, &id));
        album.cover_art = album.cover_art.map(|id| self.tag(source, &id));
        album
    }

    fn tag_artist(&self, source: &MergedSource, mut artist: Artist) -> Artist {
        artist.id = self.tag(source, &artist.id);
        artist.cover_art = artist.cover_art.map(|id| self.tag(source, &id));
        artist
    }

    fn tag_playlist(&self, source: &MergedSource, mut playlist: Playlist) -> Playlist {
        playlist.id = self.tag(source, &playlist.id);
        playlist.cover_art = playlist.cover_art.map(|id| self.tag(source, &id));
        playlist
    }

    fn merge_album_order(&self, albums: &mut [Album], sort: AlbumSort) {
        match sort {
            AlbumSort::Alphabetical => albums.sort_by(|a, b| {
                a.name
                    .to_ascii_lowercase()
                    .cmp(&b.name.to_ascii_lowercase())
            }),
            AlbumSort::ByYear => albums.sort_by(|a, b| {
                b.year.cmp(&a.year).then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
            }),
            AlbumSort::Newest => albums.sort_by(|a, b| b.created.cmp(&a.created)),
            // Recent/Frequent/Random are server-specific rankings; keep the
            // configured source order rather than inventing a global score.
            _ => {}
        }
    }
}

fn page<T>(items: Vec<T>, offset: u32, size: u32) -> Vec<T> {
    items
        .into_iter()
        .skip(offset as usize)
        .take(size as usize)
        .collect()
}

/// Round-robin merge so a large primary library cannot fill every page before
/// an additional source contributes anything.
fn interleave<T>(lists: Vec<Vec<T>>) -> Vec<T> {
    let mut iterators: Vec<_> = lists.into_iter().map(|list| list.into_iter()).collect();
    let total = iterators.iter_mut().map(|iter| iter.size_hint().0).sum();
    let mut merged = Vec::with_capacity(total);
    loop {
        let mut added = false;
        for iter in iterators.iter_mut() {
            if let Some(item) = iter.next() {
                merged.push(item);
                added = true;
            }
        }
        if !added {
            return merged;
        }
    }
}

/// Maximum number of items requested from a single source per call. Subsonic
/// servers commonly cap `search3`/`getAlbumList2` result counts, so a merged
/// page is assembled from bounded requests instead of one huge one (which a
/// capped server would silently truncate).
const MAX_FETCH_CHUNK: u32 = 500;

/// Collect a source's first `limit` items by paging in bounded chunks.
macro_rules! fetch_prefix {
    ($limit:expr, |$offset:ident, $want:ident| $call:expr) => {{
        let limit = $limit;
        let mut items = Vec::new();
        let mut cursor: u32 = 0;
        while cursor < limit {
            let $want = MAX_FETCH_CHUNK.min(limit - cursor);
            let $offset = cursor;
            let batch = $call.await?;
            let count = u32::try_from(batch.len()).unwrap_or(u32::MAX);
            items.extend(batch);
            cursor = cursor.saturating_add(count);
            if count < $want {
                break;
            }
        }
        Ok::<_, HushError>(items)
    }};
}

/// Run a per-source call against every enabled source in parallel, in
/// configuration order, letting `$visit` transform each successful value.
///
/// Fails only when *every* source failed, so one offline server can neither
/// hide a working library nor turn "end of list" into an error.
macro_rules! fan_out {
    ($this:expr, |$source:ident| $call:expr, |$tag:ident, $value:ident| $visit:expr) => {{
        let mut futures = Vec::new();
        for $source in $this.enabled() {
            futures.push(async move { $call.await.map(|$value| ($source, $value)) });
        }
        let mut first_error: Option<HushError> = None;
        let mut succeeded = 0usize;
        for result in futures_util::future::join_all(futures).await {
            match result {
                Ok(($tag, $value)) => {
                    succeeded += 1;
                    $visit
                }
                Err(err) => {
                    first_error.get_or_insert(err);
                }
            }
        }
        if succeeded == 0 {
            if let Some(err) = first_error {
                return Err(err);
            }
        }
    }};
}

#[async_trait]
impl MusicServer for MergedServer {
    async fn ping(&self) -> Result<ServerInfo> {
        // A merged library is usable while any source answers. The primary is
        // listed first, so its details win whenever it is reachable.
        let mut infos = Vec::new();
        fan_out!(self, |source| source.client.ping(), |_source, info| {
            infos.push(info);
        });
        infos.into_iter().next().ok_or(HushError::NotConfigured)
    }

    async fn artists(&self) -> Result<Vec<Artist>> {
        let mut artists = Vec::new();
        fan_out!(self, |source| source.client.artists(), |source, values| {
            artists.extend(
                values
                    .into_iter()
                    .map(|artist| self.tag_artist(source, artist)),
            );
        });
        artists.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        });
        Ok(artists)
    }

    async fn artists_page(&self, query: &str, size: u32, offset: u32) -> Result<Vec<Artist>> {
        let fetch = offset.saturating_add(size);
        let mut artists = Vec::new();
        fan_out!(
            self,
            |source| async move {
                fetch_prefix!(fetch, |page_offset, want| {
                    source.client.artists_page(query, want, page_offset)
                })
            },
            |source, values| {
                artists.extend(
                    values
                        .into_iter()
                        .map(|artist| self.tag_artist(source, artist)),
                );
            }
        );
        artists.sort_by(|a, b| {
            a.name
                .to_ascii_lowercase()
                .cmp(&b.name.to_ascii_lowercase())
        });
        Ok(page(artists, offset, size))
    }

    async fn album_list(&self, sort: AlbumSort, size: u32, offset: u32) -> Result<Vec<Album>> {
        let fetch = offset.saturating_add(size);
        let mut lists = Vec::new();
        fan_out!(
            self,
            |source| async move {
                fetch_prefix!(fetch, |page_offset, want| {
                    source.client.album_list(sort, want, page_offset)
                })
            },
            |source, values| {
                lists.push(
                    values
                        .into_iter()
                        .map(|album| self.tag_album(source, album))
                        .collect::<Vec<_>>(),
                );
            }
        );
        let mut albums = interleave(lists);
        self.merge_album_order(&mut albums, sort);
        Ok(page(albums, offset, size))
    }

    async fn album(&self, id: &str) -> Result<AlbumDetail> {
        let (source, raw_id) = self.route(id)?;
        let detail = source.client.album(raw_id).await?;
        Ok(AlbumDetail {
            album: self.tag_album(source, detail.album),
            songs: detail
                .songs
                .into_iter()
                .map(|song| self.tag_song(source, song))
                .collect(),
        })
    }

    async fn artist(&self, id: &str) -> Result<ArtistDetail> {
        let (source, raw_id) = self.route(id)?;
        let detail = source.client.artist(raw_id).await?;
        Ok(ArtistDetail {
            artist: self.tag_artist(source, detail.artist),
            albums: detail
                .albums
                .into_iter()
                .map(|album| self.tag_album(source, album))
                .collect(),
        })
    }

    async fn song(&self, id: &str) -> Result<Song> {
        let (source, raw_id) = self.route(id)?;
        Ok(self.tag_song(source, source.client.song(raw_id).await?))
    }

    async fn playlists(&self) -> Result<Vec<Playlist>> {
        let mut playlists = Vec::new();
        fan_out!(
            self,
            |source| source.client.playlists(),
            |source, values| {
                playlists.extend(
                    values
                        .into_iter()
                        .map(|playlist| self.tag_playlist(source, playlist)),
                );
            }
        );
        Ok(playlists)
    }

    async fn playlist(&self, id: &str) -> Result<PlaylistDetail> {
        let (source, raw_id) = self.route(id)?;
        let detail = source.client.playlist(raw_id).await?;
        Ok(PlaylistDetail {
            playlist: self.tag_playlist(source, detail.playlist),
            songs: detail
                .songs
                .into_iter()
                .map(|song| self.tag_song(source, song))
                .collect(),
        })
    }

    async fn search(&self, query: &str) -> Result<SearchResults> {
        let mut merged = SearchResults::default();
        fan_out!(
            self,
            |source| source.client.search(query),
            |source, values| {
                merged.artists.extend(
                    values
                        .artists
                        .into_iter()
                        .map(|artist| self.tag_artist(source, artist)),
                );
                merged.albums.extend(
                    values
                        .albums
                        .into_iter()
                        .map(|album| self.tag_album(source, album)),
                );
                merged.songs.extend(
                    values
                        .songs
                        .into_iter()
                        .map(|song| self.tag_song(source, song)),
                );
            }
        );
        Ok(merged)
    }

    async fn songs_page(&self, query: &str, size: u32, offset: u32) -> Result<Vec<Song>> {
        let fetch = offset.saturating_add(size);
        let mut lists = Vec::new();
        fan_out!(
            self,
            |source| async move {
                fetch_prefix!(fetch, |page_offset, want| {
                    source.client.songs_page(query, want, page_offset)
                })
            },
            |source, values| {
                lists.push(
                    values
                        .into_iter()
                        .map(|song| self.tag_song(source, song))
                        .collect::<Vec<_>>(),
                );
            }
        );
        Ok(page(interleave(lists), offset, size))
    }

    async fn albums_page(&self, query: &str, size: u32, offset: u32) -> Result<Vec<Album>> {
        let fetch = offset.saturating_add(size);
        let mut lists = Vec::new();
        fan_out!(
            self,
            |source| async move {
                fetch_prefix!(fetch, |page_offset, want| {
                    source.client.albums_page(query, want, page_offset)
                })
            },
            |source, values| {
                lists.push(
                    values
                        .into_iter()
                        .map(|album| self.tag_album(source, album))
                        .collect::<Vec<_>>(),
                );
            }
        );
        Ok(page(interleave(lists), offset, size))
    }

    async fn starred(&self) -> Result<SearchResults> {
        let mut merged = SearchResults::default();
        fan_out!(self, |source| source.client.starred(), |source, values| {
            merged.artists.extend(
                values
                    .artists
                    .into_iter()
                    .map(|artist| self.tag_artist(source, artist)),
            );
            merged.albums.extend(
                values
                    .albums
                    .into_iter()
                    .map(|album| self.tag_album(source, album)),
            );
            merged.songs.extend(
                values
                    .songs
                    .into_iter()
                    .map(|song| self.tag_song(source, song)),
            );
        });
        Ok(merged)
    }

    async fn random_songs(&self, size: u32) -> Result<Vec<Song>> {
        let sources = self.enabled().count() as u32;
        if sources == 0 {
            return Ok(Vec::new());
        }
        // Round up so the merged page can still reach `size`, and interleave so
        // one large source cannot fill every slot.
        let per_source = size.div_ceil(sources).max(1);
        let mut lists = Vec::new();
        fan_out!(
            self,
            |source| source.client.random_songs(per_source),
            |source, values| {
                lists.push(
                    values
                        .into_iter()
                        .map(|song| self.tag_song(source, song))
                        .collect::<Vec<_>>(),
                );
            }
        );
        let mut songs = interleave(lists);
        songs.truncate(size as usize);
        Ok(songs)
    }

    async fn similar_songs(&self, id: &str, count: u32) -> Result<Vec<Song>> {
        let (source, raw_id) = self.route(id)?;
        let songs = source.client.similar_songs(raw_id, count).await?;
        Ok(songs
            .into_iter()
            .map(|song| self.tag_song(source, song))
            .collect())
    }

    async fn lyrics(&self, id: &str) -> Result<Lyrics> {
        let (source, raw_id) = self.route(id)?;
        source.client.lyrics(raw_id).await
    }

    async fn genres(&self) -> Result<Vec<Genre>> {
        let mut genres: Vec<Genre> = Vec::new();
        fan_out!(self, |source| source.client.genres(), |_source, values| {
            for genre in values {
                match genres
                    .iter_mut()
                    .find(|existing| existing.value.eq_ignore_ascii_case(&genre.value))
                {
                    Some(existing) => {
                        existing.song_count = match (existing.song_count, genre.song_count) {
                            (Some(a), Some(b)) => Some(a + b),
                            (None, other) | (other, None) => other,
                        };
                        existing.album_count = match (existing.album_count, genre.album_count) {
                            (Some(a), Some(b)) => Some(a + b),
                            (None, other) | (other, None) => other,
                        };
                    }
                    None => genres.push(genre),
                }
            }
        });
        genres.sort_by(|a, b| {
            a.value
                .to_ascii_lowercase()
                .cmp(&b.value.to_ascii_lowercase())
        });
        Ok(genres)
    }

    async fn songs_by_genre(&self, genre: &str, size: u32, offset: u32) -> Result<Vec<Song>> {
        let fetch = offset.saturating_add(size);
        let mut lists = Vec::new();
        fan_out!(
            self,
            |source| async move {
                fetch_prefix!(fetch, |page_offset, want| {
                    source.client.songs_by_genre(genre, want, page_offset)
                })
            },
            |source, values| {
                lists.push(
                    values
                        .into_iter()
                        .map(|song| self.tag_song(source, song))
                        .collect::<Vec<_>>(),
                );
            }
        );
        Ok(page(interleave(lists), offset, size))
    }

    async fn albums_by_genre(&self, genre: &str, size: u32, offset: u32) -> Result<Vec<Album>> {
        let fetch = offset.saturating_add(size);
        let mut lists = Vec::new();
        fan_out!(
            self,
            |source| async move {
                fetch_prefix!(fetch, |page_offset, want| {
                    source.client.albums_by_genre(genre, want, page_offset)
                })
            },
            |source, values| {
                lists.push(
                    values
                        .into_iter()
                        .map(|album| self.tag_album(source, album))
                        .collect::<Vec<_>>(),
                );
            }
        );
        Ok(page(interleave(lists), offset, size))
    }

    async fn create_playlist(
        &self,
        name: Option<&str>,
        playlist_id: Option<&str>,
        song_ids: &[String],
    ) -> Result<PlaylistDetail> {
        // Route by an existing playlist id or the first song. A playlist lives
        // on one server, so every referenced id must belong to that source.
        let target = match playlist_id.or_else(|| song_ids.first().map(String::as_str)) {
            Some(id) => self.route(id)?.0,
            None => self.default_source(),
        };
        let local_playlist_id = match playlist_id {
            Some(id) => Some(
                self.local_id(target, id)
                    .ok_or_else(|| self.local_id_error())?,
            ),
            None => None,
        };
        let mut local_song_ids = Vec::with_capacity(song_ids.len());
        for id in song_ids {
            local_song_ids.push(
                self.local_id(target, id)
                    .ok_or_else(|| self.local_id_error())?
                    .to_string(),
            );
        }
        let detail = target
            .client
            .create_playlist(name, local_playlist_id, &local_song_ids)
            .await?;
        Ok(PlaylistDetail {
            playlist: self.tag_playlist(target, detail.playlist),
            songs: detail
                .songs
                .into_iter()
                .map(|song| self.tag_song(target, song))
                .collect(),
        })
    }

    async fn update_playlist(
        &self,
        id: &str,
        name: Option<&str>,
        comment: Option<&str>,
        song_ids_to_add: &[String],
        song_indexes_to_remove: &[u32],
    ) -> Result<()> {
        let (source, raw_id) = self.route(id)?;
        let mut local_song_ids = Vec::with_capacity(song_ids_to_add.len());
        for song_id in song_ids_to_add {
            local_song_ids.push(
                self.local_id(source, song_id)
                    .ok_or_else(|| self.local_id_error())?
                    .to_string(),
            );
        }
        source
            .client
            .update_playlist(
                raw_id,
                name,
                comment,
                &local_song_ids,
                song_indexes_to_remove,
            )
            .await
    }

    async fn delete_playlist(&self, id: &str) -> Result<()> {
        let (source, raw_id) = self.route(id)?;
        source.client.delete_playlist(raw_id).await
    }

    async fn scrobble(&self, id: &str, submission: bool) -> Result<()> {
        let (source, raw_id) = self.route(id)?;
        source.client.scrobble(raw_id, submission).await
    }

    async fn set_star(&self, kind: StarKind, id: &str, starred: bool) -> Result<()> {
        let (source, raw_id) = self.route(id)?;
        source.client.set_star(kind, raw_id, starred).await
    }

    async fn set_rating(&self, id: &str, rating: u32) -> Result<()> {
        let (source, raw_id) = self.route(id)?;
        source.client.set_rating(raw_id, rating).await
    }

    fn stream_url(&self, id: &str) -> String {
        match self.route(id) {
            Ok((source, raw_id)) => source.client.stream_url(raw_id),
            Err(_) => String::new(),
        }
    }

    fn cover_url(&self, id: &str, size: u32) -> String {
        match self.route(id) {
            Ok((source, raw_id)) => source.client.cover_url(raw_id, size),
            Err(_) => String::new(),
        }
    }
}

#[cfg(test)]
mod merge_tests {
    use super::*;
    use crate::config::PRIMARY_SERVER_ID;
    use std::sync::{Arc, Mutex};

    struct FakeServer {
        label: &'static str,
        artists: Vec<Artist>,
        songs: Vec<Song>,
        fail: bool,
        last_id: Arc<Mutex<Option<String>>>,
    }

    impl FakeServer {
        fn new(label: &'static str) -> Self {
            Self {
                label,
                artists: Vec::new(),
                songs: Vec::new(),
                fail: false,
                last_id: Arc::new(Mutex::new(None)),
            }
        }
    }

    fn song(id: &str) -> Song {
        Song {
            id: id.into(),
            title: id.into(),
            album_id: Some("album-1".into()),
            artist_id: Some("artist-1".into()),
            cover_art: Some("cover-1".into()),
            ..Song::default()
        }
    }

    fn artist(id: &str, name: &str) -> Artist {
        Artist {
            id: id.into(),
            name: name.into(),
            cover_art: Some("artist-cover".into()),
            ..Artist::default()
        }
    }

    #[async_trait]
    impl MusicServer for FakeServer {
        async fn ping(&self) -> Result<ServerInfo> {
            Ok(ServerInfo::default())
        }
        async fn artists(&self) -> Result<Vec<Artist>> {
            if self.fail {
                return Err(HushError::Server(format!("{} is down", self.label)));
            }
            Ok(self.artists.clone())
        }
        async fn artists_page(&self, _q: &str, size: u32, offset: u32) -> Result<Vec<Artist>> {
            self.artists().await.map(|values| {
                values
                    .into_iter()
                    .skip(offset as usize)
                    .take(size as usize)
                    .collect()
            })
        }
        async fn album_list(&self, _: AlbumSort, _: u32, _: u32) -> Result<Vec<Album>> {
            Ok(Vec::new())
        }
        async fn album(&self, id: &str) -> Result<AlbumDetail> {
            *self.last_id.lock().unwrap() = Some(id.to_string());
            Ok(AlbumDetail {
                album: Album {
                    id: id.into(),
                    name: "Album".into(),
                    cover_art: Some("cover-1".into()),
                    ..Album::default()
                },
                songs: vec![song("album-song")],
            })
        }
        async fn artist(&self, id: &str) -> Result<ArtistDetail> {
            Ok(ArtistDetail {
                artist: artist(id, "Artist"),
                albums: Vec::new(),
            })
        }
        async fn song(&self, id: &str) -> Result<Song> {
            *self.last_id.lock().unwrap() = Some(id.to_string());
            Ok(song(id))
        }
        async fn playlists(&self) -> Result<Vec<Playlist>> {
            Ok(Vec::new())
        }
        async fn playlist(&self, id: &str) -> Result<PlaylistDetail> {
            Ok(PlaylistDetail {
                playlist: Playlist {
                    id: id.into(),
                    ..Playlist::default()
                },
                songs: Vec::new(),
            })
        }
        async fn search(&self, _: &str) -> Result<SearchResults> {
            Ok(SearchResults::default())
        }
        async fn songs_page(&self, _q: &str, size: u32, offset: u32) -> Result<Vec<Song>> {
            if self.fail {
                return Err(HushError::Server("down".into()));
            }
            Ok(self
                .songs
                .iter()
                .skip(offset as usize)
                .take(size as usize)
                .cloned()
                .collect())
        }
        async fn albums_page(&self, _: &str, _: u32, _: u32) -> Result<Vec<Album>> {
            Ok(Vec::new())
        }
        async fn starred(&self) -> Result<SearchResults> {
            Ok(SearchResults::default())
        }
        async fn random_songs(&self, _: u32) -> Result<Vec<Song>> {
            Ok(Vec::new())
        }
        async fn similar_songs(&self, _: &str, _: u32) -> Result<Vec<Song>> {
            Ok(Vec::new())
        }
        async fn lyrics(&self, _: &str) -> Result<Lyrics> {
            Ok(Lyrics::default())
        }
        async fn genres(&self) -> Result<Vec<Genre>> {
            Ok(Vec::new())
        }
        async fn songs_by_genre(&self, _: &str, _: u32, _: u32) -> Result<Vec<Song>> {
            Ok(Vec::new())
        }
        async fn albums_by_genre(&self, _: &str, _: u32, _: u32) -> Result<Vec<Album>> {
            Ok(Vec::new())
        }
        async fn create_playlist(
            &self,
            _: Option<&str>,
            _: Option<&str>,
            _: &[String],
        ) -> Result<PlaylistDetail> {
            self.playlist("new").await
        }
        async fn update_playlist(
            &self,
            _: &str,
            _: Option<&str>,
            _: Option<&str>,
            _: &[String],
            _: &[u32],
        ) -> Result<()> {
            Ok(())
        }
        async fn delete_playlist(&self, _: &str) -> Result<()> {
            Ok(())
        }
        async fn scrobble(&self, _: &str, _: bool) -> Result<()> {
            Ok(())
        }
        async fn set_star(&self, _: StarKind, _: &str, _: bool) -> Result<()> {
            Ok(())
        }
        async fn set_rating(&self, _: &str, _: u32) -> Result<()> {
            Ok(())
        }
        fn stream_url(&self, id: &str) -> String {
            *self.last_id.lock().unwrap() = Some(id.to_string());
            format!("https://{}/stream?id={id}", self.label)
        }
        fn cover_url(&self, id: &str, size: u32) -> String {
            *self.last_id.lock().unwrap() = Some(id.to_string());
            format!("https://{}/cover/{size}/{id}", self.label)
        }
    }

    fn merged() -> MergedServer {
        let music = FakeServer {
            artists: vec![artist("shared-id", "Zebra")],
            songs: vec![song("shared-id")],
            ..FakeServer::new("music.example.com")
        };
        let mut comics_server = FakeServer::new("comics.example.com");
        comics_server.artists = vec![artist("shared-id", "Apple")];
        comics_server.songs = vec![song("shared-id")];
        MergedServer {
            sources: vec![
                MergedSource {
                    source: ServerSource {
                        id: PRIMARY_SERVER_ID.into(),
                        name: "Music".into(),
                        url: "https://music.example.com".into(),
                        username: "alice".into(),
                        token: "t".into(),
                        salt: "s".into(),
                        enabled: true,
                        is_primary: true,
                        ..ServerSource::default()
                    },
                    client: Arc::new(music),
                },
                MergedSource {
                    source: ServerSource {
                        id: "comics".into(),
                        name: "Comics".into(),
                        url: "https://comics.example.com".into(),
                        username: "alice".into(),
                        password: String::new(),
                        token: "t".into(),
                        salt: "s".into(),
                        enabled: true,
                        is_primary: false,
                    },
                    client: Arc::new(comics_server),
                },
            ],
        }
    }

    #[test]
    fn namespacing_round_trips_and_leaves_primary_ids_alone() {
        let id = namespace_server_id("comics", "abc/def");
        assert_eq!(id, "@hush/comics/abc/def");
        assert_eq!(split_server_namespace(&id), Some(("comics", "abc/def")));
        assert_eq!(split_server_namespace("raw-primary-id"), None);
        assert_eq!(split_server_namespace("@hush//odd"), None);
    }

    #[test]
    fn config_lists_primary_then_extras_and_fingerprints_them() {
        let settings = Settings {
            server_url: "https://music.example.com".into(),
            username: "alice".into(),
            token: "t".into(),
            salt: "s".into(),
            extra_servers: vec![crate::config::ExtraServer {
                id: "comics".into(),
                name: "Comics".into(),
                url: "https://comics.example.com".into(),
                username: "alice".into(),
                token: "t".into(),
                salt: "s".into(),
                ..crate::config::ExtraServer::default()
            }],
            ..Settings::default()
        };
        let sources = settings.configured_server_sources();
        assert_eq!(sources.len(), 2);
        assert_eq!(sources[0].id, PRIMARY_SERVER_ID);
        assert_eq!(sources[1].id, "comics");
        assert_eq!(settings.display_server_name_for("raw"), "music.example.com");
        assert_eq!(
            settings.display_server_name_for("@hush/comics/raw"),
            "Comics"
        );
        assert!(settings.server_fingerprint().contains("comics"));
    }

    #[tokio::test]
    async fn artists_merge_and_namespace_only_additional_sources() {
        let server = merged();
        let artists = server.artists().await.expect("artists");
        assert_eq!(artists.len(), 2);
        assert_eq!(artists[0].name, "Apple");
        assert_eq!(artists[0].id, "@hush/comics/shared-id");
        assert_eq!(
            artists[0].cover_art.as_deref(),
            Some("@hush/comics/artist-cover")
        );
        assert_eq!(artists[1].name, "Zebra");
        assert_eq!(artists[1].id, "shared-id");
    }

    #[tokio::test]
    async fn merged_pagination_combines_sources_before_slicing() {
        let server = merged();
        let first = server.songs_page("", 1, 0).await.expect("page 1");
        let second = server.songs_page("", 1, 1).await.expect("page 2");
        assert_eq!(first.len(), 1);
        assert_eq!(second.len(), 1);
        assert_eq!(first[0].id, "shared-id");
        assert_eq!(second[0].id, "@hush/comics/shared-id");
    }

    #[tokio::test]
    async fn item_lookups_route_to_the_owning_server() {
        let server = merged();
        let song = server
            .song("@hush/comics/abc")
            .await
            .expect("namespaced song");
        assert_eq!(song.id, "@hush/comics/abc");
        assert_eq!(song.album_id.as_deref(), Some("@hush/comics/album-1"));

        let stream = server.stream_url("@hush/comics/abc");
        assert_eq!(stream, "https://comics.example.com/stream?id=abc");
        let primary_stream = server.stream_url("abc");
        assert_eq!(primary_stream, "https://music.example.com/stream?id=abc");

        let cover = server.cover_url("@hush/comics/cover", 300);
        assert_eq!(cover, "https://comics.example.com/cover/300/cover");
    }

    #[tokio::test]
    async fn a_failing_source_does_not_empty_the_merged_library() {
        let mut server = merged();
        if let Some(source) = server
            .sources
            .iter_mut()
            .find(|source| source.source.id == "comics")
        {
            source.client = Arc::new(FakeServer {
                fail: true,
                ..FakeServer::new("comics.example.com")
            });
        }
        let artists = server.artists().await.expect("primary still works");
        assert_eq!(artists.len(), 1);
        assert_eq!(artists[0].id, "shared-id");
    }

    #[tokio::test]
    async fn playlist_songs_must_belong_to_one_server() {
        let server = merged();
        assert!(server
            .create_playlist(Some("Mix"), None, &["raw".into(), "@hush/comics/x".into()])
            .await
            .is_err());
        assert!(server
            .update_playlist("@hush/comics/pl", None, None, &["raw".into()], &[])
            .await
            .is_err());

        let detail = server
            .create_playlist(Some("Comics mix"), None, &["@hush/comics/a".into()])
            .await
            .expect("same-server playlist");
        assert_eq!(detail.playlist.id, "@hush/comics/new");
    }

    #[tokio::test]
    async fn all_sources_failing_surfaces_an_error() {
        let server = MergedServer {
            sources: vec![MergedSource {
                source: ServerSource {
                    id: PRIMARY_SERVER_ID.into(),
                    enabled: true,
                    is_primary: true,
                    ..ServerSource::default()
                },
                client: Arc::new(FakeServer {
                    fail: true,
                    ..FakeServer::new("music.example.com")
                }),
            }],
        };
        assert!(server.artists().await.is_err());
    }

    #[tokio::test]
    async fn a_missing_page_does_not_surface_another_sources_failure() {
        let mut server = merged();
        if let Some(source) = server
            .sources
            .iter_mut()
            .find(|source| source.source.id == "comics")
        {
            source.client = Arc::new(FakeServer {
                fail: true,
                ..FakeServer::new("comics.example.com")
            });
        }
        // Past the end of the only reachable source's list: an empty page, not
        // an error caused by the offline source.
        let page = server
            .songs_page("", 10, 5)
            .await
            .expect("end of list is not an error");
        assert!(page.is_empty());
    }

    #[tokio::test]
    async fn ids_from_a_removed_source_are_an_explicit_error() {
        let server = merged();
        assert!(server.song("@hush/gone/raw").await.is_err());
        assert!(server.album("@hush/gone/raw").await.is_err());
        assert!(server
            .create_playlist(Some("Mix"), None, &["@hush/gone/raw".into()])
            .await
            .is_err());
        // URL builders return an empty string, which callers treat as a
        // playback/cover failure instead of hitting the primary with a bogus id.
        assert!(server.stream_url("@hush/gone/raw").is_empty());
        assert!(server.cover_url("@hush/gone/raw", 300).is_empty());
        // Known sources keep working.
        assert_eq!(
            server.stream_url("raw"),
            "https://music.example.com/stream?id=raw"
        );
    }

    #[tokio::test]
    async fn ping_succeeds_while_any_source_answers() {
        let mut server = merged();
        if let Some(source) = server
            .sources
            .iter_mut()
            .find(|source| source.source.id == "comics")
        {
            source.client = Arc::new(FakeServer {
                fail: true,
                ..FakeServer::new("comics.example.com")
            });
        }
        assert!(server.ping().await.is_ok());
    }

    #[test]
    fn build_skips_a_malformed_source_instead_of_failing() {
        let settings = crate::config::Settings {
            server_url: "https://music.example.com".into(),
            username: "alice".into(),
            token: "t".into(),
            salt: "s".into(),
            extra_servers: vec![crate::config::ExtraServer {
                id: "broken".into(),
                url: "https://[".into(),
                username: "alice".into(),
                token: "t".into(),
                salt: "s".into(),
                enabled: false,
                ..crate::config::ExtraServer::default()
            }],
            ..crate::config::Settings::default()
        };
        assert!(build(&settings, reqwest::Client::new()).is_ok());

        // With no usable source left the construction error surfaces.
        let only_broken = crate::config::Settings {
            extra_servers: settings.extra_servers.clone(),
            ..crate::config::Settings::default()
        };
        assert!(build(&only_broken, reqwest::Client::new()).is_err());

        // A broken primary stays fatal: raw ids must never be re-routed to an
        // additional source.
        let broken_primary = crate::config::Settings {
            server_url: "https://[".into(),
            username: "alice".into(),
            token: "t".into(),
            salt: "s".into(),
            extra_servers: vec![crate::config::ExtraServer {
                id: "comics".into(),
                url: "https://comics.example.com".into(),
                username: "alice".into(),
                token: "t".into(),
                salt: "s".into(),
                enabled: true,
                ..crate::config::ExtraServer::default()
            }],
            ..crate::config::Settings::default()
        };
        assert!(build(&broken_primary, reqwest::Client::new()).is_err());
    }
}

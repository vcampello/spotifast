//! What was played, with enough of the session to play it again.
//!
//! This is separate from [`crate::history`]: that one counts a play after a
//! stretch of listening and merges Spotify's reports for the Recent tab. This
//! one records each listening session, with the context, the upcoming queue,
//! and the position, so the Sessions page can restore a session.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};

/// How many entries the history keeps. Older ones fall off the end.
pub const KEPT: usize = 500;

/// How many upcoming items an entry keeps, when the queue is loaded.
const QUEUED: usize = 10;

fn local_uri(uri: &str) -> bool {
    uri.starts_with("spotify:local:")
}

/// A Spotify id, or `None` for a local file whose URI has no real id in it.
fn spotify_id(uri: &str, id: Option<&str>) -> Option<String> {
    if local_uri(uri) {
        None
    } else {
        id.map(str::to_string)
    }
}

/// One upcoming item as the queue had it when the track changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QueuedItem {
    #[serde(default)]
    pub id: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub uri: String,
}

/// The latest state of one listening session.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// RFC 3339, UTC, when the session started.
    #[serde(default)]
    pub timestamp: String,
    #[serde(default)]
    pub uri: String,
    #[serde(default)]
    pub track_id: Option<String>,
    #[serde(default)]
    pub track_name: String,
    #[serde(default)]
    pub artists: Vec<String>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub context_uri: Option<String>,
    #[serde(default)]
    pub context_name: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
    #[serde(default)]
    pub is_this_device: bool,
    #[serde(default)]
    pub duration_ms: u32,
    #[serde(default)]
    pub position_ms: u32,
    #[serde(default)]
    pub is_playing: bool,
    #[serde(default)]
    pub shuffle: bool,
    #[serde(default)]
    pub repeat: String,
    #[serde(default)]
    pub art_url: Option<String>,
    /// The first few upcoming items, when the app had the queue in memory.
    #[serde(default)]
    pub queue: Option<Vec<QueuedItem>>,
}

impl Entry {
    /// Builds the entry for a confirmed track change.
    pub fn new(
        now: &crate::app::NowPlaying,
        context_uri: Option<String>,
        context_name: Option<String>,
        queue: Option<&crate::api::models::Queue>,
        is_this_device: bool,
        device_name: Option<String>,
    ) -> Self {
        let queue = queue.map(|queue| {
            queue
                .queue
                .iter()
                .take(QUEUED)
                .map(|item| QueuedItem {
                    id: spotify_id(item.uri(), item.id()),
                    name: item.name().to_string(),
                    uri: item.uri().to_string(),
                })
                .collect()
        });
        Self {
            timestamp: jiff::Timestamp::now().to_string(),
            uri: now.uri.clone(),
            track_id: spotify_id(&now.uri, now.id.as_deref()),
            track_name: now.title.clone(),
            artists: now
                .artists
                .iter()
                .map(|artist| artist.name.clone())
                .filter(|name| !name.is_empty())
                .collect(),
            album: (!now.is_episode && !now.album_name.is_empty()).then(|| now.album_name.clone()),
            context_uri: context_uri.filter(|uri| !uri.is_empty()),
            context_name: context_name.filter(|name| !name.is_empty()),
            device_name: device_name.filter(|name| !name.is_empty()),
            is_this_device,
            duration_ms: now.duration_ms,
            position_ms: now.position_ms,
            is_playing: now.playing,
            shuffle: now.shuffle,
            repeat: now.repeat.api_name().to_string(),
            art_url: now.art_small.clone().or_else(|| now.art_url.clone()),
            queue,
        }
    }
}

/// The listening history, newest session first.
#[derive(Default)]
pub struct ListeningHistory {
    entries: Vec<Entry>,
    /// The session the newest entry belongs to, while this run keeps playing
    /// it. `None` after loading the file, so a resumed run starts a new
    /// session.
    last_session: Option<String>,
    /// The timestamp of an entry whose playback was just restored, until a
    /// confirmed track change moves it to the front as the newest session.
    resuming: Option<String>,
    /// Set when the in-memory list differs from the file.
    dirty: bool,
    /// Set by the file writer when a handed-over write failed.
    failed: Arc<AtomicBool>,
}

impl ListeningHistory {
    /// Reads the history. A corrupt file is moved aside and an empty history
    /// starts, so one bad write cannot make the page unusable.
    pub fn load(path: &Path) -> Self {
        let entries = match std::fs::read_to_string(path) {
            Ok(text) if !text.trim().is_empty() => match serde_json::from_str(&text) {
                Ok(entries) => entries,
                Err(error) => {
                    let backup = backup_path(path);
                    match std::fs::rename(path, &backup) {
                        Ok(()) => log::warn!(
                            "could not read the listening history: {error}; moved it to {}",
                            backup.display()
                        ),
                        Err(rename) => log::warn!(
                            "could not read the listening history: {error}; could not move it to {}: {rename}",
                            backup.display()
                        ),
                    }
                    Vec::new()
                }
            },
            Ok(_) => Vec::new(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => {
                log::warn!("could not read the listening history: {error}");
                Vec::new()
            }
        };
        Self {
            entries,
            ..Self::default()
        }
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Marks a session for continuing when its playback starts again. The next
    /// confirmed track change moves it to the front with the new time instead
    /// of adding a duplicate row.
    pub fn resume(&mut self, index: usize) -> bool {
        let Some(entry) = self.entries.get(index) else {
            return false;
        };
        self.resuming = Some(entry.timestamp.clone());
        true
    }

    /// Forgets a resume that never started, so a later track change does not
    /// move an entry the listener abandoned.
    pub fn cancel_resume(&mut self) {
        self.resuming = None;
    }

    /// Records the latest state of `session`. A resumed session moves to the
    /// front and keeps its context. Otherwise the newest entry is updated
    /// while the same session plays, and a different session starts a new
    /// entry. A session's start time and context stay as they were.
    pub fn record(&mut self, entry: Entry, session: &str) -> bool {
        if let Some(resumed) = self.resuming.take()
            && let Some(index) = self
                .entries
                .iter()
                .position(|newest| newest.timestamp == resumed)
            && belongs_to_resumed(&self.entries[index], &entry)
        {
            let resumed = self.entries.remove(index);
            let mut entry = entry;
            entry.context_uri = resumed.context_uri.or(entry.context_uri);
            entry.context_name = resumed.context_name.or(entry.context_name);
            self.entries.insert(0, entry);
            self.entries.truncate(KEPT);
            self.last_session = Some(session.to_string());
            self.dirty = true;
            return true;
        }
        if self.last_session.as_deref() == Some(session)
            && let Some(newest) = self.entries.first_mut()
        {
            let timestamp = newest.timestamp.clone();
            let context_uri = newest.context_uri.clone();
            let context_name = if entry.context_uri == context_uri {
                entry
                    .context_name
                    .clone()
                    .or_else(|| newest.context_name.clone())
            } else {
                newest.context_name.clone()
            };
            let mut entry = entry;
            entry.timestamp = timestamp;
            entry.context_uri = context_uri;
            entry.context_name = context_name;
            *newest = entry;
            self.dirty = true;
            return true;
        }
        self.entries.insert(0, entry);
        self.entries.truncate(KEPT);
        self.last_session = Some(session.to_string());
        self.dirty = true;
        true
    }

    /// Keeps the newest entry's position up to date while it plays, so
    /// restoring it resumes where the listener left off.
    pub fn update_position(&mut self, uri: &str, position_ms: u32) {
        if let Some(entry) = self.entries.first_mut().filter(|entry| entry.uri == uri)
            && entry.position_ms != position_ms
        {
            entry.position_ms = position_ms;
            self.dirty = true;
        }
    }

    /// Removes one session. If it is the newest, a still playing session starts
    /// a fresh row on its next track change instead of overwriting the row
    /// below it.
    pub fn remove(&mut self, index: usize) -> bool {
        if index >= self.entries.len() {
            return false;
        }
        let removed = self.entries.remove(index);
        if self.resuming.as_deref() == Some(removed.timestamp.as_str()) {
            self.resuming = None;
        }
        if index == 0 {
            self.last_session = None;
        }
        self.dirty = true;
        true
    }

    pub fn clear(&mut self) {
        self.last_session = None;
        self.resuming = None;
        if self.entries.is_empty() {
            return;
        }
        self.entries.clear();
        self.dirty = true;
    }

    /// Hands the history to `files` if it changed since the last save.
    pub fn save(&mut self, files: &fastframe_file::Writer, path: &Path) {
        let failed = self.failed.swap(false, Ordering::SeqCst);
        if !std::mem::take(&mut self.dirty) && !failed {
            return;
        }
        match serde_json::to_string(&self.entries) {
            Ok(text) => {
                let failed = self.failed.clone();
                files.write_or(path, text, fastframe_file::Access::Private, move || {
                    failed.store(true, Ordering::SeqCst)
                });
            }
            Err(error) => {
                self.dirty = true;
                log::warn!("could not write the listening history: {error}");
            }
        }
    }
}

/// Whether a confirmed track belongs to the session being resumed: the same
/// context, or the exact song when the session had no context.
fn belongs_to_resumed(resumed: &Entry, entry: &Entry) -> bool {
    if !entry.uri.is_empty() && entry.uri == resumed.uri {
        return true;
    }
    resumed.context_uri.is_some() && resumed.context_uri == entry.context_uri
}

fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(".bak");
    PathBuf::from(name)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "spotifast-listening-history-{name}-{:016x}",
            rand::random::<u64>()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("listening-history.json")
    }

    fn entry(uri: &str) -> Entry {
        Entry {
            uri: uri.into(),
            track_name: format!("Song {uri}"),
            ..Entry::default()
        }
    }

    #[test]
    fn one_session_updates_the_same_entry() {
        let mut history = ListeningHistory::default();
        assert!(history.record(entry("spotify:track:a"), "session-1"));
        assert!(history.record(entry("spotify:track:b"), "session-1"));
        assert_eq!(history.entries().len(), 1);
        assert_eq!(history.entries()[0].uri, "spotify:track:b");
    }

    #[test]
    fn a_different_session_starts_a_new_entry() {
        let mut history = ListeningHistory::default();
        history.record(entry("spotify:track:a"), "session-1");
        history.record(entry("spotify:track:b"), "session-2");
        let uris: Vec<_> = history
            .entries()
            .iter()
            .map(|entry| entry.uri.as_str())
            .collect();
        assert_eq!(uris, ["spotify:track:b", "spotify:track:a"]);
    }

    #[test]
    fn a_session_keeps_its_start_time_and_context() {
        let mut first = entry("spotify:track:a");
        first.timestamp = "2026-09-01T09:00:00Z".into();
        first.context_uri = Some("spotify:playlist:mix".into());
        first.context_name = Some("Mix".into());
        let mut second = entry("spotify:track:b");
        second.timestamp = "2026-09-01T10:00:00Z".into();
        second.context_uri = Some("spotify:playlist:mix".into());
        second.context_name = Some("Mix".into());
        let mut history = ListeningHistory::default();
        history.record(first, "session-1");
        history.record(second, "session-1");
        assert_eq!(history.entries().len(), 1);
        assert_eq!(history.entries()[0].timestamp, "2026-09-01T09:00:00Z");
        assert_eq!(history.entries()[0].uri, "spotify:track:b");
        assert_eq!(
            history.entries()[0].context_uri.as_deref(),
            Some("spotify:playlist:mix")
        );
    }

    #[test]
    fn a_resumed_session_moves_to_the_front() {
        let mut older = entry("spotify:track:old");
        older.timestamp = "2026-09-01T09:00:00Z".into();
        older.context_uri = Some("spotify:playlist:mix".into());
        older.context_name = Some("Mix".into());
        let mut newer = entry("spotify:track:new");
        newer.timestamp = "2026-09-01T10:00:00Z".into();
        newer.context_uri = Some("spotify:playlist:other".into());
        let mut history = ListeningHistory::default();
        history.record(older, "session-1");
        history.record(newer, "session-2");
        assert!(history.resume(1));
        let mut resumed = entry("spotify:track:old");
        resumed.timestamp = "2026-09-02T09:00:00Z".into();
        resumed.context_uri = Some("spotify:playlist:mix".into());
        history.record(resumed, "session-3");
        assert_eq!(history.entries().len(), 2, "resuming adds no duplicate");
        assert_eq!(history.entries()[0].uri, "spotify:track:old");
        assert_eq!(history.entries()[0].timestamp, "2026-09-02T09:00:00Z");
        assert_eq!(
            history.entries()[0].context_name.as_deref(),
            Some("Mix"),
            "the resumed session keeps the context it was saved with"
        );
        assert_eq!(history.entries()[1].uri, "spotify:track:new");
    }

    #[test]
    fn a_resumed_queue_matches_its_song_without_a_context() {
        let mut first = entry("spotify:track:a");
        first.timestamp = "2026-09-01T09:00:00Z".into();
        let mut second = entry("spotify:track:b");
        second.timestamp = "2026-09-01T10:00:00Z".into();
        let mut history = ListeningHistory::default();
        history.record(first, "session-1");
        history.record(second, "session-2");
        assert!(history.resume(1));
        let mut again = entry("spotify:track:a");
        again.timestamp = "2026-09-02T09:00:00Z".into();
        history.record(again, "session-3");
        assert_eq!(history.entries().len(), 2);
        assert_eq!(history.entries()[0].uri, "spotify:track:a");
        assert_eq!(history.entries()[1].uri, "spotify:track:b");
    }

    #[test]
    fn a_resume_that_never_starts_leaves_the_entry_where_it_was() {
        let mut first = entry("spotify:track:old");
        first.timestamp = "2026-09-01T09:00:00Z".into();
        let mut second = entry("spotify:track:new");
        second.timestamp = "2026-09-01T10:00:00Z".into();
        let mut history = ListeningHistory::default();
        history.record(first, "session-1");
        history.record(second, "session-2");
        assert!(history.resume(1));
        history.cancel_resume();
        history.record(entry("spotify:track:other"), "session-3");
        assert_eq!(history.entries().len(), 3);
        assert_eq!(history.entries()[0].uri, "spotify:track:other");
        assert_eq!(history.entries()[2].uri, "spotify:track:old");
    }

    #[test]
    fn a_different_track_does_not_hijack_the_resumed_entry() {
        let mut first = entry("spotify:track:old");
        first.timestamp = "2026-09-01T09:00:00Z".into();
        let mut second = entry("spotify:track:new");
        second.timestamp = "2026-09-01T10:00:00Z".into();
        let mut history = ListeningHistory::default();
        history.record(first, "session-1");
        history.record(second, "session-2");
        assert!(history.resume(1));
        let mut elsewhere = entry("spotify:track:elsewhere");
        elsewhere.context_uri = Some("spotify:playlist:elsewhere".into());
        history.record(elsewhere, "session-3");
        assert_eq!(history.entries().len(), 3);
        assert_eq!(history.entries()[0].uri, "spotify:track:elsewhere");
        assert_eq!(history.entries()[2].uri, "spotify:track:old");
    }

    #[test]
    fn deleting_a_session_removes_only_that_one() {
        let mut history = ListeningHistory::default();
        history.record(entry("spotify:track:a"), "session-1");
        history.record(entry("spotify:track:b"), "session-2");
        assert!(history.remove(1));
        assert_eq!(history.entries().len(), 1);
        assert_eq!(history.entries()[0].uri, "spotify:track:b");
        assert!(!history.remove(4));
    }

    #[test]
    fn deleting_the_playing_session_returns_on_the_next_track() {
        let mut history = ListeningHistory::default();
        history.record(entry("spotify:track:a"), "session-1");
        history.record(entry("spotify:track:b"), "session-2");
        assert!(history.remove(0));
        assert!(history.record(entry("spotify:track:c"), "session-2"));
        assert_eq!(history.entries().len(), 2);
        assert_eq!(history.entries()[0].uri, "spotify:track:c");
        assert_eq!(
            history.entries()[1].uri,
            "spotify:track:a",
            "the older session is untouched"
        );
    }

    #[test]
    fn keeps_only_the_newest_entries() {
        let mut history = ListeningHistory::default();
        for index in 0..KEPT + 5 {
            history.record(
                entry(&format!("spotify:track:{index}")),
                &format!("session-{index}"),
            );
        }
        assert_eq!(history.entries().len(), KEPT);
        assert_eq!(
            history.entries()[0].uri,
            format!("spotify:track:{}", KEPT + 4)
        );
    }

    #[test]
    fn a_corrupt_history_is_moved_aside() {
        let path = temp_path("corrupt");
        std::fs::write(&path, "not json").unwrap();
        let history = ListeningHistory::load(&path);
        assert!(history.is_empty());
        assert_eq!(
            std::fs::read_to_string(backup_path(&path)).unwrap(),
            "not json"
        );
        assert!(!path.exists());
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn missing_values_are_null_not_absent() {
        let value = serde_json::to_value(entry("spotify:track:a")).unwrap();
        assert!(value["track_id"].is_null());
        assert!(value["album"].is_null());
        assert!(value["context_uri"].is_null());
        assert!(value["queue"].is_null());
    }

    #[test]
    fn saves_and_loads_through_the_file_writer() {
        use fastframe_file::Writer;
        use std::time::Duration;

        let path = temp_path("save");
        let files = Writer::new();
        let mut history = ListeningHistory::default();
        history.record(entry("spotify:track:a"), "session-1");
        history.record(entry("spotify:track:b"), "session-2");
        history.save(&files, &path);
        assert!(files.flush(Duration::from_secs(10)));
        let read = ListeningHistory::load(&path);
        let uris: Vec<_> = read
            .entries()
            .iter()
            .map(|entry| entry.uri.as_str())
            .collect();
        assert_eq!(uris, ["spotify:track:b", "spotify:track:a"]);
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn a_loaded_file_starts_a_new_session() {
        use fastframe_file::Writer;
        use std::time::Duration;

        let path = temp_path("new-run");
        let files = Writer::new();
        let mut history = ListeningHistory::default();
        history.record(entry("spotify:track:a"), "session-1");
        history.save(&files, &path);
        assert!(files.flush(Duration::from_secs(10)));
        let mut read = ListeningHistory::load(&path);
        read.record(entry("spotify:track:b"), "session-1");
        assert_eq!(
            read.entries().len(),
            2,
            "a new run adds a session rather than updating the loaded one"
        );
        std::fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn the_newest_position_is_kept_for_restoring() {
        let mut history = ListeningHistory::default();
        history.record(entry("spotify:track:a"), "session-1");
        history.record(entry("spotify:track:b"), "session-2");
        history.update_position("spotify:track:a", 42_000);
        assert_eq!(history.entries()[1].position_ms, 0);
        history.update_position("spotify:track:b", 12_000);
        assert_eq!(history.entries()[0].position_ms, 12_000);
    }
}

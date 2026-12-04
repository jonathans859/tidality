//! Undo and Redo.
//!
//! A change Tidality makes that can be taken back leaves a [`Change`] that takes it back.
//! Carrying that out gives the change that takes *it* back, so Undo moves changes from the
//! undo stack to the redo stack and Redo moves them back. A new change empties the redo
//! stack, as in any editor.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use tidality_player::queue::Taken;
use tokio::sync::RwLock;

use super::{Applied, CantUndo, Core, Event, Failure, FolderChange, Pending, Shared, fresh};
use crate::Session;
use crate::catalog::{Container, Favorite, FolderItem, PlaylistDetails, PlaylistItem, TrackItem};

/// How many changes Undo can go back through.
const MAX_UNDO: usize = 100;

/// A change Undo or Redo carries out.
#[derive(Debug, Clone)]
pub(super) enum Change {
    SetFavorite { item: Favorite, on: bool, name: String },
    /// Puts tracks into a playlist at these positions, lowest first.
    InsertTracks { playlist: PlaylistItem, tracks: Vec<(usize, TrackItem)> },
    /// Takes the tracks at these positions (lowest first) out of a playlist, each checked
    /// to be the one expected before it goes.
    RemoveTracks { playlist: PlaylistItem, tracks: Vec<(usize, TrackItem)> },
    /// Makes a folder and moves these playlists into it. `was`: the id of the folder it
    /// makes again, which later changes may name.
    MakeFolder { name: String, playlists: Vec<PlaylistItem>, was: Option<String> },
    /// Moves a folder's playlists to the top and removes it.
    DeleteFolder { folder: FolderItem },
    /// Gives `folder` (as it is now) the name `name`.
    RenameFolder { folder: FolderItem, name: String },
    EditPlaylist { playlist: PlaylistItem, to: PlaylistDetails },
    /// Makes a playlist again, as it was when deleted: details, folder and tracks. It gets
    /// a new uuid, so links to the old one don't reach it.
    MakePlaylist(PlaylistCopy),
    /// Deletes a playlist of the user's, keeping a copy to make it again from.
    DeletePlaylist { playlist: PlaylistItem, folder: Option<FolderItem> },
    /// Puts queue entries back where they were.
    PutBack(Taken<TrackItem>),
    /// Takes these queue entries out.
    TakeOut(Vec<u64>),
}

impl Change {
    fn is_queue(&self) -> bool {
        matches!(self, Change::PutBack(_) | Change::TakeOut(_))
    }

    /// Names what was made again by its new id.
    fn follow(&mut self, new: &NewId) {
        match new {
            NewId::Playlist { was, now } => match self {
                Change::InsertTracks { playlist, .. }
                | Change::RemoveTracks { playlist, .. }
                | Change::EditPlaylist { playlist, .. }
                | Change::DeletePlaylist { playlist, .. }
                    if playlist.uuid == *was =>
                {
                    playlist.uuid.clone_from(now);
                }
                Change::MakeFolder { playlists, .. } => {
                    playlists.iter_mut().filter(|p| p.uuid == *was).for_each(|p| p.uuid.clone_from(now));
                }
                _ => {}
            },
            NewId::Folder { was, now } => {
                let folder = match self {
                    Change::DeleteFolder { folder } | Change::RenameFolder { folder, .. } => Some(folder),
                    Change::DeletePlaylist { folder, .. } => folder.as_mut(),
                    Change::MakePlaylist(copy) => copy.folder.as_mut(),
                    _ => None,
                };
                if let Some(f) = folder.filter(|f| f.id == *was) {
                    f.id.clone_from(now);
                }
            }
        }
    }
}

/// Something made again by Undo or Redo, which TIDAL gave a new id.
enum NewId {
    Playlist { was: String, now: String },
    Folder { was: String, now: String },
}

#[derive(Debug, Clone)]
pub(super) struct PlaylistCopy {
    /// The uuid of the playlist it's a copy of, which later changes may name.
    was: String,
    details: PlaylistDetails,
    folder: Option<FolderItem>,
    /// In order. Videos aren't kept.
    tracks: Vec<TrackItem>,
}

#[derive(Default)]
pub(super) struct History {
    undo: Vec<Change>,
    redo: Vec<Change>,
}

impl History {
    pub(super) fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }

    /// Forgets the queue's changes: the queue they were made to has been replaced.
    pub(super) fn forget_queue(&mut self) {
        self.undo.retain(|c| !c.is_queue());
        self.redo.retain(|c| !c.is_queue());
    }
}

fn push(stack: &mut Vec<Change>, change: Change) {
    if stack.len() >= MAX_UNDO {
        stack.remove(0);
    }
    stack.push(change);
}

/// What carrying out a change came to.
#[derive(Default)]
pub(super) struct Outcome {
    /// What was done, for the front end.
    done: Option<Applied>,
    /// What takes back what was done.
    inverse: Option<Change>,
    /// What's left to do after a step failed, to be tried again.
    rest: Option<Change>,
    failure: Option<Failure>,
    /// What was made again, under a new id.
    new_id: Option<NewId>,
}

impl Outcome {
    fn failed(rest: Change, reason: String) -> Self {
        Self { rest: Some(rest), failure: Some(Failure::Collection(reason)), ..Self::default() }
    }

    fn did(done: Applied, inverse: Change) -> Self {
        Self { done: Some(done), inverse: Some(inverse), ..Self::default() }
    }
}

impl Shared {
    /// Keeps the change that takes back one the user just made. What was undone before
    /// can't be redone any more.
    pub(super) fn record(&self, inverse: Change) {
        let mut history = self.history.lock().unwrap();
        push(&mut history.undo, inverse);
        history.redo.clear();
    }

    /// After an undo (or redo): what takes it back goes on the other stack, what's left of
    /// it back on its own, and the front end hears what happened.
    fn finish(&self, redo: bool, outcome: Outcome) {
        {
            let mut history = self.history.lock().unwrap();
            let History { undo, redo: redos } = &mut *history;
            let (own, other) = if redo { (redos, undo) } else { (undo, redos) };
            if let Some(inverse) = outcome.inverse {
                push(other, inverse);
            }
            if let Some(rest) = outcome.rest {
                push(own, rest);
            }
            if let Some(new) = &outcome.new_id {
                own.iter_mut().chain(other.iter_mut()).for_each(|c| c.follow(new));
            }
        }
        let nothing = outcome.done.is_none() && outcome.failure.is_none();
        if let Some(what) = outcome.done {
            self.emit(Event::Undone { redo, what });
        }
        if let Some(f) = outcome.failure {
            self.fail(f);
        }
        if nothing {
            self.emit(Event::CantUndo { redo, why: CantUndo::Nothing });
        }
    }
}

impl Core {
    /// Undo, or with `redo` Redo.
    pub(super) fn step(&mut self, redo: bool) {
        if self.shared.pending.load(Ordering::SeqCst) > 0 {
            return self.shared.emit(Event::CantUndo { redo, why: CantUndo::Busy });
        }
        let change = {
            let mut history = self.shared.history.lock().unwrap();
            if redo { history.redo.pop() } else { history.undo.pop() }
        };
        let Some(change) = change else {
            return self.shared.emit(Event::CantUndo { redo, why: CantUndo::Nothing });
        };
        if change.is_queue() {
            let outcome = self.apply_to_queue(change);
            return self.shared.finish(redo, outcome);
        }
        let Some(session) = self.session.clone() else {
            // Logged out, which empties both stacks; nothing to put it back in front of.
            return;
        };
        let shared = self.shared.clone();
        let before = self.undo_task.take();
        // One after another, in the order asked: each may depend on the one before.
        self.undo_task = Some(tokio::spawn(async move {
            if let Some(before) = before {
                let _ = before.await;
            }
            let outcome = apply(&shared, &session, change).await;
            shared.finish(redo, outcome);
        }));
    }

    /// A change the user asked for that goes the same way as an undo: done through
    /// [`apply`], answered by [`Event::Changed`], kept for Undo.
    pub(super) fn change(&mut self, change: Change) {
        let Some(session) = self.session.clone() else { return };
        let shared = self.shared.clone();
        let pending = Pending::start(&shared);
        tokio::spawn(async move {
            let _pending = pending;
            let outcome = apply(&shared, &session, change).await;
            if let Some(inverse) = outcome.inverse {
                shared.record(inverse);
            }
            if let Some(done) = outcome.done {
                shared.emit(Event::Changed(done));
            }
            if let Some(f) = outcome.failure {
                shared.fail(f);
            }
        });
    }

    /// Takes entries out of the queue, for Undo to put back.
    pub(super) fn take_from_queue(&mut self, ids: &[u64]) {
        let taken = self.queue.take(ids);
        if !taken.is_empty() {
            self.shared.record(Change::PutBack(taken));
            self.queue_changed();
        }
    }

    /// Makes `tracks` the queue. What Undo and Redo kept of the old one has nowhere to go.
    pub(super) fn replace_queue(&mut self, tracks: Vec<TrackItem>, start: usize) -> Option<u64> {
        self.shared.history.lock().unwrap().forget_queue();
        self.queue.replace(tracks, start)
    }

    fn apply_to_queue(&mut self, change: Change) -> Outcome {
        match change {
            Change::PutBack(taken) => {
                let tracks: Vec<TrackItem> = taken.items().cloned().collect();
                let ids = self.queue.put_back(taken);
                // Taken out while it played, and playing still.
                if self.queue.current_id().is_none()
                    && let Some(heard) = self.heard.filter(|h| ids.contains(h))
                {
                    self.queue.set_current(heard);
                }
                self.queue_changed();
                Outcome::did(Applied::QueueIn(tracks), Change::TakeOut(ids))
            }
            Change::TakeOut(ids) => {
                let taken = self.queue.take(&ids);
                if taken.is_empty() {
                    return Outcome::default();
                }
                let tracks: Vec<TrackItem> = taken.items().cloned().collect();
                self.queue_changed();
                Outcome::did(Applied::QueueOut(tracks), Change::PutBack(taken))
            }
            other => Outcome { rest: Some(other), ..Outcome::default() },
        }
    }
}

/// Carries out a change to TIDAL. When a step of it fails, what's left is in
/// [`Outcome::rest`], unless a playlist has changed under it.
pub(super) async fn apply(shared: &Arc<Shared>, session: &RwLock<Session>, change: Change) -> Outcome {
    let s = match fresh(shared, session).await {
        Ok(s) => s,
        Err(e) => return Outcome::failed(change, e),
    };
    let _permit = shared.throttle.acquire().await;
    match change {
        Change::SetFavorite { item, on, name } => match s.set_favorite(&item, on).await {
            Ok(()) => Outcome::did(
                Applied::Favorite { item: item.clone(), on, name: name.clone() },
                Change::SetFavorite { item, on: !on, name },
            ),
            Err(e) => Outcome::failed(Change::SetFavorite { item, on, name }, e.to_string()),
        },
        Change::InsertTracks { playlist, tracks } => {
            // Lowest first: each goes where it was, the ones after it following on.
            let mut done = Vec::new();
            let mut left = tracks.into_iter().peekable();
            let mut failure = None;
            while let Some((index, track)) = left.peek() {
                match s.insert_into_playlist(&playlist.uuid, *index as u64, &[track.id]).await {
                    Ok(()) => done.extend(left.next()),
                    Err(e) => {
                        failure = Some(Failure::Collection(e.to_string()));
                        break;
                    }
                }
            }
            let rest: Vec<_> = left.collect();
            let rest = (!rest.is_empty()).then(|| Change::InsertTracks { playlist: playlist.clone(), tracks: rest });
            if done.is_empty() {
                return Outcome { rest, failure, ..Outcome::default() };
            }
            Outcome {
                inverse: Some(Change::RemoveTracks { playlist: playlist.clone(), tracks: done.clone() }),
                done: Some(Applied::TracksIn { playlist, tracks: done }),
                rest,
                failure,
                new_id: None,
            }
        }
        Change::RemoveTracks { playlist, mut tracks } => {
            // Highest first, so the positions still to go don't shift.
            let mut gone = Vec::new();
            let mut failure = None;
            let mut rest = None;
            while let Some((index, track)) = tracks.pop() {
                match s.remove_from_playlist(&playlist.uuid, index as u64, track.id).await {
                    Ok(Some(_)) => gone.push((index, track)),
                    Ok(None) => {
                        failure = Some(Failure::PlaylistChanged { playlist: playlist.clone() });
                        break;
                    }
                    Err(e) => {
                        tracks.push((index, track));
                        rest = Some(Change::RemoveTracks { playlist: playlist.clone(), tracks: std::mem::take(&mut tracks) });
                        failure = Some(Failure::Collection(e.to_string()));
                        break;
                    }
                }
            }
            if gone.is_empty() {
                return Outcome { rest, failure, ..Outcome::default() };
            }
            let positions = gone.iter().map(|(i, _)| *i).collect();
            gone.reverse();
            Outcome {
                inverse: Some(Change::InsertTracks { playlist: playlist.clone(), tracks: gone.clone() }),
                done: Some(Applied::TracksOut { playlist, positions, tracks: gone.into_iter().map(|(_, t)| t).collect() }),
                rest,
                failure,
                new_id: None,
            }
        }
        Change::MakeFolder { name, playlists, was } => match s.create_folder(&name).await {
            Ok(mut folder) => {
                let uuids: Vec<String> = playlists.iter().map(|p| p.uuid.clone()).collect();
                let moved = if uuids.is_empty() { Ok(()) } else { s.move_to_folder(&uuids, Some(&folder.id)).await };
                // Made but left empty, the playlists stay at the top: said, not retried.
                let (playlists, failure) = match moved {
                    Ok(()) => (playlists, None),
                    Err(e) => (Vec::new(), Some(Failure::Collection(e.to_string()))),
                };
                folder.count = playlists.len() as u32;
                Outcome {
                    inverse: Some(Change::DeleteFolder { folder: folder.clone() }),
                    new_id: was.map(|was| NewId::Folder { was, now: folder.id.clone() }),
                    done: Some(Applied::Folder(FolderChange::Created { folder, playlists })),
                    failure,
                    rest: None,
                }
            }
            Err(e) => Outcome::failed(Change::MakeFolder { name, playlists, was }, e.to_string()),
        },
        Change::DeleteFolder { folder } => match s.delete_folder(&folder.id).await {
            Ok(playlists) => Outcome::did(
                Applied::Folder(FolderChange::Deleted { folder: folder.clone(), moved: playlists.len() }),
                Change::MakeFolder { name: folder.name, playlists, was: Some(folder.id) },
            ),
            Err(e) => Outcome::failed(Change::DeleteFolder { folder }, e.to_string()),
        },
        Change::RenameFolder { folder, name } => match s.rename_folder(&folder.id, &name).await {
            Ok(()) => {
                let renamed = FolderItem { name: name.clone(), ..folder.clone() };
                Outcome::did(
                    Applied::Folder(FolderChange::Renamed { folder: folder.clone(), name }),
                    Change::RenameFolder { folder: renamed, name: folder.name },
                )
            }
            Err(e) => Outcome::failed(Change::RenameFolder { folder, name }, e.to_string()),
        },
        Change::EditPlaylist { playlist, to } => {
            let edited = async {
                let from = s.playlist_details(&playlist.uuid).await?;
                s.edit_playlist(&playlist.uuid, &from, &to).await?;
                Ok::<_, crate::TidalError>(from)
            }
            .await;
            match edited {
                Ok(from) => {
                    let now = PlaylistItem { title: to.title.clone(), ..playlist };
                    Outcome::did(
                        Applied::PlaylistEdited { playlist: now.clone(), from: from.clone(), to },
                        Change::EditPlaylist { playlist: now, to: from },
                    )
                }
                Err(e) => Outcome::failed(Change::EditPlaylist { playlist, to }, e.to_string()),
            }
        }
        Change::DeletePlaylist { playlist, folder } => {
            let deleted = async {
                let details = s.playlist_details(&playlist.uuid).await?;
                let tracks = s.container_tracks(&Container::Playlist(playlist.clone())).await?;
                s.delete_playlist(&playlist.uuid).await?;
                Ok::<_, crate::TidalError>(PlaylistCopy { was: playlist.uuid.clone(), details, folder: folder.clone(), tracks })
            }
            .await;
            match deleted {
                Ok(copy) => Outcome::did(Applied::PlaylistDeleted { playlist }, Change::MakePlaylist(copy)),
                Err(e) => Outcome::failed(Change::DeletePlaylist { playlist, folder }, e.to_string()),
            }
        }
        Change::MakePlaylist(copy) => {
            let ids: Vec<u64> = copy.tracks.iter().map(|t| t.id).collect();
            let folder_id = copy.folder.as_ref().map(|f| f.id.as_str());
            match s.make_playlist(&copy.details, folder_id, &ids).await {
                Ok((playlist, filled)) => Outcome {
                    inverse: Some(Change::DeletePlaylist { playlist: playlist.clone(), folder: copy.folder.clone() }),
                    new_id: Some(NewId::Playlist { was: copy.was.clone(), now: playlist.uuid.clone() }),
                    done: Some(Applied::PlaylistMade { playlist, folder: copy.folder }),
                    // Made, but not all its tracks went back in: said, not retried.
                    failure: filled.err().map(|e| Failure::Collection(e.to_string())),
                    rest: None,
                },
                Err(e) => Outcome::failed(Change::MakePlaylist(copy), e.to_string()),
            }
        }
        // On the engine's own thread, which has the queue.
        queue @ (Change::PutBack(_) | Change::TakeOut(_)) => Outcome { rest: Some(queue), ..Outcome::default() },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn playlist(uuid: &str) -> PlaylistItem {
        PlaylistItem { uuid: uuid.to_owned(), title: "Mine".to_owned(), track_count: None, owned: true }
    }

    fn folder(id: &str) -> FolderItem {
        FolderItem { id: id.to_owned(), name: "Old".to_owned(), count: 1 }
    }

    #[test]
    fn a_playlist_made_again_is_named_by_its_new_uuid() {
        let mut history = History::default();
        history.undo.push(Change::EditPlaylist { playlist: playlist("old"), to: PlaylistDetails::default() });
        history.redo.push(Change::InsertTracks { playlist: playlist("old"), tracks: Vec::new() });
        history.redo.push(Change::RemoveTracks { playlist: playlist("other"), tracks: Vec::new() });
        let new = NewId::Playlist { was: "old".to_owned(), now: "new".to_owned() };
        history.undo.iter_mut().chain(history.redo.iter_mut()).for_each(|c| c.follow(&new));
        assert!(matches!(&history.undo[0], Change::EditPlaylist { playlist, .. } if playlist.uuid == "new"));
        assert!(matches!(&history.redo[0], Change::InsertTracks { playlist, .. } if playlist.uuid == "new"));
        assert!(matches!(&history.redo[1], Change::RemoveTracks { playlist, .. } if playlist.uuid == "other"));
    }

    #[test]
    fn a_folder_made_again_is_named_by_its_new_id() {
        let mut changes = [
            Change::RenameFolder { folder: folder("f1"), name: "New".to_owned() },
            Change::DeletePlaylist { playlist: playlist("p"), folder: Some(folder("f1")) },
            Change::DeleteFolder { folder: folder("f2") },
        ];
        let new = NewId::Folder { was: "f1".to_owned(), now: "f9".to_owned() };
        changes.iter_mut().for_each(|c| c.follow(&new));
        assert!(matches!(&changes[0], Change::RenameFolder { folder, .. } if folder.id == "f9"));
        assert!(matches!(&changes[1], Change::DeletePlaylist { folder: Some(f), .. } if f.id == "f9"));
        assert!(matches!(&changes[2], Change::DeleteFolder { folder } if folder.id == "f2"));
    }

    #[test]
    fn replacing_the_queue_forgets_only_its_changes() {
        let mut history = History::default();
        history.undo.push(Change::TakeOut(vec![1]));
        history.undo.push(Change::DeleteFolder { folder: folder("f") });
        history.redo.push(Change::TakeOut(vec![2]));
        history.forget_queue();
        assert_eq!(history.undo.len(), 1);
        assert!(history.redo.is_empty());
    }

    #[test]
    fn the_oldest_change_goes_past_the_limit() {
        let mut stack = Vec::new();
        for i in 0..=MAX_UNDO as u64 {
            push(&mut stack, Change::TakeOut(vec![i]));
        }
        assert_eq!(stack.len(), MAX_UNDO);
        assert!(matches!(&stack[0], Change::TakeOut(ids) if ids == &[1]));
    }
}

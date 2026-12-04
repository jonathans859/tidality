//! The play queue: what plays, in which order, and what comes next.
//!
//! Plain data with no I/O, generic over the item, so a front end or an FFI layer can
//! keep one too. Every entry gets an id that stays the same through reordering,
//! shuffling and removals, so a list showing the queue can keep its selection on it.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Repeat {
    #[default]
    Off,
    /// Start again at the top after the last entry.
    All,
    /// Play the current entry again when it ends. Next and Previous still move.
    One,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry<T> {
    pub id: u64,
    pub item: T,
}

/// Where the queue stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Position {
    /// This index is the current entry.
    At(usize),
    /// Nothing in the queue is current; the next entry is at this index (it may be the
    /// length, then nothing follows). The current entry was removed, or nothing played yet.
    Before(usize),
}

/// What's kept of a queue between runs. Entry ids aren't: they're given anew.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Saved<T> {
    /// In the order they play.
    pub items: Vec<T>,
    /// The current item, or with `playing` false the one that comes next.
    pub at: usize,
    pub playing: bool,
    /// While shuffled: the order to go back to, as indices into `items`.
    #[serde(default)]
    pub unshuffled: Vec<usize>,
}

/// Entries taken out of a queue, with where they were, to be put back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Taken<T> {
    /// Lowest index first: (index in the queue, index in the unshuffled order, entry).
    entries: Vec<(usize, Option<usize>, Entry<T>)>,
}

impl<T> Taken<T> {
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// In the order they were in the queue.
    pub fn items(&self) -> impl Iterator<Item = &T> {
        self.entries.iter().map(|(_, _, e)| &e.item)
    }
}

#[derive(Debug, Clone)]
pub struct Queue<T> {
    entries: Vec<Entry<T>>,
    position: Position,
    next_id: u64,
    shuffle: bool,
    /// While shuffled: the ids in the order they had before, to go back to.
    unshuffled: Vec<u64>,
    repeat: Repeat,
    rng: u64,
}

impl<T: Clone> Queue<T> {
    /// An empty queue. `seed` only drives shuffling; any value works.
    pub fn new(seed: u64) -> Self {
        Self {
            entries: Vec::new(),
            position: Position::Before(0),
            next_id: 1,
            shuffle: false,
            unshuffled: Vec::new(),
            repeat: Repeat::Off,
            rng: seed | 1,
        }
    }

    pub fn entries(&self) -> &[Entry<T>] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn shuffle(&self) -> bool {
        self.shuffle
    }

    pub fn repeat(&self) -> Repeat {
        self.repeat
    }

    pub fn set_repeat(&mut self, repeat: Repeat) {
        self.repeat = repeat;
    }

    pub fn current(&self) -> Option<&Entry<T>> {
        match self.position {
            Position::At(i) => self.entries.get(i),
            Position::Before(_) => None,
        }
    }

    pub fn current_id(&self) -> Option<u64> {
        self.current().map(|e| e.id)
    }

    pub fn get(&self, id: u64) -> Option<&Entry<T>> {
        self.entries.iter().find(|e| e.id == id)
    }

    fn index_of(&self, id: u64) -> Option<usize> {
        self.entries.iter().position(|e| e.id == id)
    }

    fn wrap(&mut self, items: impl IntoIterator<Item = T>) -> Vec<Entry<T>> {
        items
            .into_iter()
            .map(|item| {
                let id = self.next_id;
                self.next_id += 1;
                Entry { id, item }
            })
            .collect()
    }

    pub fn save(&self) -> Saved<T> {
        let (at, playing) = match self.position {
            Position::At(i) => (i, true),
            Position::Before(i) => (i, false),
        };
        Saved {
            items: self.entries.iter().map(|e| e.item.clone()).collect(),
            at,
            playing,
            unshuffled: self.unshuffled.iter().filter_map(|id| self.index_of(*id)).collect(),
        }
    }

    /// Takes over what was saved, keeping the shuffle and repeat set. Returns the current
    /// entry's id, if one was current.
    pub fn restore(&mut self, saved: Saved<T>) -> Option<u64> {
        self.entries = self.wrap(saved.items);
        let len = self.entries.len();
        self.position = if saved.playing && saved.at < len { Position::At(saved.at) } else { Position::Before(saved.at.min(len)) };
        self.unshuffled.clear();
        if self.shuffle {
            let mut seen = vec![false; len];
            let whole = saved.unshuffled.len() == len && saved.unshuffled.iter().all(|i| *i < len && !std::mem::replace(&mut seen[*i], true));
            // Anything else was saved unshuffled, or is damaged: the order as it is will do.
            let order: Vec<usize> = if whole { saved.unshuffled } else { (0..len).collect() };
            self.unshuffled = order.into_iter().map(|i| self.entries[i].id).collect();
        }
        self.current_id()
    }

    /// Replaces everything with `items`, `start` becoming current. With shuffle on,
    /// `start` goes first and the rest is shuffled. Returns the new current id.
    pub fn replace(&mut self, items: Vec<T>, start: usize) -> Option<u64> {
        self.entries = self.wrap(items);
        self.unshuffled.clear();
        if self.entries.is_empty() {
            self.position = Position::Before(0);
            return None;
        }
        let start = start.min(self.entries.len() - 1);
        self.position = Position::At(start);
        if self.shuffle {
            self.unshuffled = self.entries.iter().map(|e| e.id).collect();
            let first = self.entries.remove(start);
            self.entries.insert(0, first);
            self.position = Position::At(0);
            self.shuffle_after(0);
        }
        self.current_id()
    }

    /// Adds `items` at the end. Returns their ids.
    pub fn append(&mut self, items: Vec<T>) -> Vec<u64> {
        let new = self.wrap(items);
        let ids = new.iter().map(|e| e.id).collect::<Vec<_>>();
        if self.shuffle {
            self.unshuffled.extend(&ids);
        }
        self.entries.extend(new);
        ids
    }

    /// Puts `items` right after the current entry, in their order. Returns their ids.
    pub fn insert_next(&mut self, items: Vec<T>) -> Vec<u64> {
        let new = self.wrap(items);
        let ids = new.iter().map(|e| e.id).collect::<Vec<_>>();
        let at = match self.position {
            Position::At(i) => i + 1,
            Position::Before(i) => i,
        };
        if self.shuffle {
            // Unshuffling puts them after the current entry too.
            let after = self.current_id().and_then(|id| self.unshuffled.iter().position(|u| *u == id));
            let at = after.map_or(0, |p| p + 1);
            self.unshuffled.splice(at..at, ids.iter().copied());
        }
        self.entries.splice(at..at, new);
        ids
    }

    /// Takes an entry out. Removing the current one leaves nothing current, and the
    /// entry after it next.
    pub fn remove(&mut self, id: u64) -> Option<Entry<T>> {
        let index = self.index_of(id)?;
        let entry = self.entries.remove(index);
        self.unshuffled.retain(|u| *u != id);
        self.position = match self.position {
            Position::At(i) if i == index => Position::Before(index),
            Position::At(i) if i > index => Position::At(i - 1),
            Position::Before(i) if i > index => Position::Before(i - 1),
            p => p,
        };
        Some(entry)
    }

    /// Takes these entries out, as [`Queue::remove`] would one by one, and keeps where
    /// they were for [`Queue::put_back`]. Ids not in the queue are passed over.
    pub fn take(&mut self, ids: &[u64]) -> Taken<T> {
        let mut found: Vec<(usize, Option<usize>, u64)> = ids
            .iter()
            .filter_map(|id| Some((self.index_of(*id)?, self.unshuffled.iter().position(|u| u == id), *id)))
            .collect();
        found.sort_unstable_by_key(|f| f.0);
        found.dedup_by_key(|f| f.0);
        // Highest first, so the indices still to go stay right.
        let mut entries: Vec<_> =
            found.into_iter().rev().filter_map(|(index, order, id)| Some((index, order, self.remove(id)?))).collect();
        entries.reverse();
        Taken { entries }
    }

    /// Puts entries taken out back where they were, ids and all, or at the end if the
    /// queue has grown shorter since. An entry that was current comes back as what plays
    /// next; make it current again if it's still playing. Returns their ids.
    pub fn put_back(&mut self, taken: Taken<T>) -> Vec<u64> {
        let mut orders: Vec<(usize, u64)> = Vec::new();
        let mut ids = Vec::with_capacity(taken.entries.len());
        for (index, order, entry) in taken.entries {
            let at = index.min(self.entries.len());
            self.position = match self.position {
                Position::At(i) if i >= at => Position::At(i + 1),
                Position::Before(i) if i > at => Position::Before(i + 1),
                p => p,
            };
            ids.push(entry.id);
            if self.shuffle {
                orders.push((order.unwrap_or(at), entry.id));
            }
            self.entries.insert(at, entry);
        }
        // Lowest first, as in the queue, so each lands where it was.
        orders.sort_unstable_by_key(|o| o.0);
        for (order, id) in orders {
            let at = order.min(self.unshuffled.len());
            self.unshuffled.insert(at, id);
        }
        ids
    }

    /// The ids of every entry but the current one.
    pub fn others(&self) -> Vec<u64> {
        let current = self.current_id();
        self.entries.iter().map(|e| e.id).filter(|id| Some(*id) != current).collect()
    }

    /// Takes out everything but the current entry.
    pub fn clear_others(&mut self) {
        let keep = self.current().cloned();
        self.unshuffled.clear();
        match keep {
            Some(entry) => {
                if self.shuffle {
                    self.unshuffled.push(entry.id);
                }
                self.entries = vec![entry];
                self.position = Position::At(0);
            }
            None => {
                self.entries.clear();
                self.position = Position::Before(0);
            }
        }
    }

    /// Makes `id` current. Returns false if it isn't in the queue.
    pub fn set_current(&mut self, id: u64) -> bool {
        match self.index_of(id) {
            Some(i) => {
                self.position = Position::At(i);
                true
            }
            None => false,
        }
    }

    /// Nothing is current any more; the queue goes on from where it was.
    /// Empties the queue.
    pub fn clear(&mut self) {
        self.entries.clear();
        self.unshuffled.clear();
        self.position = Position::Before(0);
    }

    pub fn leave_current(&mut self) {
        if let Position::At(i) = self.position {
            self.position = Position::Before(i + 1);
        }
    }

    /// What plays when the current entry ends by itself (Repeat One plays it again).
    pub fn upcoming(&self) -> Option<u64> {
        if self.repeat == Repeat::One
            && let Some(id) = self.current_id()
        {
            return Some(id);
        }
        self.after_current()
    }

    /// What Next goes to.
    pub fn after_current(&self) -> Option<u64> {
        let next = match self.position {
            Position::At(i) => i + 1,
            Position::Before(i) => i,
        };
        match self.entries.get(next) {
            Some(e) => Some(e.id),
            None if self.repeat != Repeat::Off => self.entries.first().map(|e| e.id),
            None => None,
        }
    }

    /// What Previous goes to.
    pub fn before_current(&self) -> Option<u64> {
        let i = match self.position {
            Position::At(i) | Position::Before(i) => i,
        };
        match i.checked_sub(1).and_then(|p| self.entries.get(p)) {
            Some(e) => Some(e.id),
            None if self.repeat != Repeat::Off => self.entries.last().map(|e| e.id),
            None => None,
        }
    }

    /// Turns shuffling on (the entries after the current one are shuffled) or off (the
    /// order from before comes back, with entries added since at the end).
    pub fn set_shuffle(&mut self, on: bool) {
        if on == self.shuffle {
            return;
        }
        self.shuffle = on;
        if on {
            self.unshuffled = self.entries.iter().map(|e| e.id).collect();
            let from = match self.position {
                Position::At(i) => i,
                Position::Before(i) => i.saturating_sub(1),
            };
            self.shuffle_after(from);
            return;
        }
        let current = self.current_id();
        let rank = |id: u64, order: &[u64]| order.iter().position(|u| *u == id).unwrap_or(usize::MAX);
        let order = std::mem::take(&mut self.unshuffled);
        // A stable sort keeps entries added while shuffled in the order they came.
        self.entries.sort_by_key(|e| rank(e.id, &order));
        if let Some(id) = current {
            self.set_current(id);
        } else {
            self.position = Position::Before(0);
        }
    }

    /// Shuffles the entries after index `from` (Fisher-Yates over xorshift).
    fn shuffle_after(&mut self, from: usize) {
        let start = from + 1;
        if start >= self.entries.len() {
            return;
        }
        let tail = &mut self.entries[start..];
        for i in (1..tail.len()).rev() {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 7;
            self.rng ^= self.rng << 17;
            let j = (self.rng % (i as u64 + 1)) as usize;
            tail.swap(i, j);
        }
    }
}

#[cfg(test)]
mod saved_tests {
    use super::*;

    #[test]
    fn save_and_restore_keep_order_place_and_unshuffled_order() {
        let mut q = Queue::new(7);
        q.replace((0..10).collect(), 3);
        q.set_shuffle(true);
        let saved = q.save();
        let mut back = Queue::new(1);
        back.set_shuffle(true);
        let current = back.restore(saved.clone());
        assert_eq!(back.current().map(|e| e.item), Some(3));
        assert_eq!(current, back.current_id());
        let items = |q: &Queue<i32>| q.entries().iter().map(|e| e.item).collect::<Vec<_>>();
        assert_eq!(items(&back), items(&q));
        back.set_shuffle(false);
        assert_eq!(items(&back), (0..10).collect::<Vec<_>>());

        // Nothing current: the next one stays next.
        q.leave_current();
        let mut back = Queue::new(1);
        assert_eq!(back.restore(q.save()), None);
        assert_eq!(back.after_current().and_then(|id| back.get(id)).map(|e| e.item), q.after_current().and_then(|id| q.get(id)).map(|e| e.item));

        // A damaged order is ignored.
        let mut bad = saved;
        bad.unshuffled = vec![0, 0];
        let mut back = Queue::new(1);
        back.set_shuffle(true);
        back.restore(bad);
        back.set_shuffle(false);
        assert_eq!(back.len(), 10);
    }
}

#[cfg(test)]
mod put_back_tests {
    use super::*;

    fn items(q: &Queue<u32>) -> Vec<u32> {
        q.entries().iter().map(|e| e.item).collect()
    }

    fn queue(n: u32, start: usize) -> Queue<u32> {
        let mut q = Queue::new(7);
        q.replace((0..n).collect(), start);
        q
    }

    fn id_of(q: &Queue<u32>, item: u32) -> u64 {
        q.entries().iter().find(|e| e.item == item).unwrap().id
    }

    #[test]
    fn one_entry_comes_back_where_it_was_with_its_id() {
        let mut q = queue(5, 3);
        let id = id_of(&q, 1);
        let taken = q.take(&[id]);
        assert_eq!(items(&q), [0, 2, 3, 4]);
        assert_eq!(q.current().map(|e| e.item), Some(3));
        assert_eq!(q.put_back(taken), [id]);
        assert_eq!(items(&q), [0, 1, 2, 3, 4]);
        assert_eq!(q.current().map(|e| e.item), Some(3));
        assert_eq!(id_of(&q, 1), id);
    }

    #[test]
    fn clearing_all_but_the_current_one_is_undone() {
        let mut q = queue(6, 2);
        let taken = q.take(&q.others());
        assert_eq!(items(&q), [2]);
        assert_eq!(taken.items().copied().collect::<Vec<_>>(), [0, 1, 3, 4, 5]);
        q.put_back(taken);
        assert_eq!(items(&q), [0, 1, 2, 3, 4, 5]);
        assert_eq!(q.current().map(|e| e.item), Some(2));
    }

    #[test]
    fn the_current_entry_comes_back_as_next() {
        let mut q = queue(4, 1);
        let current = q.current_id().unwrap();
        let taken = q.take(&[current]);
        assert_eq!(q.current(), None);
        q.put_back(taken);
        assert_eq!(items(&q), [0, 1, 2, 3]);
        assert_eq!(q.after_current(), Some(current));
        assert!(q.set_current(current));
    }

    #[test]
    fn removals_undone_in_reverse_order_restore_the_queue() {
        let mut q = queue(5, 0);
        let a = q.take(&[id_of(&q, 4)]);
        let b = q.take(&[id_of(&q, 2)]);
        let c = q.take(&[id_of(&q, 3)]);
        assert_eq!(items(&q), [0, 1]);
        for t in [c, b, a] {
            q.put_back(t);
        }
        assert_eq!(items(&q), [0, 1, 2, 3, 4]);
    }

    #[test]
    fn a_shorter_queue_takes_them_at_the_end() {
        let mut q = queue(5, 0);
        let taken = q.take(&[id_of(&q, 4)]);
        q.take(&[id_of(&q, 1), id_of(&q, 2)]);
        q.put_back(taken);
        assert_eq!(items(&q), [0, 3, 4]);
    }

    #[test]
    fn the_unshuffled_order_comes_back_too() {
        let mut q = queue(8, 0);
        q.set_shuffle(true);
        let shuffled = items(&q);
        let taken = q.take(&q.others());
        q.put_back(taken);
        assert_eq!(items(&q), shuffled);
        q.set_shuffle(false);
        assert_eq!(items(&q), (0..8).collect::<Vec<_>>());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(n: u32) -> Queue<u32> {
        let mut q = Queue::new(7);
        q.replace((0..n).collect(), 0);
        q
    }

    fn items(q: &Queue<u32>) -> Vec<u32> {
        q.entries().iter().map(|e| e.item).collect()
    }

    fn item(q: &Queue<u32>, id: Option<u64>) -> Option<u32> {
        id.and_then(|id| q.get(id)).map(|e| e.item)
    }

    #[test]
    fn plays_through_and_stops_at_the_end() {
        let mut q = queue(3);
        assert_eq!(q.current().map(|e| e.item), Some(0));
        assert_eq!(item(&q, q.upcoming()), Some(1));
        q.set_current(q.upcoming().unwrap());
        q.set_current(q.upcoming().unwrap());
        assert_eq!(q.current().map(|e| e.item), Some(2));
        assert_eq!(q.upcoming(), None);
        assert_eq!(item(&q, q.before_current()), Some(1));
    }

    #[test]
    fn repeat_all_wraps_and_repeat_one_stays() {
        let mut q = queue(2);
        q.set_current(q.after_current().unwrap());
        q.set_repeat(Repeat::All);
        assert_eq!(item(&q, q.upcoming()), Some(0));
        q.set_repeat(Repeat::One);
        assert_eq!(item(&q, q.upcoming()), Some(1));
        assert_eq!(item(&q, q.after_current()), Some(0), "Next still moves on");
    }

    #[test]
    fn starts_where_asked() {
        let mut q = Queue::new(1);
        q.replace(vec![10, 11, 12], 1);
        assert_eq!(q.current().map(|e| e.item), Some(11));
        assert_eq!(item(&q, q.before_current()), Some(10));
    }

    #[test]
    fn insert_next_goes_after_the_current_entry() {
        let mut q = queue(3);
        q.append(vec![9]);
        q.insert_next(vec![7, 8]);
        assert_eq!(items(&q), [0, 7, 8, 1, 2, 9]);
    }

    #[test]
    fn removing_the_current_entry_keeps_the_place() {
        let mut q = queue(3);
        q.set_current(q.entries()[1].id);
        q.remove(q.entries()[1].id);
        assert_eq!(q.current(), None);
        assert_eq!(item(&q, q.upcoming()), Some(2));
        assert_eq!(item(&q, q.before_current()), Some(0));
    }

    #[test]
    fn removing_an_earlier_entry_keeps_the_current_one() {
        let mut q = queue(3);
        q.set_current(q.entries()[2].id);
        q.remove(q.entries()[0].id);
        assert_eq!(q.current().map(|e| e.item), Some(2));
    }

    #[test]
    fn shuffle_keeps_everything_and_unshuffle_restores() {
        let mut q = queue(20);
        q.set_current(q.entries()[3].id);
        q.set_shuffle(true);
        assert_eq!(&items(&q)[..4], [0, 1, 2, 3], "played and current entries stay put");
        assert_ne!(&items(&q)[4..], (4..20).collect::<Vec<_>>(), "the rest moved");
        let mut sorted = items(&q);
        sorted.sort_unstable();
        assert_eq!(sorted, (0..20).collect::<Vec<_>>());
        q.append(vec![99]);
        q.set_shuffle(false);
        let mut expected: Vec<u32> = (0..20).collect();
        expected.push(99);
        assert_eq!(items(&q), expected);
        assert_eq!(q.current().map(|e| e.item), Some(3));
    }

    #[test]
    fn replace_while_shuffled_starts_with_the_chosen_entry() {
        let mut q = Queue::new(3);
        q.set_shuffle(true);
        q.replace((0..10).collect(), 5);
        assert_eq!(items(&q)[0], 5);
        assert_eq!(q.current().map(|e| e.item), Some(5));
        q.set_shuffle(false);
        assert_eq!(items(&q), (0..10).collect::<Vec<_>>());
        assert_eq!(q.current().map(|e| e.item), Some(5));
    }

    #[test]
    fn ids_survive_reordering() {
        let mut q = queue(10);
        let ids: Vec<u64> = q.entries().iter().map(|e| e.id).collect();
        q.set_shuffle(true);
        for (n, id) in ids.iter().enumerate() {
            assert_eq!(q.get(*id).map(|e| e.item), Some(n as u32));
        }
    }

    #[test]
    fn clear_keeps_only_the_current_entry() {
        let mut q = queue(5);
        q.set_current(q.entries()[2].id);
        q.clear_others();
        assert_eq!(items(&q), [2]);
        assert_eq!(q.upcoming(), None);
    }
}

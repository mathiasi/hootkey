// SPDX-License-Identifier: GPL-3.0-or-later
//! The newest frame, from the camera's queue to the thread that reads it. A
//! frame that isn't taken in time is dropped for the next one, and counted.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

#[derive(Debug)]
pub struct Newest<T> {
    inner: Mutex<Inner<T>>,
    changed: Condvar,
}

#[derive(Debug)]
struct Inner<T> {
    item: Option<T>,
    closed: bool,
    put: u64,
    replaced: u64,
}

impl<T> Default for Newest<T> {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner {
                item: None,
                closed: false,
                put: 0,
                replaced: 0,
            }),
            changed: Condvar::new(),
        }
    }
}

impl<T> Newest<T> {
    fn inner(&self) -> MutexGuard<'_, Inner<T>> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Leaves `item` in place of one not taken yet. After `close` it's
    /// dropped at once.
    pub fn put(&self, item: T) {
        let mut i = self.inner();
        if i.closed {
            return;
        }
        i.put += 1;
        let old = i.item.replace(item);
        i.replaced += u64::from(old.is_some());
        drop(i);
        self.changed.notify_all();
        drop(old);
    }

    /// Waits up to `timeout` for an item.
    pub fn take(&self, timeout: Duration) -> Option<T> {
        self.changed
            .wait_timeout_while(self.inner(), timeout, |i| i.item.is_none() && !i.closed)
            .unwrap_or_else(PoisonError::into_inner)
            .0
            .item
            .take()
    }

    /// Items put so far, and those of them replaced before they were taken.
    pub fn counts(&self) -> (u64, u64) {
        let i = self.inner();
        (i.put, i.replaced)
    }

    /// Drops the item there is and any that comes, so no frame outlives its
    /// camera.
    pub fn close(&self) {
        let mut i = self.inner();
        i.closed = true;
        let old = i.item.take();
        drop(i);
        self.changed.notify_all();
        drop(old);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn only_the_newest_is_kept() {
        let n = Newest::default();
        assert_eq!(n.take(Duration::ZERO), None);
        (1..=3).for_each(|i| n.put(i));
        assert_eq!(n.take(Duration::ZERO), Some(3));
        assert_eq!(n.take(Duration::ZERO), None);
        assert_eq!(n.counts(), (3, 2));
    }

    #[test]
    fn nothing_is_kept_once_closed() {
        let n = Arc::new(Newest::default());
        let frame = Arc::new(());
        n.put(frame.clone());
        n.close();
        n.put(frame.clone());
        assert_eq!(Arc::strong_count(&frame), 1);
        // Closing ends a wait, too.
        assert_eq!(n.take(Duration::from_secs(60)), None);
    }

    #[test]
    fn a_wait_ends_when_an_item_comes() {
        let n = Arc::new(Newest::default());
        let there = n.clone();
        let t = std::thread::spawn(move || there.take(Duration::from_secs(60)));
        n.put(7);
        assert_eq!(t.join().unwrap(), Some(7));
    }
}

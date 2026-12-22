// SPDX-License-Identifier: GPL-3.0-or-later

use std::sync::{LockResult, Mutex, MutexGuard, PoisonError};

/// Locks `mutex`, also when it is poisoned: when a thread panicked while it
/// held the lock.
///
/// Most panics end only their own thread, or one call of a keyboard or mouse
/// hook, and the rest of Hootkey goes on. It still needs what the lock guards,
/// if only to let go of the keyboard or to stop. A panic at the lock would end
/// one thread after another for a single fault. In a mock, it would hide what
/// the mock recorded from the asserts that come after a panicked test thread.
///
/// What the lock guards is as the panic left it, so a change in several steps
/// may be half done, and nothing here says so. Where that matters, the code
/// that notices the panic sets it right, as Windows' keyboard and mouse hooks
/// do.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    unpoisoned(mutex.lock())
}

/// What `result` holds, poisoned or not, for the reason [`lock`] gives. It is
/// for the waits of a [`Condvar`](std::sync::Condvar), which take the lock
/// again as they end.
pub fn unpoisoned<T>(result: LockResult<T>) -> T {
    result.unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use std::sync::Condvar;
    use std::thread;
    use std::time::Duration;

    use super::*;

    /// Set to 1 by a thread that then panicked with the lock held.
    fn poisoned() -> Mutex<u32> {
        let mutex = Mutex::new(0);
        let ended = thread::scope(|s| {
            s.spawn(|| {
                let mut n = mutex.lock().unwrap();
                *n = 1;
                panic!("forced by a test");
            })
            .join()
        });
        assert!(ended.is_err());
        assert!(mutex.is_poisoned());
        mutex
    }

    #[test]
    fn a_poisoned_lock_gives_what_the_panic_left_and_can_be_changed() {
        let mutex = poisoned();
        assert_eq!(*lock(&mutex), 1);
        *lock(&mutex) = 2;
        assert_eq!(*lock(&mutex), 2);
    }

    #[test]
    fn a_wait_on_a_poisoned_lock_gives_it_back() {
        let mutex = poisoned();
        let wait = Condvar::new().wait_timeout(lock(&mutex), Duration::ZERO);
        assert!(wait.is_err());
        let (n, _) = unpoisoned(wait);
        assert_eq!(*n, 1);
    }
}

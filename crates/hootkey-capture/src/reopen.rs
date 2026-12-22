// SPDX-License-Identifier: GPL-3.0-or-later
//! One try at opening a monitor's duplication: on the device there is, or on
//! a new one after looking the monitor up again. Platform-free, so that the
//! choice between them is tested everywhere; `win` has the calls.

#![forbid(unsafe_code)]

/// What has to happen before a duplication that was refused can open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Needs {
    /// Only time, as while another desktop is showing.
    Time,
    /// Perhaps another adapter or output: the monitor is looked up again.
    Lookup,
    /// A new device, as this one was lost.
    Device,
}

/// One monitor of a system, as a try needs it.
pub trait Source {
    /// The monitor's adapter and output, as they were when looked up. A new
    /// graphics driver makes both stale.
    type Place;
    type Device;
    type Duplication;
    type Error;

    /// Where the monitor is now.
    fn find(&self) -> Result<Self::Place, Self::Error>;
    /// Whether a device made at one place works at the other.
    fn same_gpu(&self, a: &Self::Place, b: &Self::Place) -> bool;
    fn device(&self, at: &Self::Place) -> Result<Self::Device, Self::Error>;
    fn duplicate(
        &self,
        at: &Self::Place,
        on: &Self::Device,
    ) -> Result<Self::Duplication, (Self::Error, Needs)>;
}

/// Tries once to open a duplication. Whenever it makes a device, it looks the
/// monitor up first, and leaves the new place and device behind. Without a
/// device after a failure, the next try makes one.
///
/// With `look_first`, the monitor is looked up before anything is tried. That
/// is for when the place may be stale and not say so. After tries that have
/// failed for long, it could refuse as a locked one does, or open and be lost
/// before it answers its first wait, for good. And it may not know of a turn
/// of the monitor. If the monitor isn't found, it may still open where it was.
pub fn open<S: Source>(
    source: &S,
    place: &mut S::Place,
    device: &mut Option<S::Device>,
    look_first: bool,
) -> Result<S::Duplication, S::Error> {
    if look_first
        && device.is_some()
        && let Ok(now) = source.find()
    {
        move_to(source, place, device, now);
    }
    if let Some(d) = device {
        match source.duplicate(place, d) {
            Ok(dup) => return Ok(dup),
            Err((e, Needs::Time)) => return Err(e),
            Err((_, Needs::Lookup)) => {}
            Err((_, Needs::Device)) => *device = None,
        }
    }
    let now = source.find()?;
    move_to(source, place, device, now);
    let d = match device {
        Some(d) => d,
        None => device.insert(source.device(place)?),
    };
    source.duplicate(place, d).map_err(|(e, _)| e)
}

/// The monitor is at `now`, where a device of another GPU is of no use.
fn move_to<S: Source>(
    source: &S,
    place: &mut S::Place,
    device: &mut Option<S::Device>,
    now: S::Place,
) {
    if !source.same_gpu(place, &now) {
        *device = None;
    }
    *place = now;
}

#[cfg(test)]
mod tests {
    use std::cell::{Cell, RefCell};

    use super::*;

    /// A GPU's driver from one start to the next: a new driver is another.
    type Gpu = u32;

    /// An output of `gpu`, from the `listing`th lookup.
    #[derive(Clone, Copy, Debug, PartialEq)]
    struct Place {
        gpu: Gpu,
        listing: u32,
    }

    #[derive(Debug, PartialEq)]
    struct Device(Gpu);

    /// A computer with one monitor. Duplicating works only on the GPU that
    /// drives it now, at a place looked up since the last change.
    struct Computer {
        /// What drives the monitor, if it is there.
        drives: Cell<Option<Gpu>>,
        /// Lookups before this one are stale.
        stale_before: Cell<u32>,
        /// Another desktop is showing.
        locked: Cell<bool>,
        /// What a stale output answers.
        stale: Cell<Result<(), Needs>>,
        /// Lookups don't find the monitor, though it is there.
        hidden: Cell<bool>,
        listings: Cell<u32>,
        /// The GPU that each device was made on.
        made: RefCell<Vec<Gpu>>,
        duplicates: Cell<u32>,
    }

    impl Computer {
        fn new() -> (Self, Place, Option<Device>) {
            let pc = Self {
                drives: Cell::new(Some(1)),
                stale_before: Cell::new(0),
                locked: Cell::new(false),
                stale: Cell::new(Err(Needs::Lookup)),
                hidden: Cell::new(false),
                listings: Cell::new(0),
                made: RefCell::default(),
                duplicates: Cell::new(0),
            };
            (pc, Place { gpu: 1, listing: 0 }, Some(Device(1)))
        }

        /// The adapters changed, and the monitor is now on `gpu`.
        fn change(&self, gpu: Option<Gpu>) {
            self.drives.set(gpu);
            self.stale_before.set(self.listings.get() + 1);
        }

        /// Lookups, devices made and duplications tried.
        fn calls(&self) -> (u32, usize, u32) {
            let made = self.made.borrow().len();
            (self.listings.get(), made, self.duplicates.get())
        }
    }

    impl Source for Computer {
        type Place = Place;
        type Device = Device;
        type Duplication = Place;
        type Error = &'static str;

        fn find(&self) -> Result<Place, &'static str> {
            let listing = self.listings.get() + 1;
            self.listings.set(listing);
            let gpu = self.drives.get().filter(|_| !self.hidden.get());
            let gpu = gpu.ok_or("no monitor")?;
            Ok(Place { gpu, listing })
        }

        fn same_gpu(&self, a: &Place, b: &Place) -> bool {
            a.gpu == b.gpu
        }

        fn device(&self, at: &Place) -> Result<Device, &'static str> {
            if self.drives.get() != Some(at.gpu) {
                return Err("a stale adapter");
            }
            self.made.borrow_mut().push(at.gpu);
            Ok(Device(at.gpu))
        }

        fn duplicate(&self, at: &Place, on: &Device) -> Result<Place, (&'static str, Needs)> {
            self.duplicates.set(self.duplicates.get() + 1);
            // Windows' basic adapter, 0, has a software device, which stays
            // when the adapter goes.
            if on.0 != 0 && self.drives.get() != Some(on.0) {
                return Err(("a lost device", Needs::Device));
            }
            if at.gpu != on.0 {
                return Err(("another GPU's output", Needs::Lookup));
            }
            if at.listing < self.stale_before.get() {
                let answer = self.stale.get();
                return answer.map(|()| *at).map_err(|n| ("a stale output", n));
            }
            if self.locked.get() {
                return Err(("another desktop", Needs::Time));
            }
            Ok(*at)
        }
    }

    #[test]
    fn a_passing_failure_keeps_the_device_and_looks_nothing_up() {
        let (pc, mut place, mut device) = Computer::new();
        pc.locked.set(true);
        for _ in 0..5 {
            assert_eq!(
                open(&pc, &mut place, &mut device, false),
                Err("another desktop")
            );
        }
        pc.locked.set(false);
        assert!(open(&pc, &mut place, &mut device, false).is_ok());
        assert_eq!(pc.calls(), (0, 0, 6));
    }

    #[test]
    fn after_a_new_driver_one_try_opens_on_the_new_adapter_and_output() {
        let (pc, mut place, mut device) = Computer::new();
        pc.change(Some(2));
        let now = Place { gpu: 2, listing: 1 };
        assert_eq!(open(&pc, &mut place, &mut device, false), Ok(now));
        assert_eq!((place, device), (now, Some(Device(2))));
        assert_eq!(pc.calls(), (1, 1, 2));
    }

    #[test]
    fn parked_through_a_new_driver_it_opens_on_the_new_adapter() {
        let (pc, mut place, _) = Computer::new();
        pc.change(Some(2));
        let mut device = None;
        assert!(open(&pc, &mut place, &mut device, false).is_ok());
        assert_eq!(device, Some(Device(2)));
        assert_eq!(pc.calls(), (1, 1, 1));
    }

    #[test]
    fn a_stale_output_on_the_same_gpu_keeps_the_device() {
        let (pc, mut place, mut device) = Computer::new();
        pc.change(Some(1));
        assert!(open(&pc, &mut place, &mut device, false).is_ok());
        assert_eq!(pc.calls(), (1, 0, 2));
    }

    /// Windows' own driver can stand in until the new one starts.
    #[test]
    fn a_live_device_on_the_wrong_gpu_is_replaced() {
        let (pc, mut place, mut device) = Computer::new();
        pc.change(Some(0));
        assert!(open(&pc, &mut place, &mut device, false).is_ok());
        assert_eq!(device, Some(Device(0)));
        pc.change(Some(2));
        assert!(open(&pc, &mut place, &mut device, false).is_ok());
        assert_eq!(device, Some(Device(2)));
        assert_eq!(*pc.made.borrow(), [0, 2]);
    }

    #[test]
    fn without_the_monitor_each_try_only_looks_it_up() {
        let (pc, mut place, mut device) = Computer::new();
        pc.change(None);
        for _ in 0..4 {
            assert_eq!(open(&pc, &mut place, &mut device, false), Err("no monitor"));
            assert_eq!(device, None, "the lost one is let go");
        }
        assert_eq!(pc.calls(), (4, 0, 1));
        pc.change(Some(2));
        assert!(open(&pc, &mut place, &mut device, false).is_ok());
        assert_eq!(*pc.made.borrow(), [2]);
    }

    /// It refuses as a locked one does, or opens and is then lost.
    #[test]
    fn a_stale_output_that_hides_it_is_found_out_once_the_tries_last() {
        for answer in [Err(Needs::Time), Ok(())] {
            let (pc, mut place, mut device) = Computer::new();
            pc.change(Some(1));
            pc.stale.set(answer);
            let (before, now) = (place, Place { gpu: 1, listing: 1 });
            let _ = open(&pc, &mut place, &mut device, false);
            assert_eq!((place, pc.listings.get()), (before, 0), "{answer:?}");
            assert_eq!(open(&pc, &mut place, &mut device, true), Ok(now));
            assert_eq!(pc.calls(), (1, 0, 2), "the device is kept");
        }
    }

    #[test]
    fn a_long_lock_keeps_the_device_and_takes_one_lookup_a_try() {
        let (pc, mut place, mut device) = Computer::new();
        pc.locked.set(true);
        for _ in 0..5 {
            let opened = open(&pc, &mut place, &mut device, true);
            assert_eq!(opened, Err("another desktop"));
        }
        assert_eq!(pc.calls(), (5, 0, 5));
    }

    #[test]
    fn a_device_lost_while_the_tries_last_is_replaced_in_one_try() {
        let (pc, mut place, mut device) = Computer::new();
        // The same GPU as far as the lookup says, as after a reset.
        place.gpu = 2;
        pc.change(Some(2));
        assert!(open(&pc, &mut place, &mut device, true).is_ok());
        assert_eq!(device, Some(Device(2)));
    }

    #[test]
    fn a_monitor_no_lookup_finds_still_opens_where_it_was() {
        let (pc, mut place, mut device) = Computer::new();
        pc.hidden.set(true);
        let was = place;
        assert_eq!(open(&pc, &mut place, &mut device, true), Ok(was));
        assert_eq!(pc.calls(), (1, 0, 1));
    }

    #[test]
    fn a_device_made_while_another_desktop_shows_is_kept_for_the_next_try() {
        let (pc, mut place, mut device) = Computer::new();
        pc.change(Some(2));
        pc.locked.set(true);
        for _ in 0..3 {
            assert!(open(&pc, &mut place, &mut device, false).is_err());
        }
        pc.locked.set(false);
        assert!(open(&pc, &mut place, &mut device, false).is_ok());
        assert_eq!(*pc.made.borrow(), [2]);
    }
}

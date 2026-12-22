// SPDX-License-Identifier: GPL-3.0-or-later
//! Desktop Duplication (D-010), with a shadow copy per monitor (D-034).
//!
//! - **A capture device per monitor,** used by that monitor's capture thread
//!   alone: `AcquireNextFrame` holds the device's lock while it waits, so a
//!   reader or another monitor on the same device would wait up to a second
//!   (Spike G).
//! - **The shadow:** a texture on the capture device, shared with a keyed
//!   mutex. Each frame's changes, move rects at both ends, are copied into
//!   it, and the frame is released at once.
//! - **Readers** open the shadow by its handle on another device of the
//!   same GPU, the overlay's for that monitor or one of their own
//!   ([`ReadDevice`]). A reader takes the keyed mutex only to queue its copy
//!   to staging, and maps without it. The overlay makes another device after
//!   a GPU reset, and its readers move to it at their next read. While the
//!   device a reader was given is lost, or on another GPU than the shadow, it
//!   reads on one of its own. The read that finds the loss fails.
//! - **Access lost** (a lock, UAC, a mode change), whatever error
//!   `AcquireNextFrame` gives: the duplication is dropped and opened again,
//!   every 20 ms for half a second and then every 250 ms ([`crate::Retry`]),
//!   through `E_ACCESSDENIED`. After an open, the first frame has no image,
//!   and the first image is copied whole and reported all dirty. After the
//!   half second the monitor is looked up again at each try, in case the
//!   output has gone stale without saying so. The switch tells of the loss
//!   and of each try that fails ([`Switch::report_lost`]): the shadow keeps
//!   its last image, which may be of something no longer there.
//! - **Device lost** (a GPU reset, a new driver), or the monitor is on another
//!   adapter: the same tries make a new device and shadow. Each time a device
//!   is made, the adapter and the output are looked up again, since a new
//!   driver makes those known before it stale ([`crate::reopen`]).
//! - **Closed** with the stream's [`crate::Switch`]: the duplication goes and
//!   the device stays. **Parked**, the device and the shadow go too, with
//!   what its readers had open, and they have nothing to read until it opens
//!   again with a new device. Opened again before the stream looked, only the
//!   duplication goes ([`Switch::look`]).
//! - **On a rotated monitor** the image still comes unrotated, with the desktop
//!   sideways or upside down in it. The shadow keeps it so. What changed is
//!   given where it is on the monitor, and a reader turns the pixels as it
//!   copies them out of staging, on the CPU ([`crate::turn`]).
//! - **Turning the monitor** ends the duplication, and the next one says how
//!   it is rotated now. What was seen before is then in the wrong places, so
//!   the switch says that the stream ended ([`Switch::report_lost`]), and
//!   there is nothing to read until the first whole image.

mod d3d;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use hootkey_core::space::Image;
use hootkey_core::{Monitor, MonitorId, Rect, Timestamp};
use windows::Win32::Foundation::LUID;
use windows::Win32::Graphics::Direct2D::ID2D1Multithread;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Dxgi::{IDXGIAdapter1, IDXGIOutputDuplication};
use windows::core::HRESULT;

use crate::rects::{Move, changed, clip, whole_image_pays};
use crate::reopen::{self, Needs};
use crate::turn::{Rotation, Unturned};
use crate::{
    Capture, CaptureError, Frame, MonitorStream, Openings, PixelBuffer, PixelReader, Retry,
    ScreenCapture, Switch,
};
use d3d::{DeviceLock, Gpu, Held, Metadata, SharedTexture};

/// How long the capture thread and a reader wait for each other's hold on
/// the shadow. Each holds it only to queue a copy: Spike G's reader waited
/// under 0.4 ms at p95, the capture thread 1.4 ms at most.
const SYNC_WAIT_MS: u32 = 500;
/// How long a reader waits for its copy to reach the CPU.
const MAP_WAIT: Duration = Duration::from_secs(1);

fn os(what: &'static str) -> impl Fn(windows::core::Error) -> CaptureError {
    move |e| CaptureError::Os(format!("{what}: {e}"))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

fn hex(code: HRESULT) -> String {
    format!("{:#010x}", code.0)
}

/// A device Direct2D draws on as its owner has it now, and its lock.
type Newest = Arc<dyn Fn() -> (ID3D11Device, ID2D1Multithread) + Send + Sync>;

/// The device a reader reads on, and the lock that keeps its immediate
/// context to one thread at a time.
#[derive(Clone)]
pub struct ReadDevice {
    gpu: Gpu,
    lock: DeviceLock,
    /// Where to ask for the device again, if it is someone else's.
    newest: Option<Newest>,
}

impl std::fmt::Debug for ReadDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let lock = match self.lock {
            DeviceLock::D2d(_) => "Direct2D",
            DeviceLock::D3d(_) => "Direct3D",
        };
        f.debug_struct("ReadDevice").field("lock", &lock).finish()
    }
}

impl ReadDevice {
    /// A device Direct2D draws on from another thread, as the overlay's
    /// (D-034). Reads take its lock, its Direct2D factory's, which must be
    /// multithreaded; whoever presents on the device must take it too.
    ///
    /// `newest` gives the device and its lock, and is asked again at each
    /// read: the owner of a device that was lost makes another.
    pub fn drawn_with_d2d(
        newest: impl Fn() -> (ID3D11Device, ID2D1Multithread) + Send + Sync + 'static,
    ) -> Result<Self, CaptureError> {
        let (gpu, lock) = Self::locked_by_d2d(newest())?;
        Ok(Self {
            gpu,
            lock,
            newest: Some(Arc::new(newest)),
        })
    }

    fn locked_by_d2d(
        (device, lock): (ID3D11Device, ID2D1Multithread),
    ) -> Result<(Gpu, DeviceLock), CaptureError> {
        if !d3d::d2d_locks(&lock) {
            return Err(CaptureError::Unsupported(
                "the Direct2D factory isn't multithreaded, so it can't share its device".into(),
            ));
        }
        let ctx = d3d::context(&device).map_err(os("GetImmediateContext"))?;
        Ok((Gpu::new(device, ctx), DeviceLock::D2d(lock)))
    }

    /// Moves to the device its owner has now. True if that is another one,
    /// on which nothing is open yet.
    fn follow(&mut self) -> Result<bool, CaptureError> {
        let Some(newest) = &self.newest else {
            return Ok(false);
        };
        let now = newest();
        if now.0 == self.gpu.device {
            return Ok(false);
        }
        (self.gpu, self.lock) = Self::locked_by_d2d(now)?;
        Ok(true)
    }

    /// Whether the shadow `p` can be opened on it.
    fn serves(&self, p: &Published) -> bool {
        let lost = self.gpu.removed().is_some();
        serves(lost, d3d::luid(&self.gpu.device), p.luid)
    }

    /// A device of the readers' own on that GPU. Readers of several
    /// monitors may share it, from different threads.
    fn own(adapter: &IDXGIAdapter1) -> Result<Self, CaptureError> {
        let gpu = d3d::device(adapter).map_err(os("D3D11CreateDevice"))?;
        let lock = d3d::protect(&gpu.ctx).map_err(os("ID3D11Multithread"))?;
        Ok(Self {
            gpu,
            lock: DeviceLock::D3d(lock),
            newest: None,
        })
    }
}

/// Whether a device that was `lost` or not, on one adapter, can open a shadow
/// on another: only on the same one. If either didn't tell, it is tried.
fn serves(lost: bool, device: Option<LUID>, shadow: Option<LUID>) -> bool {
    !lost && (device.is_none() || shadow.is_none() || device == shadow)
}

struct Target {
    monitor: Monitor,
    output: d3d::Output,
}

/// Desktop Duplication of the given monitors.
pub struct WinCapture {
    targets: Vec<Target>,
    read_on: HashMap<MonitorId, ReadDevice>,
    /// Readers' own devices, one per GPU, made on first use.
    own: Mutex<HashMap<u32, ReadDevice>>,
}

impl std::fmt::Debug for WinCapture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let ids: Vec<MonitorId> = self.targets.iter().map(|t| t.monitor.id).collect();
        f.debug_struct("WinCapture")
            .field("monitors", &ids)
            .field("read_on", &self.read_on)
            .finish_non_exhaustive()
    }
}

impl WinCapture {
    /// Finds each monitor's output by its name and where it is on the desktop.
    /// One that isn't there, as in the middle of a display change, is unknown
    /// when it is opened. An error if none is there.
    pub fn new(monitors: &[Monitor]) -> Result<Self, CaptureError> {
        let mut outputs = d3d::outputs().map_err(os("listing outputs"))?;
        let mut targets = Vec::new();
        for m in monitors {
            let spot = d3d::Spot::of(m);
            if let Some(i) = outputs.iter().position(|o| o.spot == spot) {
                targets.push(Target {
                    monitor: m.clone(),
                    output: outputs.swap_remove(i),
                });
            }
        }
        if targets.is_empty()
            && let Some(m) = monitors.first()
        {
            return Err(CaptureError::UnknownMonitor(m.id));
        }
        Ok(Self {
            targets,
            read_on: HashMap::new(),
            own: Mutex::new(HashMap::new()),
        })
    }

    /// Readers of `monitor` read on `device`, such as the overlay's,
    /// instead of a device of their own.
    pub fn read_on(&mut self, monitor: MonitorId, device: ReadDevice) {
        self.read_on.insert(monitor, device);
    }

    fn target(&self, monitor: MonitorId) -> Result<&Target, CaptureError> {
        self.targets
            .iter()
            .find(|t| t.monitor.id == monitor)
            .ok_or(CaptureError::UnknownMonitor(monitor))
    }

    /// Where `monitor`'s readers read, unless told otherwise: a device of
    /// their own per GPU.
    pub fn read_device(&self, monitor: MonitorId) -> Result<ReadDevice, CaptureError> {
        if let Some(d) = self.read_on.get(&monitor) {
            return Ok(d.clone());
        }
        let t = self.target(monitor)?;
        let mut own = self.own.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(d) = own.get(&t.output.adapter_index) {
            return Ok(d.clone());
        }
        let d = ReadDevice::own(&t.output.adapter)?;
        own.insert(t.output.adapter_index, d.clone());
        Ok(d)
    }

    /// A new device of the readers' own on `monitor`'s GPU, shared with
    /// nothing: for measuring.
    pub fn new_read_device(&self, monitor: MonitorId) -> Result<ReadDevice, CaptureError> {
        ReadDevice::own(&self.target(monitor)?.output.adapter)
    }

    /// A stream of `monitor`, with a capture device of its own.
    pub fn open_stream(&self, monitor: MonitorId) -> Result<WinStream, CaptureError> {
        let t = self.target(monitor)?;
        WinStream::new(&t.monitor, t.output.clone(), self.read_device(monitor)?)
    }
}

impl ScreenCapture for WinCapture {
    fn monitors(&self) -> Result<Vec<Monitor>, CaptureError> {
        Ok(self.targets.iter().map(|t| t.monitor.clone()).collect())
    }

    fn open(&self, monitor: MonitorId) -> Result<Box<dyn MonitorStream>, CaptureError> {
        Ok(Box::new(self.open_stream(monitor)?))
    }
}

/// The shadow readers open, as the capture thread last made it.
#[derive(Clone)]
struct Published {
    /// Raised each time the shadow is made again, or its images are turned
    /// another way; 0 before the first.
    generation: u64,
    handle: usize,
    size: (u32, u32),
    /// How the monitor is turned in its images.
    rotation: Rotation,
    /// The adapter it is on, for a reader that needs a device there.
    adapter: IDXGIAdapter1,
    luid: Option<LUID>,
    /// When the shadow's image was put on screen, in [`Timestamp`]
    /// nanoseconds, 0 before the first image. Set only under the shadow's
    /// keyed mutex, so a reader holding it sees the time of what it copies.
    /// Once another is published, this one is 0 for good.
    image_at: Arc<AtomicU64>,
}

#[derive(Default)]
struct ShadowState {
    now: Mutex<Option<Published>>,
    /// What each reader has open of it.
    readers: Mutex<Vec<Weak<Mutex<Open>>>>,
}

impl ShadowState {
    fn get(&self) -> Option<Published> {
        lock(&self.now).clone()
    }

    fn set(&self, p: Published) {
        *lock(&self.now) = Some(p);
    }

    /// The stream let its device go. What the readers have open goes too, as
    /// nobody may read until there is a shadow again, and a device of their
    /// own would keep the driver's thread awake (D-037).
    fn clear(&self) {
        *lock(&self.now) = None;
        // Only now, so a read that still found the shadow is waited for, and
        // any later one finds none.
        lock(&self.readers).retain(|r| {
            let Some(open) = r.upgrade() else {
                return false;
            };
            *lock(&open) = Open::default();
            true
        });
    }

    /// A reader of `monitor`'s shadow that is given `device`.
    fn reader(self: &Arc<Self>, monitor: MonitorId, device: ReadDevice) -> WinReader {
        let open = Arc::default();
        lock(&self.readers).push(Arc::downgrade(&open));
        WinReader {
            monitor,
            device,
            published: self.clone(),
            open,
            told: false,
            areas: Vec::new(),
        }
    }
}

/// QPC readings, which `LastPresentTime` is, as [`Timestamp`]s.
#[derive(Clone, Copy)]
struct Clock {
    anchor_count: i64,
    anchor: Timestamp,
    per_second: i64,
}

impl Clock {
    fn new() -> Self {
        let (count, per_second) = d3d::counter();
        Self {
            anchor_count: count,
            anchor: Timestamp::now(),
            per_second,
        }
    }

    fn at(&self, count: i64) -> Timestamp {
        Timestamp::from_counter(count, self.anchor_count, self.anchor, self.per_second)
    }
}

/// A capture device and the shadow on it.
struct Dev {
    gpu: Gpu,
    shadow: SharedTexture,
}

impl Dev {
    fn new(adapter: &IDXGIAdapter1, size: (u32, u32)) -> Result<Self, CaptureError> {
        Self::on(d3d::device(adapter).map_err(os("D3D11CreateDevice"))?, size)
    }

    fn on(gpu: Gpu, size: (u32, u32)) -> Result<Self, CaptureError> {
        let shadow = d3d::shared_texture(&gpu.device, size).map_err(os("the shadow texture"))?;
        Ok(Self { gpu, shadow })
    }
}

/// What a duplication that gave `e` needs to open, on a device that was
/// `lost` or not, for an output whose listing is `current` or not.
fn needs(e: &windows::core::Error, lost: bool, current: bool) -> Needs {
    if lost {
        Needs::Device
    } else if current && d3d::passes(e) {
        Needs::Time
    } else {
        Needs::Lookup
    }
}

/// A monitor as a try to open its duplication needs it.
struct Desktop<'a> {
    monitor: MonitorId,
    spot: &'a d3d::Spot,
    /// For the shadow.
    size: (u32, u32),
}

impl reopen::Source for Desktop<'_> {
    type Place = d3d::Output;
    type Device = Dev;
    type Duplication = IDXGIOutputDuplication;
    type Error = CaptureError;

    fn find(&self) -> Result<d3d::Output, CaptureError> {
        d3d::outputs()
            .map_err(os("listing outputs"))?
            .into_iter()
            .find(|o| o.spot == *self.spot)
            .ok_or(CaptureError::UnknownMonitor(self.monitor))
    }

    fn same_gpu(&self, a: &d3d::Output, b: &d3d::Output) -> bool {
        a.shares_adapter(b)
    }

    fn device(&self, at: &d3d::Output) -> Result<Dev, CaptureError> {
        Dev::new(&at.adapter, self.size)
    }

    fn duplicate(
        &self,
        at: &d3d::Output,
        on: &Dev,
    ) -> Result<IDXGIOutputDuplication, (CaptureError, Needs)> {
        let device = &on.gpu.device;
        d3d::duplicate(&at.output, device).map_err(|e| {
            let needs = needs(&e, d3d::removed(device).is_some(), at.is_current());
            (os("DuplicateOutput")(e), needs)
        })
    }
}

/// One monitor's Desktop Duplication and its shadow.
pub struct WinStream {
    monitor: MonitorId,
    /// What its output is found by.
    spot: d3d::Spot,
    /// The monitor's adapter and output, as last looked up.
    place: d3d::Output,
    /// `None` while parked, and after a loss until a new one can be made.
    dev: Option<Dev>,
    /// The shadow's size: the newest image's, as it comes.
    size: (u32, u32),
    generation: u64,
    image_at: Arc<AtomicU64>,
    published: Arc<ShadowState>,
    dup: Option<IDXGIOutputDuplication>,
    /// While there is no duplication but should be, and until a new one has
    /// given a frame or said that none came.
    retry: Option<Retry>,
    /// Whether access was lost, for the log line when it comes back.
    lost: bool,
    /// Devices made in these tries, for the log.
    made: u32,
    /// The next image is copied whole and reported all dirty.
    whole: bool,
    /// How the monitor is turned, as its newest duplication said, or its
    /// output's listing until one opened.
    rotation: Rotation,
    switch: Switch,
    /// The switch's, when this last looked.
    openings: Openings,
    read_on: ReadDevice,
    clock: Clock,
    metadata: Metadata,
    moves: Vec<Move<Unturned>>,
    reported: Vec<Rect<Unturned>>,
    /// What the newest frame changed, in its image and on the monitor.
    changed: Vec<Rect<Unturned>>,
    dirty: Vec<Rect<Image>>,
}

impl std::fmt::Debug for WinStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WinStream")
            .field("monitor", &self.monitor)
            .field("size", &self.size)
            .field("rotation", &self.rotation)
            .field("open", &self.dup.is_some())
            .field("device", &self.dev.is_some())
            .finish_non_exhaustive()
    }
}

impl WinStream {
    fn new(
        monitor: &Monitor,
        place: d3d::Output,
        read_on: ReadDevice,
    ) -> Result<Self, CaptureError> {
        // Before anything opens: no image can be from before the clock.
        let clock = Clock::new();
        let gpu = d3d::device(&place.adapter).map_err(os("D3D11CreateDevice"))?;
        let switch = Switch::new();
        // Opened once here, so an output that can't be duplicated at all
        // fails now rather than going quiet.
        let (dup, retry) = match d3d::duplicate(&place.output, &gpu.device) {
            Ok(d) => (Some(d), None),
            Err(e) if d3d::passes(&e) => {
                switch.report_lost(Timestamp::now());
                (None, Some(Retry::new(Instant::now())))
            }
            Err(e) => return Err(os("DuplicateOutput")(e)),
        };
        let rotation = dup.as_ref().map_or(place.rotation, d3d::rotation);
        let size = rotation.size(monitor.size_px);
        if rotation != Rotation::By0 {
            tracing::info!(
                monitor = monitor.id.0,
                degrees = rotation.degrees(),
                "the monitor is rotated"
            );
        }
        let mut s = Self {
            monitor: monitor.id,
            spot: d3d::Spot::of(monitor),
            place,
            dev: Some(Dev::on(gpu, size)?),
            size,
            generation: 0,
            image_at: Arc::default(),
            published: Arc::default(),
            dup,
            retry,
            lost: false,
            made: 0,
            whole: true,
            rotation,
            switch,
            openings: Openings::default(),
            read_on,
            clock,
            metadata: Metadata::default(),
            moves: Vec::new(),
            reported: Vec::new(),
            changed: Vec::new(),
            dirty: Vec::new(),
        };
        s.publish();
        Ok(s)
    }

    /// Hands the readers the shadow as it is now, without an image yet, or
    /// none while there is no device.
    fn publish(&mut self) {
        self.generation += 1;
        // A read that is under way finds no image either. After a turn, the
        // next one goes into the same texture, and that read would turn it as
        // the one before.
        self.image_at.store(0, Ordering::Release);
        self.image_at = Arc::default();
        let Some(dev) = &self.dev else {
            self.published.clear();
            return;
        };
        self.published.set(Published {
            generation: self.generation,
            handle: dev.shadow.handle,
            size: dev.shadow.size,
            rotation: self.rotation,
            adapter: self.place.adapter.clone(),
            luid: self.place.luid,
            image_at: self.image_at.clone(),
        });
    }

    /// Takes over how the monitor is rotated from `dup`, which a try that
    /// began at `asked` opened. After a turn, nothing that was seen before is
    /// where it was, though the image may be of the same size: the readers
    /// have no image until the next, and whoever has the switch hears that
    /// the stream ended. That is told as of `asked`, so that no image of `dup`
    /// can be older.
    fn follow_rotation(&mut self, dup: &IDXGIOutputDuplication, asked: Timestamp) {
        let now = d3d::rotation(dup);
        if now == self.rotation {
            return;
        }
        self.rotation = now;
        self.publish();
        self.switch.report_lost(asked);
        tracing::info!(
            monitor = self.monitor.0,
            degrees = now.degrees(),
            "the monitor was turned"
        );
    }

    /// A reader on `device` rather than the stream's own choice: for
    /// measuring one device against another.
    pub fn reader_on(&self, device: ReadDevice) -> WinReader {
        self.published.reader(self.monitor, device)
    }

    /// Opens the duplication if a try is due. True if it is open. Whether it
    /// lasts, the first wait for a frame says ([`WinStream::answered`]).
    fn reopen(&mut self, now: Instant) -> bool {
        let mut retry = self.retry.unwrap_or_else(|| Retry::new(now));
        if !retry.due(now) {
            self.retry = Some(retry);
            return false;
        }
        let desktop = Desktop {
            monitor: self.monitor,
            spot: &self.spot,
            size: self.size,
        };
        let device = |dev: &Option<Dev>| dev.as_ref().map(|d| d.gpu.device.clone());
        let before = device(&self.dev);
        let asked = Timestamp::now();
        let opened = reopen::open(&desktop, &mut self.place, &mut self.dev, retry.lasting(now));
        let end = Instant::now();
        if device(&self.dev) != before {
            self.device_changed(before);
        }
        match opened {
            Ok(d) => {
                self.follow_rotation(&d, asked);
                self.dup = Some(d);
                self.retry = Some(retry);
                self.whole = true;
                true
            }
            Err(e) => {
                self.switch.report_lost(Timestamp::now());
                retry.failed(end);
                if retry.gets_line(end) {
                    tracing::info!(
                        monitor = self.monitor.0,
                        tries = retry.tries(),
                        device = self.dev.is_some(),
                        "capture can't open yet, trying again: {e}"
                    );
                }
                self.retry = Some(retry);
                false
            }
        }
    }

    /// The duplication answered the wait that began at `asked`, with a frame
    /// or with none: if it was just opened, the tries are over.
    fn answered(&mut self, asked: Instant) {
        let Some(retry) = self.retry.take() else {
            return;
        };
        let after_ms = retry.lost_for(asked).as_millis() as u64;
        if self.made > 0 {
            tracing::info!(
                monitor = self.monitor.0,
                devices = self.made,
                after_ms,
                "capture made its device again"
            );
        }
        if self.lost {
            tracing::info!(
                monitor = self.monitor.0,
                after_ms,
                tries = retry.tries() + 1,
                "capture has access again"
            );
        }
        self.lost = false;
        self.made = 0;
    }

    /// A try let the device go that was there `before`, or made another, or
    /// both: readers get the new shadow, if there is one.
    fn device_changed(&mut self, before: Option<ID3D11Device>) {
        // Once while the tries go on: a device can be lost again at each.
        if self.made == 0
            && let Some(why) = before.as_ref().and_then(d3d::removed)
        {
            tracing::warn!(
                monitor = self.monitor.0,
                code = hex(why.code()),
                "the capture device was lost"
            );
        }
        self.made += u32::from(self.dev.is_some());
        self.whole = true;
        self.publish();
    }

    /// What the switch says now, with what it closed let go and past
    /// failures forgotten.
    fn follow(&mut self) -> Capture {
        let (capture, let_go) = self.switch.look(&mut self.openings);
        if let_go {
            if self.dup.take().is_some() {
                tracing::debug!(monitor = self.monitor.0, "capture closed");
            }
            if capture == Capture::Parked && self.dev.take().is_some() {
                // With what its readers have open, so that the device
                // goes with the last reference.
                self.publish();
                tracing::debug!(monitor = self.monitor.0, "capture let its device go");
            }
            self.retry = None;
            self.lost = false;
            self.made = 0;
        }
        capture
    }

    /// Access is gone: drop the duplication and open it again.
    fn lose(&mut self, e: &windows::core::Error, now: Instant) {
        self.dup = None;
        self.switch.report_lost(Timestamp::now());
        let mut retry = Retry::after_loss(self.retry.take(), now);
        if !self.lost {
            tracing::info!(
                monitor = self.monitor.0,
                code = hex(e.code()),
                "capture lost access; opening again"
            );
        } else if retry.gets_line(now) {
            tracing::info!(
                monitor = self.monitor.0,
                code = hex(e.code()),
                tries = retry.tries(),
                "capture lost access again as soon as it opened"
            );
        }
        self.lost = true;
        self.retry = Some(retry);
    }

    /// Copies a held frame's changes into the shadow, and leaves them in
    /// `self.dirty`. `None` if it has no image: only the pointer moved, or
    /// it is the first frame after an open.
    fn take(&mut self, held: &Held<'_>) -> Result<Option<Timestamp>, CaptureError> {
        if held.info.LastPresentTime == 0 {
            return Ok(None);
        }
        let Some(image) = held.texture() else {
            self.whole = true;
            return Ok(None);
        };
        let size = d3d::texture_size(&image);
        if size != self.size {
            tracing::info!(
                monitor = self.monitor.0,
                width = size.0,
                height = size.1,
                "the captured image changed size"
            );
            if let Some(dev) = &mut self.dev {
                dev.shadow =
                    d3d::shared_texture(&dev.gpu.device, size).map_err(os("the shadow texture"))?;
            }
            self.size = size;
            self.whole = true;
            self.publish();
        }
        let screen = Rect::at(0, 0, size.0, size.1);
        let whole = self.whole
            || !self
                .metadata
                .read(held, &mut self.moves, &mut self.reported);
        if whole {
            self.changed.clear();
            self.changed.push(screen);
        } else {
            changed(&self.moves, &self.reported, size, &mut self.changed);
        }
        let on_monitor = |r| self.rotation.to_monitor(r, size);
        self.dirty.clear();
        self.dirty.extend(self.changed.iter().map(on_monitor));
        let at = self.clock.at(held.info.LastPresentTime);

        // There is a duplication, so there is a device.
        let Some(dev) = &self.dev else {
            return Ok(None);
        };
        let (ctx, shadow) = (&dev.gpu.ctx, &dev.shadow);
        if !d3d::acquire_sync(&shadow.keyed, 0, SYNC_WAIT_MS).map_err(os("AcquireSync"))? {
            // A reader kept it: this image misses the shadow, so the next
            // one is copied whole.
            tracing::warn!(monitor = self.monitor.0, "the shadow stayed busy");
            self.whole = true;
            return Ok(Some(at));
        }
        if whole {
            d3d::copy_all(ctx, &shadow.texture, &image);
        } else {
            for r in &self.changed {
                d3d::copy_area(ctx, &shadow.texture, &image, r);
            }
        }
        self.image_at.store(at.0.max(1), Ordering::Release);
        d3d::release_sync(&shadow.keyed, 0);
        d3d::flush(ctx);
        self.whole = false;
        Ok(Some(at))
    }
}

impl MonitorStream for WinStream {
    fn monitor(&self) -> MonitorId {
        self.monitor
    }

    fn next_frame(&mut self, timeout: Duration) -> Result<Option<Frame<'_>>, CaptureError> {
        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            let left = deadline.saturating_duration_since(now);
            if self.switch.is_stopped() {
                return Ok(None);
            }
            let capture = self.follow();
            if capture != Capture::Open {
                if !self.switch.wait_change(capture, left) {
                    return Ok(None);
                }
                continue;
            }
            let Some(dup) = self.dup.clone() else {
                if self.reopen(now) {
                    continue;
                }
                // The try may have taken long.
                let now = Instant::now();
                let left = deadline.saturating_duration_since(now);
                if left.is_zero() {
                    return Ok(None);
                }
                let wait = self.retry.map_or(left, |r| r.wait(now)).min(left);
                self.switch.pause(wait);
                continue;
            };
            // A wait can't be cancelled, so it is never longer than
            // `WAIT`, though the thread may have asked for longer while
            // capture was closed.
            let ms = u32::try_from(left.min(crate::WAIT).as_millis()).unwrap_or(u32::MAX);
            let held = match d3d::acquire(&dup, ms) {
                Ok(h) => h,
                Err(e) => {
                    self.lose(&e, Instant::now());
                    continue;
                }
            };
            self.answered(now);
            let Some(held) = held else {
                return Ok(None);
            };
            let taken = self.take(&held);
            // Released at once: the shadow has what it needs.
            drop(held);
            return match taken? {
                Some(presented_at) if !self.dirty.is_empty() => Ok(Some(Frame {
                    monitor: self.monitor,
                    presented_at,
                    size_px: self.rotation.size(self.size),
                    dirty: &self.dirty,
                })),
                _ => Ok(None),
            };
        }
    }

    fn reader(&self) -> Result<Box<dyn PixelReader>, CaptureError> {
        Ok(Box::new(self.reader_on(self.read_on.clone())))
    }

    fn switch(&self) -> Switch {
        self.switch.clone()
    }
}

/// The shadow as a reader opened it.
struct Opened {
    generation: u64,
    texture: windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
    keyed: windows::Win32::Graphics::Dxgi::IDXGIKeyedMutex,
    staging: windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
    size: (u32, u32),
    rotation: Rotation,
    image_at: Arc<AtomicU64>,
}

/// What a reader has open, which the stream lets go when it parks.
#[derive(Default)]
struct Open {
    /// A device of the reader's own on the shadow's GPU, while the one it was
    /// given doesn't serve there: after a new driver, the overlay can stay on
    /// another GPU.
    stand_in: Option<ReadDevice>,
    shadow: Option<Opened>,
}

impl Open {
    /// Has a device that serves for `p`: `given` if it does.
    fn choose_device(&mut self, given: &ReadDevice, p: &Published) -> Result<(), CaptureError> {
        if given.serves(p) {
            self.stand_in = None;
        } else if !self.stand_in.as_ref().is_some_and(|d| d.serves(p)) {
            self.stand_in = None;
            self.stand_in = Some(ReadDevice::own(&p.adapter)?);
        }
        Ok(())
    }

    /// The device to read on.
    fn device<'a>(&'a self, given: &'a ReadDevice) -> &'a ReadDevice {
        self.stand_in.as_ref().unwrap_or(given)
    }
}

/// Reads one monitor's shadow on a [`ReadDevice`].
pub struct WinReader {
    monitor: MonitorId,
    /// The one it was given.
    device: ReadDevice,
    published: Arc<ShadowState>,
    /// Locked for a whole read: the stream waits for it to let this go.
    open: Arc<Mutex<Open>>,
    /// Whether the log says that the given device is out of use.
    told: bool,
    areas: Vec<Rect<Image>>,
}

impl std::fmt::Debug for WinReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WinReader")
            .field("monitor", &self.monitor)
            .field("device", &self.device)
            .finish_non_exhaustive()
    }
}

impl WinReader {
    /// Opens the shadow as it is now on a device that can, if the shadow or
    /// the given device is new, or the last read failed.
    fn open(&mut self, open: &mut Open, out: &mut PixelBuffer) -> Result<(), CaptureError> {
        if self.device.follow()? {
            open.shadow = None;
        }
        // `None` if the stream let its device go, and what was open with it.
        let p = self.published.get().ok_or(CaptureError::NoImage)?;
        if open.shadow.as_ref().map(|o| o.generation) == Some(p.generation) {
            return Ok(());
        }
        open.shadow = None;
        out.set_opened_first();
        open.choose_device(&self.device, &p)?;
        let device = &open.device(&self.device).gpu.device;
        let (texture, keyed) =
            d3d::open_shared(device, p.handle).map_err(os("opening the shadow"))?;
        let staging = d3d::staging(device, p.size).map_err(os("the staging texture"))?;
        open.shadow = Some(Opened {
            generation: p.generation,
            texture,
            keyed,
            staging,
            size: p.size,
            rotation: p.rotation,
            image_at: p.image_at,
        });
        let own = open.stand_in.is_some();
        if own && !self.told {
            tracing::info!(
                monitor = self.monitor.0,
                "the shadow is out of reach of the reader's device; reading on one of its own"
            );
        }
        self.told = own;
        Ok(())
    }
}

impl PixelReader for WinReader {
    fn read(
        &mut self,
        areas: &[Rect<Image>],
        out: &mut PixelBuffer,
    ) -> Result<Timestamp, CaptureError> {
        out.clear();
        let open = self.open.clone();
        let mut open = lock(&open);
        let mut wanted = std::mem::take(&mut self.areas);
        let result = self.read_into(&mut open, areas, &mut wanted, out);
        self.areas = wanted;
        if matches!(result, Err(CaptureError::Os(_))) {
            // Perhaps its device was lost, while the shadow's was not: the
            // next read chooses again. What was copied may be anything.
            open.shadow = None;
            out.clear();
        }
        result
    }
}

impl WinReader {
    fn read_into(
        &mut self,
        open: &mut Open,
        areas: &[Rect<Image>],
        wanted: &mut Vec<Rect<Image>>,
        out: &mut PixelBuffer,
    ) -> Result<Timestamp, CaptureError> {
        self.open(open, out)?;
        let o = open.shadow.as_ref().ok_or(CaptureError::NoImage)?;
        wanted.clear();
        let monitor = o.rotation.size(o.size);
        wanted.extend(areas.iter().filter_map(|a| clip(a, monitor)));
        let whole = whole_image_pays(wanted, monitor);
        let on = open.device(&self.device);
        let (ctx, lock) = (&on.gpu.ctx, &on.lock);
        let at = {
            let _held = lock.enter();
            if !d3d::acquire_sync(&o.keyed, 0, SYNC_WAIT_MS).map_err(os("AcquireSync"))? {
                return Err(CaptureError::Busy);
            }
            let at = o.image_at.load(Ordering::Acquire);
            if at != 0 && !wanted.is_empty() {
                if whole {
                    d3d::copy_all(ctx, &o.staging, &o.texture);
                } else {
                    for a in wanted.iter() {
                        let a = o.rotation.to_image(a, o.size);
                        d3d::copy_area(ctx, &o.staging, &o.texture, &a);
                    }
                }
            }
            d3d::release_sync(&o.keyed, 0);
            d3d::flush(ctx);
            at
        };
        if at == 0 {
            return Err(CaptureError::NoImage);
        }
        if wanted.is_empty() {
            return Ok(Timestamp(at));
        }
        // Waits for the copy without holding the lock, so the device's
        // other user (the overlay) can draw meanwhile.
        let start = Instant::now();
        let mapped = loop {
            if let Some(m) = d3d::try_map(ctx, &o.staging, lock).map_err(os("Map"))? {
                break m;
            }
            if start.elapsed() > MAP_WAIT {
                return Err(CaptureError::Os("the copy to staging didn't finish".into()));
            }
            thread::yield_now();
        };
        let image = mapped
            .image()
            .ok_or_else(|| CaptureError::Os("Map gave no image".into()))?;
        for a in wanted.iter() {
            if !o.rotation.copy(&image, a, out.push(*a)) {
                return Err(CaptureError::Os(
                    "an area outside the staging texture".into(),
                ));
            }
        }
        // Nothing above has to fail on a lost device: the copy can be left
        // out, and the read then gives what was there before.
        match on.gpu.removed() {
            Some(e) => Err(os("the reader's device was lost")(e)),
            None => Ok(Timestamp(at)),
        }
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::{E_ACCESSDENIED, E_INVALIDARG};
    use windows::Win32::Graphics::Dxgi::{
        DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_DEVICE_REMOVED, DXGI_ERROR_UNSUPPORTED,
    };

    use hootkey_core::Point;

    use super::d3d::fake::{self, Turning};
    use super::*;
    use crate::reopen::Source;
    use crate::turn::tests::{ALL, tiles};

    #[test]
    fn only_a_passing_failure_with_the_same_adapters_needs_no_lookup() {
        let needs = |code: HRESULT, lost, current| needs(&code.into(), lost, current);
        for code in [E_ACCESSDENIED, DXGI_ERROR_ACCESS_LOST] {
            assert_eq!(needs(code, false, true), Needs::Time);
            assert_eq!(needs(code, false, false), Needs::Lookup);
        }
        // A device on another adapter than the output's, a mode that can't
        // be duplicated, and one nobody expects.
        for code in [
            E_INVALIDARG,
            DXGI_ERROR_UNSUPPORTED,
            DXGI_ERROR_DEVICE_REMOVED,
        ] {
            assert_eq!(needs(code, false, true), Needs::Lookup);
        }
        // A lock can hide a loss.
        for code in [E_ACCESSDENIED, DXGI_ERROR_DEVICE_REMOVED] {
            for current in [true, false] {
                assert_eq!(needs(code, true, current), Needs::Device);
            }
        }
    }

    #[test]
    fn a_live_device_serves_on_its_own_adapter_only() {
        let luid = |low| {
            Some(LUID {
                LowPart: low,
                HighPart: 0,
            })
        };
        assert!(serves(false, luid(1), luid(1)));
        assert!(!serves(false, luid(1), luid(2)));
        assert!(!serves(true, luid(1), luid(1)), "lost");
        assert!(serves(false, None, luid(2)) && serves(false, luid(1), None));
    }

    fn monitor(name: &str, x: f64) -> Monitor {
        Monitor {
            id: MonitorId(7),
            name: name.into(),
            size_px: (8, 8),
            scale: 1.0,
            origin: hootkey_core::GlobalPoint::new(x, 0.0),
            px_per_global: 1.0,
            primary: false,
        }
    }

    #[test]
    fn another_monitor_at_the_same_corner_is_not_it() {
        let spot = |name, x| d3d::Spot::of(&monitor(name, x));
        let one = spot(r"\\.\DISPLAY1", 0.0);
        assert_eq!(one, spot(r"\\.\DISPLAY1", 0.0));
        assert_ne!(one, spot(r"\\.\DISPLAY2", 0.0), "mirrored, or in its place");
        assert_ne!(one, spot(r"\\.\DISPLAY1", 8.0), "moved");
    }

    /// Both crates list the outputs, so both must name and place them alike.
    /// On the monitors there are, which may be none.
    #[test]
    fn only_the_monitors_the_overlay_lists_are_found() {
        let found = |m: &Monitor| {
            let desktop = Desktop {
                monitor: m.id,
                spot: &d3d::Spot::of(m),
                size: m.size_px,
            };
            (
                desktop.find().is_ok(),
                WinCapture::new(std::slice::from_ref(m)).is_ok(),
            )
        };
        for m in hootkey_overlay::win::monitors().unwrap() {
            assert_eq!(found(&m), (true, true), "{m:?}");
            let in_its_place = Monitor {
                name: "another".into(),
                ..m
            };
            assert_eq!(found(&in_its_place), (false, false));
        }
    }

    #[test]
    fn a_monitor_that_is_not_there_is_not_found() {
        let desktop = Desktop {
            monitor: MonitorId(7),
            spot: &d3d::Spot::of(&monitor("gone", -20_000.0)),
            size: (8, 8),
        };
        let found = desktop.find().map(|o| o.adapter_index);
        assert!(matches!(
            found,
            Err(CaptureError::UnknownMonitor(MonitorId(7)))
        ));
    }

    #[test]
    fn a_monitor_that_is_not_there_leaves_the_others() {
        let there = hootkey_overlay::win::monitors().unwrap();
        let gone = monitor("gone", -20_000.0);
        let all: Vec<Monitor> = [std::slice::from_ref(&gone), &there[..]].concat();
        let ids = |m: &[Monitor]| m.iter().map(|m| m.id).collect::<Vec<_>>();
        match WinCapture::new(&all) {
            Ok(c) => assert_eq!(ids(&c.monitors().unwrap()), ids(&there)),
            Err(_) => assert!(there.is_empty()),
        }
        assert!(WinCapture::new(&[gone]).is_err());
    }

    /// Held by a test that uses [`streams`]: a process can capture a monitor
    /// only once at a time.
    static SCREENS: Mutex<()> = Mutex::new(());

    /// The streams of the monitors there are, which may be none, or none that
    /// can be captured. No test takes a frame from them.
    fn streams() -> impl Iterator<Item = WinStream> {
        let monitors = hootkey_overlay::win::monitors().unwrap().into_iter();
        monitors.filter_map(|m| {
            let capture = WinCapture::new(std::slice::from_ref(&m)).ok()?;
            capture.open_stream(m.id).ok()
        })
    }

    #[test]
    fn a_stream_with_nothing_to_give_tells_its_switch() {
        let _screens = SCREENS.lock();
        for mut s in streams() {
            let put_off = s.dup.is_none();
            assert_eq!(s.switch.take_lost().is_some(), put_off, "at the start");

            let before = Timestamp::now();
            s.lose(&DXGI_ERROR_ACCESS_LOST.into(), Instant::now());
            let lost = s.switch.take_lost().unwrap();
            assert!((before..=Timestamp::now()).contains(&lost));
            assert!(s.switch.is_open());

            // An output that is gone: the tries fail, and each may be the
            // first since the switch opened.
            s.spot = d3d::Spot::of(&monitor("gone", -20_000.0));
            s.dev = None;
            // Due now, also if it couldn't open at the start either.
            s.retry = None;
            assert!(!s.reopen(Instant::now()));
            assert!(s.switch.take_lost().is_some());
        }
    }

    /// The app may close and open it again while its thread waits for a
    /// frame.
    #[test]
    fn a_stream_opens_again_though_it_never_saw_its_switch_closed() {
        let _screens = SCREENS.lock();
        for mut s in streams().filter(|s| s.dup.is_some()) {
            assert_eq!(s.follow(), Capture::Open);
            assert!(s.dup.is_some());
            for closed in [Capture::Closed, Capture::Parked] {
                s.whole = false;
                s.switch.set(closed);
                s.switch.set_open(true);
                assert_eq!(s.follow(), Capture::Open);
                assert!(s.dup.is_none() && s.dev.is_some());
                // Another program may keep it from opening at once.
                if s.reopen(Instant::now()) {
                    assert!(s.whole, "the next image is all dirty");
                }
                let opened = (s.dup.is_some(), s.whole);
                assert_eq!(s.follow(), Capture::Open);
                assert_eq!((s.dup.is_some(), s.whole), opened, "once");
                // Lost, and it couldn't make another yet.
                if s.dev.is_none() {
                    break;
                }
            }
        }
    }

    /// The overlay's device, as its owner last made it.
    type Overlay = Arc<Mutex<(ID3D11Device, ID2D1Multithread)>>;

    /// On the software adapter, so no screen is read: a shadow, and a reader
    /// of it on the overlay's device.
    struct Rig {
        capture: Dev,
        overlay: Overlay,
        reader: WinReader,
    }

    impl Rig {
        fn new() -> Self {
            let adapter = d3d::software();
            let overlay = Arc::new(Mutex::new(d3d::drawn_device(&adapter)));
            let owner = overlay.clone();
            let device = ReadDevice::drawn_with_d2d(move || owner.lock().unwrap().clone()).unwrap();
            let rig = Self {
                capture: Dev::new(&adapter, (8, 8)).unwrap(),
                overlay,
                reader: Arc::<ShadowState>::default().reader(MonitorId(7), device),
            };
            rig.publish(1, d3d::luid(&rig.capture.gpu.device));
            rig
        }

        /// The shadow, as if it were on the adapter `luid`.
        fn publish(&self, generation: u64, luid: Option<LUID>) {
            self.reader.published.set(Published {
                generation,
                handle: self.capture.shadow.handle,
                size: (8, 8),
                rotation: Rotation::By0,
                adapter: d3d::software(),
                luid,
                image_at: Arc::new(AtomicU64::new(1)),
            });
        }

        fn overlays(&self) -> ID3D11Device {
            self.overlay.lock().unwrap().0.clone()
        }

        /// The adapter's LUID, and one that is another's.
        fn luids(&self) -> (Option<LUID>, Option<LUID>) {
            let here = d3d::luid(&self.capture.gpu.device).unwrap();
            let elsewhere = LUID {
                LowPart: here.LowPart.wrapping_add(1),
                ..here
            };
            (Some(here), Some(elsewhere))
        }

        /// Whether a read gives what the shadow holds now, and the device it
        /// was read on.
        fn read(&mut self, colour: u8) -> (bool, ID3D11Device) {
            d3d::fill(&self.capture.gpu.ctx, &self.capture.shadow, colour);
            let mut out = PixelBuffer::default();
            let areas = [Rect::at(2, 2, 3, 3)];
            self.reader.read(&areas, &mut out).unwrap();
            let same = out.get(0).unwrap().bgra.iter().all(|&b| b == colour);
            let open = lock(&self.reader.open);
            (same, open.device(&self.reader.device).gpu.device.clone())
        }
    }

    #[test]
    fn a_reader_moves_to_the_device_its_owner_makes_after_a_loss() {
        let mut rig = Rig::new();
        let first = rig.overlays();
        assert!(rig.read(10) == (true, first.clone()));
        assert!(rig.read(20) == (true, first.clone()));
        *rig.overlay.lock().unwrap() = d3d::drawn_device(&d3d::software());
        let second = rig.overlays();
        assert!(second != first);
        assert!(rig.read(30) == (true, second.clone()), "the same shadow");
        assert!(rig.read(40) == (true, second));
    }

    #[test]
    fn a_shadow_on_another_gpu_is_read_on_a_device_of_the_readers_own() {
        let mut rig = Rig::new();
        let (here, elsewhere) = rig.luids();
        let overlays = rig.overlays();
        assert!(rig.read(10) == (true, overlays.clone()));

        rig.publish(2, elsewhere);
        let (same, own) = rig.read(20);
        assert!(same && own != overlays);
        assert!(rig.read(30) == (true, own), "kept for the next read");

        rig.publish(3, here);
        assert!(rig.read(40) == (true, overlays), "back on the overlay's");
        assert!(lock(&rig.reader.open).stand_in.is_none());
    }

    /// Nothing reads while it is parked, so it can't wait for a read.
    #[test]
    fn parking_lets_go_what_every_reader_has_open() {
        let mut rig = Rig::new();
        let shadow = rig.reader.published.clone();
        let mut second = shadow.reader(MonitorId(7), rig.reader.device.clone());
        drop(shadow.reader(MonitorId(7), rig.reader.device.clone()));
        rig.publish(2, rig.luids().1);
        rig.read(10);
        second.read(&[], &mut PixelBuffer::default()).unwrap();
        let open = [rig.reader.open.clone(), second.open.clone()];
        let all = |f: fn(&Open) -> bool| open.iter().all(|o| f(&lock(o)));
        assert!(all(|o| o.stand_in.is_some() && o.shadow.is_some()));

        shadow.clear();
        assert!(all(|o| o.stand_in.is_none() && o.shadow.is_none()));
        assert_eq!(lock(&shadow.readers).len(), 2, "the dropped one is gone");
        let read = second.read(&[], &mut PixelBuffer::default());
        assert!(matches!(read, Err(CaptureError::NoImage)));

        rig.publish(3, rig.luids().0);
        assert!(rig.read(20) == (true, rig.overlays()));
    }

    #[test]
    fn a_reader_whose_device_alone_is_lost_goes_on_with_one_of_its_own() {
        let mut rig = Rig::new();
        let overlays = rig.overlays();
        assert!(rig.read(10) == (true, overlays.clone()));
        rig.reader.device.gpu.pretend_lost = true;
        let (areas, mut out) = ([Rect::at(2, 2, 3, 3)], PixelBuffer::default());
        let read = rig.reader.read(&areas, &mut out);
        assert!(matches!(read, Err(CaptureError::Os(_))), "{read:?}");
        assert!(out.is_empty(), "nothing of it may be used");
        let (same, own) = rig.read(20);
        assert!(same && own != overlays);
        assert!(rig.read(30) == (true, own));

        *rig.overlay.lock().unwrap() = d3d::drawn_device(&d3d::software());
        assert!(rig.read(40) == (true, rig.overlays()), "the new one serves");
    }

    /// The images of the monitor a test turns: not a multiple of a tile.
    const IMAGE: (u32, u32) = (531, 309);

    /// A stream of a monitor that a test turns, on the software adapter, and a
    /// reader of it.
    struct Turned {
        monitor: Turning,
        stream: WinStream,
        reader: WinReader,
        /// How it is turned now.
        by: Rotation,
        image: (u32, u32),
    }

    impl Turned {
        fn new(by: Rotation) -> Self {
            Self::of(IMAGE, by, false)
        }

        fn of(image: (u32, u32), by: Rotation, locked: bool) -> Self {
            let m = Monitor {
                // As the overlay reports it.
                size_px: by.size(image),
                ..monitor("turned", 0.0)
            };
            let turning = Turning::new(d3d::Spot::of(&m), image, by);
            turning.lock(locked);
            let device = ReadDevice::own(&d3d::software()).unwrap();
            let stream = WinStream::new(&m, turning.listed(), device.clone()).unwrap();
            Self {
                monitor: turning,
                reader: stream.reader_on(device),
                stream,
                by,
                image,
            }
        }

        fn turn(&mut self, by: Rotation) {
            self.monitor.turn(by);
            self.by = by;
        }

        /// The whole monitor, as it is turned now.
        fn whole(&self) -> Rect<Image> {
            let (w, h) = self.by.size(self.image);
            Rect::at(0, 0, w, h)
        }

        fn read(
            &mut self,
            areas: &[Rect<Image>],
        ) -> Result<(Timestamp, PixelBuffer), CaptureError> {
            let mut out = PixelBuffer::default();
            let at = self.reader.read(areas, &mut out)?;
            Ok((at, out))
        }

        /// Reads `areas` and checks each pixel of them, which is to be of the
        /// change that `version` says for its place.
        fn shows(
            &mut self,
            areas: &[Rect<Image>],
            version: impl Fn(Point<Image>) -> u8,
        ) -> Timestamp {
            let (at, out) = self.read(areas).unwrap();
            assert_eq!(out.len(), areas.len());
            for (part, area) in out.iter().zip(areas) {
                assert_eq!(part.area, *area);
                let mut pixels = part.bgra.as_chunks().0.iter();
                for (y, x) in (0..area.h).flat_map(|y| (0..area.w).map(move |x| (y, x))) {
                    let at = Point::at(area.x + x as i32, area.y + y as i32);
                    let right = fake::pixel(at.x as u32, at.y as u32, version(at));
                    assert_eq!(pixels.next(), Some(&right), "{:?} {at:?}", self.by);
                }
            }
            at
        }

        /// Runs the stream until it took a frame of the monitor as it is
        /// turned now, which is all new, and there to read the right way up.
        /// When it was on screen.
        fn sees(&mut self) -> Timestamp {
            let (before, start) = (self.monitor.frames(), Instant::now());
            let (whole, mut got) = (self.whole(), None);
            while self.monitor.frames() == before {
                assert!(start.elapsed() < Duration::from_secs(10), "no frame");
                let frame = self.stream.next_frame(Duration::from_millis(5));
                got = frame.unwrap().map(|f| {
                    assert_eq!((f.size_px, f.dirty), ((whole.w, whole.h), &[whole][..]));
                    f.presented_at
                });
            }
            assert_eq!(self.shows(&[whole], |_| 1), got.unwrap());
            got.unwrap()
        }

        fn set(&mut self, capture: Capture) {
            self.stream.switch().set(capture);
            if capture != Capture::Open {
                assert!(self.stream.next_frame(Duration::ZERO).unwrap().is_none());
            }
        }
    }

    #[test]
    fn a_monitor_is_read_the_right_way_up_however_it_is_turned() {
        for by in ALL {
            let mut m = Turned::new(by);
            m.sees();
            assert_eq!(m.stream.switch().take_lost(), None, "{by:?}");
            // The shadow was of the image's size from the start.
            assert_eq!(m.stream.generation, 1, "{by:?}");

            let tiles = tiles((m.whole().w, m.whole().h));
            assert_eq!(tiles.len(), 6);
            // Together they copy the whole image, and alone only their own.
            assert!(whole_image_pays(&tiles, IMAGE));
            m.shows(&tiles, |_| 1);
            for tile in tiles {
                assert!(!whole_image_pays(&[tile], IMAGE));
                m.reader.open.lock().unwrap().shadow = None;
                m.shows(&[tile], |_| 1);
            }
        }
    }

    #[test]
    fn an_area_is_clipped_to_the_monitor_as_it_is_turned() {
        for by in ALL {
            let mut m = Turned::new(by);
            m.sees();
            let (w, h) = by.size(IMAGE);
            let asked = [
                Rect::at(w as i32 - 5, h as i32 - 9, 40, 40),
                Rect::at(w as i32, 0, 4, 4),
                Rect::at(0, h as i32, 4, 4),
                Rect::at(-3, -2, 10, 10),
            ];
            let (_, out) = m.read(&asked).unwrap();
            let there: Vec<_> = out.iter().map(|p| p.area).collect();
            let inside = [
                Rect::at(w as i32 - 5, h as i32 - 9, 5, 9),
                Rect::at(0, 0, 7, 8),
            ];
            assert_eq!(there, inside, "{by:?}");
            m.shows(&inside, |_| 1);
        }
    }

    #[test]
    fn what_changed_is_given_where_it_is_on_a_turned_monitor() {
        for by in ALL {
            let mut m = Turned::new(by);
            m.sees();
            let (w, h) = by.size(IMAGE);
            let dirty = [
                Rect::at(0, 0, 20, 10),
                Rect::at(w as i32 - 7, 30, 7, 50),
                Rect::at(100, h as i32 - 3, 40, 3),
            ];
            let (from, to) = (Point::at(40, 60), Rect::at(150, 120, 33, 21));
            m.monitor.change(&[(from, to)], &dirty);
            let frame = m.stream.next_frame(Duration::ZERO).unwrap().unwrap();
            let left = Rect::at(from.x, from.y, to.w, to.h);
            let all = [to, left, dirty[0], dirty[1], dirty[2]];
            assert_eq!((frame.size_px, frame.dirty), ((w, h), &all[..]), "{by:?}");

            // Every pixel is new, but only what the frame said is copied.
            let whole = m.whole();
            m.shows(&[whole], |p| {
                if all.iter().any(|r| r.contains(p)) {
                    2
                } else {
                    1
                }
            });
        }
    }

    #[test]
    fn a_monitor_turned_while_it_runs_is_seen_anew() {
        for (from, to) in ALL.iter().flat_map(|a| ALL.map(|b| (*a, b))) {
            if from == to {
                continue;
            }
            let mut m = Turned::new(from);
            let before = m.sees();
            m.turn(to);
            let after = m.sees();
            // What was read before it is from before the loss, and what is read
            // now isn't.
            let lost = m.stream.switch().take_lost().unwrap();
            assert!(before < lost && lost < after, "{from:?} to {to:?}");
        }
    }

    #[test]
    fn nothing_is_read_between_a_turn_and_the_next_image() {
        let mut m = Turned::new(Rotation::By0);
        let at = m.sees();
        let open_again = |s: &mut WinStream| {
            s.lose(&DXGI_ERROR_ACCESS_LOST.into(), Instant::now());
            s.retry = None;
            assert!(s.reopen(Instant::now()));
        };
        // Not turned, it still shows what it did.
        open_again(&mut m.stream);
        assert_eq!(m.shows(&[Rect::at(1, 2, 30, 20)], |_| 1), at);

        let old = m.stream.published.get().unwrap();
        m.turn(Rotation::By180);
        open_again(&mut m.stream);
        let read = m.read(&[Rect::at(1, 2, 30, 20)]);
        assert!(matches!(read, Err(CaptureError::NoImage)), "{read:?}");
        // The next image goes into the same texture, where a read that began
        // before the turn would turn it the old way.
        let new = m.stream.published.get().unwrap();
        assert_eq!((new.handle, new.size), (old.handle, old.size));
        assert_eq!(old.image_at.load(Ordering::Acquire), 0);
        m.sees();
        assert_eq!(old.image_at.load(Ordering::Acquire), 0);
    }

    #[test]
    fn a_monitor_turned_while_capture_is_off_is_found_so_when_it_opens() {
        // Parked, it opens with a new device and shadow.
        for off in [Capture::Closed, Capture::Parked] {
            let mut m = Turned::new(Rotation::By0);
            m.sees();
            for by in [Rotation::By180, Rotation::By90, Rotation::By0] {
                m.set(off);
                m.turn(by);
                m.set(Capture::Open);
                m.sees();
                assert!(m.stream.switch().take_lost().is_some(), "{off:?} {by:?}");

                // As it was, it is no news.
                m.set(off);
                m.set(Capture::Open);
                m.sees();
                assert_eq!(m.stream.switch().take_lost(), None, "{off:?} {by:?}");
            }
        }
    }

    /// As while the stream before it still has the monitor. It can be turned
    /// meanwhile.
    #[test]
    fn a_rotated_monitor_that_opens_late_is_read_the_right_way_up() {
        for by in ALL {
            let mut m = Turned::of(IMAGE, by, true);
            assert!(m.stream.next_frame(Duration::ZERO).unwrap().is_none());
            m.monitor.lock(false);
            m.sees();
            assert_eq!(m.stream.generation, 1, "{by:?} from the start");

            let mut m = Turned::of(IMAGE, Rotation::By0, true);
            m.turn(by);
            m.monitor.lock(false);
            m.sees();
        }
    }

    /// What a read costs on a monitor turned each way, on the software
    /// adapter. A measurement: `cargo test --release -p hootkey-capture --
    /// --ignored --nocapture turning_cost`.
    #[test]
    #[ignore = "a measurement"]
    fn turning_cost() {
        let mut turned = ALL.map(|by| Turned::of((2560, 1600), by, false));
        for m in &mut turned {
            m.sees();
        }
        for (what, n) in [("16 tiles", 16), ("the whole image", 1)] {
            let mut took = ALL.map(|_| Vec::new());
            // In turns, so that whatever else the computer does hits them all.
            for _ in 0..100 {
                for (m, took) in turned.iter_mut().zip(&mut took) {
                    let whole = m.whole();
                    let mut areas = tiles((whole.w, whole.h));
                    areas.truncate(n);
                    if n == 1 {
                        areas = vec![whole];
                    }
                    let mut out = PixelBuffer::default();
                    m.reader.read(&areas, &mut out).unwrap();
                    let start = Instant::now();
                    m.reader.read(&areas, &mut out).unwrap();
                    took.push(start.elapsed());
                }
            }
            for (by, took) in ALL.iter().zip(&mut took) {
                took.sort();
                let (p50, p95) = (took[took.len() / 2], took[took.len() * 95 / 100]);
                println!("{what} at {}°: p50 {p50:.2?}, p95 {p95:.2?}", by.degrees());
            }
        }
    }

    #[test]
    fn a_failed_read_opens_the_shadow_again_and_says_so() {
        let mut rig = Rig::new();
        let areas = [Rect::at(2, 2, 3, 3)];
        let mut out = PixelBuffer::default();
        for opens in [true, false] {
            rig.reader.read(&areas, &mut out).unwrap();
            assert_eq!(out.opened_first(), opens);
        }
        // One that the CPU can't read.
        if let Some(o) = &mut lock(&rig.reader.open).shadow {
            o.staging = o.texture.clone();
        }
        let failed = rig.reader.read(&areas, &mut out);
        assert!(matches!(failed, Err(CaptureError::Os(_))), "{failed:?}");
        rig.reader.read(&areas, &mut out).unwrap();
        assert!(out.opened_first());
        assert!(rig.read(30) == (true, rig.overlays()));
    }
}

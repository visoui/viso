//! FSEvents: one stream over the watched trees, however many files they
//! hold — no descriptor per directory, and none per file past a budget —
//! with a kqueue vnode on each file within the budget.
//!
//! The stream reports late, in batches (a write reaches it some 13 ms on),
//! while a vnode reports a write as it happens; so the files are watched
//! both ways while descriptors last, and by the stream alone after. The
//! stream's callback triggers the kqueue's user event, so one `kevent`
//! waits on both.
//!
//! The stream reports file-level events (`kFSEventStreamCreateFlagFileEvents`)
//! on a dispatch queue of its own; the callback records each event's path
//! and the wait maps it to its group. Each watched file is a group of its
//! own, so a file is read once its own events stop: the stream hands
//! events over in batches, late, and a directory's quiet window would end
//! while a sibling is still being written. A file created, removed or
//! renamed, a path nothing watches yet and a watched directory itself touch
//! the directory holding them too, so it is rescanned. An event the system
//! could not describe (`MustScanSubDirs`, dropped events) touches every
//! group.
//!
//! A directory outside the trees the stream covers restarts the stream over
//! the new set of roots, from the last event it reported, so nothing between
//! is lost. The restart waits for the next wait, so a scan adding many such
//! directories restarts it once.

use std::collections::HashMap;
use std::ffi::{CStr, CString, c_char, c_void};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long a file's events must stop before it is read: a save that
/// truncates then writes may report twice.
pub(super) const QUIET: Duration = Duration::from_millis(5);

/// How long the stream holds events before handing them over; with
/// `NoDefer` the first of a burst comes at once.
const LATENCY: f64 = 0.0;

/// The descriptors the process may hold, raised to this where its limit is
/// lower and its hard limit allows; half of them go to file vnodes.
const DESCRIPTORS: libc::rlim_t = 10240;

/// The `EVFILT_USER` event the stream's callback and [`Wake`] trigger.
const WAKE: usize = 0;

/// The vnode changes a watched file reports.
const FILE_CHANGES: u32 = libc::NOTE_WRITE
    | libc::NOTE_EXTEND
    | libc::NOTE_ATTRIB
    | libc::NOTE_DELETE
    | libc::NOTE_RENAME
    | libc::NOTE_REVOKE;

type CFIndex = isize;
type CFAllocatorRef = *const c_void;
type CFStringRef = *const c_void;
type CFArrayRef = *const c_void;
type FSEventStreamRef = *mut c_void;
type DispatchQueue = *mut c_void;
type FSEventStreamEventId = u64;

#[repr(C)]
struct FSEventStreamContext {
    version: CFIndex,
    info: *mut c_void,
    retain: *const c_void,
    release: *const c_void,
    copy_description: *const c_void,
}

type Callback = extern "C" fn(
    FSEventStreamRef,
    *mut c_void,
    usize,
    *mut c_void,
    *const u32,
    *const FSEventStreamEventId,
);

const UTF8: u32 = 0x0800_0100;
const SINCE_NOW: FSEventStreamEventId = u64::MAX;
const FLAG_NO_DEFER: u32 = 0x02;
const FLAG_FILE_EVENTS: u32 = 0x10;
const EVENT_MUST_SCAN_SUB_DIRS: u32 = 0x01;
const EVENT_USER_DROPPED: u32 = 0x02;
const EVENT_KERNEL_DROPPED: u32 = 0x04;
const EVENT_HISTORY_DONE: u32 = 0x10;
const EVENT_ITEM_CREATED: u32 = 0x100;
const EVENT_ITEM_REMOVED: u32 = 0x200;
const EVENT_ITEM_RENAMED: u32 = 0x800;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    static kCFTypeArrayCallBacks: c_void;
    fn CFStringCreateWithBytes(
        alloc: CFAllocatorRef,
        bytes: *const u8,
        len: CFIndex,
        encoding: u32,
        external: u8,
    ) -> CFStringRef;
    fn CFArrayCreate(
        alloc: CFAllocatorRef,
        values: *const *const c_void,
        count: CFIndex,
        callbacks: *const c_void,
    ) -> CFArrayRef;
    fn CFRelease(cf: *const c_void);
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn FSEventStreamCreate(
        alloc: CFAllocatorRef,
        callback: Callback,
        context: *const FSEventStreamContext,
        paths: CFArrayRef,
        since: FSEventStreamEventId,
        latency: f64,
        flags: u32,
    ) -> FSEventStreamRef;
    fn FSEventStreamSetDispatchQueue(stream: FSEventStreamRef, queue: DispatchQueue);
    fn FSEventStreamStart(stream: FSEventStreamRef) -> u8;
    fn FSEventStreamStop(stream: FSEventStreamRef);
    fn FSEventStreamInvalidate(stream: FSEventStreamRef);
    fn FSEventStreamRelease(stream: FSEventStreamRef);
    fn FSEventsGetCurrentEventId() -> FSEventStreamEventId;
}

unsafe extern "C" {
    fn dispatch_queue_create(label: *const c_char, attr: *const c_void) -> DispatchQueue;
    fn dispatch_sync_f(
        queue: DispatchQueue,
        context: *mut c_void,
        work: extern "C" fn(*mut c_void),
    );
    fn dispatch_release(object: *mut c_void);
}

/// What the stream's callback hands the waiting thread.
#[derive(Default)]
struct Inbox {
    /// Each event's path and flags.
    paths: Vec<(PathBuf, u32)>,
    /// An event asked for a full rescan.
    everything: bool,
    /// The last event id reported, to restart a stream from.
    last: Option<FSEventStreamEventId>,
}

struct Shared {
    inbox: Mutex<Inbox>,
    /// The kqueue the wait blocks on.
    queue: OwnedFd,
}

impl Shared {
    /// Ends a wait in progress, or the next one.
    fn wake(&self) {
        let trigger = change(WAKE, libc::EVFILT_USER, 0, libc::NOTE_TRIGGER, usize::MAX);
        register(&self.queue, &trigger);
    }
}

/// A change to register: `filter` on `ident`, tagged with `group`.
fn change(ident: usize, filter: i16, flags: u16, fflags: u32, group: usize) -> libc::kevent {
    // SAFETY: `kevent` is plain data; every field the kernel reads is set
    // below and the rest must be zero.
    let mut event: libc::kevent = unsafe { std::mem::zeroed() };
    event.ident = ident;
    event.filter = filter;
    event.flags = flags;
    event.fflags = fflags;
    event.udata = group as *mut c_void;
    event
}

/// Applies `change` to the queue `queue`.
fn register(queue: &OwnedFd, change: &libc::kevent) -> bool {
    // SAFETY: one change read from a valid reference and no event list
    // written; `queue` is an open kqueue.
    unsafe {
        libc::kevent(
            queue.as_raw_fd(),
            change,
            1,
            std::ptr::null_mut(),
            0,
            std::ptr::null(),
        ) == 0
    }
}

/// `path` opened for events only, and the device and inode it is.
fn open(path: &Path) -> Option<(OwnedFd, (u64, u64))> {
    let name = CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `name` is NUL-terminated and outlives the call.
    let fd = unsafe { libc::open(name.as_ptr(), libc::O_EVTONLY | libc::O_CLOEXEC) };
    if fd < 0 {
        return None;
    }
    // SAFETY: a descriptor `open` returned is owned by nothing else.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let meta = std::fs::metadata(path).ok()?;
    Some((fd, (meta.dev(), meta.ino())))
}

/// How many file vnodes this process may hold: half its descriptors, the
/// soft limit raised first toward [`DESCRIPTORS`].
fn vnode_budget() -> usize {
    // SAFETY: `getrlimit` and `setrlimit` read and write a plain struct.
    unsafe {
        let mut limit: libc::rlimit = std::mem::zeroed();
        if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) != 0 {
            return 0;
        }
        let wanted = DESCRIPTORS.min(limit.rlim_max);
        if limit.rlim_cur < wanted {
            let raised = libc::rlimit {
                rlim_cur: wanted,
                rlim_max: limit.rlim_max,
            };
            if libc::setrlimit(libc::RLIMIT_NOFILE, &raised) == 0 {
                limit.rlim_cur = wanted;
            }
        }
        usize::try_from(limit.rlim_cur / 2).unwrap_or(usize::MAX)
    }
}

/// A file's vnode: the open file and the device and inode it is.
struct Vnode {
    _fd: OwnedFd,
    id: (u64, u64),
}

/// The stream and the directories its events report for.
pub(super) struct Events {
    shared: Arc<Shared>,
    queue: DispatchQueue,
    stream: Option<FSEventStreamRef>,
    /// The trees the stream covers; none under another.
    roots: Vec<PathBuf>,
    /// The event the first stream started after: a later stream replays
    /// from the last event reported, or from here.
    base: Option<FSEventStreamEventId>,
    /// The roots changed since the stream was made: the next wait makes it
    /// again.
    restart: bool,
    /// The group of each watched directory, by path.
    groups: HashMap<PathBuf, u32>,
    /// The group of each watched file, by path.
    files: HashMap<PathBuf, u32>,
    /// The vnode of each file within the budget, by group, with its path.
    vnodes: HashMap<u32, (PathBuf, Option<Vnode>)>,
    /// How many more file vnodes may be opened.
    budget: usize,
    /// The next group to hand out.
    next: u32,
}

// SAFETY: the queue and the stream are only used from the thread owning
// `Events`; the callback reaches only `Shared`, which is `Sync`.
unsafe impl Send for Events {}

/// Interrupts [`Events::wait`] from another thread.
pub(super) struct Wake(Arc<Shared>);

extern "C" fn on_events(
    _stream: FSEventStreamRef,
    info: *mut c_void,
    count: usize,
    paths: *mut c_void,
    flags: *const u32,
    ids: *const FSEventStreamEventId,
) {
    // SAFETY: `info` is the `Shared` the context named, kept alive by
    // `Events` until the queue has drained (`Drop`); without
    // `UseCFTypes` the paths are `count` C strings, and `flags` and `ids`
    // hold `count` entries, all valid for the call.
    let (shared, paths, flags, ids) = unsafe {
        (
            &*info.cast::<Shared>(),
            std::slice::from_raw_parts(paths.cast::<*const c_char>(), count),
            std::slice::from_raw_parts(flags, count),
            std::slice::from_raw_parts(ids, count),
        )
    };
    let mut inbox = shared.inbox.lock().unwrap_or_else(|e| e.into_inner());
    for ((&path, &flag), &id) in paths.iter().zip(flags).zip(ids) {
        inbox.last = Some(id);
        if flag & EVENT_HISTORY_DONE != 0 {
            continue;
        }
        if flag & (EVENT_MUST_SCAN_SUB_DIRS | EVENT_USER_DROPPED | EVENT_KERNEL_DROPPED) != 0 {
            inbox.everything = true;
        }
        // SAFETY: a NUL-terminated string the stream owns for the call.
        let bytes = unsafe { CStr::from_ptr(path) }.to_bytes();
        inbox
            .paths
            .push((PathBuf::from(std::ffi::OsStr::from_bytes(bytes)), flag));
    }
    drop(inbox);
    shared.wake();
}

extern "C" fn nothing(_: *mut c_void) {}

impl Events {
    /// A new stream (made once a directory is watched) and the handle that
    /// interrupts its wait.
    pub(super) fn new() -> Option<(Events, Wake)> {
        // SAFETY: a NUL-terminated label and the default (serial) attribute.
        let queue = unsafe { dispatch_queue_create(c"viso.dev.watch".as_ptr(), std::ptr::null()) };
        if queue.is_null() {
            return None;
        }
        // SAFETY: `kqueue` takes no arguments; a non-negative result is a new
        // descriptor owned by nothing else.
        let fd = unsafe { libc::kqueue() };
        if fd < 0 {
            // SAFETY: the queue made above, released once.
            unsafe { dispatch_release(queue) };
            return None;
        }
        // SAFETY: as above.
        let kqueue = unsafe { OwnedFd::from_raw_fd(fd) };
        let wake = change(
            WAKE,
            libc::EVFILT_USER,
            libc::EV_ADD | libc::EV_CLEAR,
            0,
            usize::MAX,
        );
        if !register(&kqueue, &wake) {
            // SAFETY: as above.
            unsafe { dispatch_release(queue) };
            return None;
        }
        let shared = Arc::new(Shared {
            inbox: Mutex::new(Inbox::default()),
            queue: kqueue,
        });
        let events = Events {
            shared: Arc::clone(&shared),
            queue,
            stream: None,
            roots: Vec::new(),
            base: None,
            restart: false,
            groups: HashMap::new(),
            files: HashMap::new(),
            vnodes: HashMap::new(),
            budget: vnode_budget(),
            next: 0,
        };
        Some((events, Wake(shared)))
    }

    /// Watches the entries of directory `dir`, returning the group its events
    /// report under, `None` when it is not a directory.
    pub(super) fn add_dir(&mut self, dir: &Path) -> Option<u32> {
        if let Some(&group) = self.groups.get(dir) {
            return Some(group);
        }
        if !dir.is_dir() {
            return None;
        }
        let group = self.next;
        self.next = self.next.checked_add(1)?;
        self.groups.insert(dir.to_owned(), group);
        if !self.roots.iter().any(|root| dir.starts_with(root)) {
            self.roots.retain(|root| !root.starts_with(dir));
            self.roots.push(dir.to_owned());
            // The stream the next wait makes replays from here, so a change
            // made while the rest of the tree is scanned is reported.
            if self.base.is_none() {
                // SAFETY: a plain query.
                self.base = Some(unsafe { FSEventsGetCurrentEventId() });
            }
            self.restart = true;
        }
        Some(group)
    }

    /// Watches `path`, returning the group its events report under (its
    /// own), `None` when its directory is not one.
    pub(super) fn add(&mut self, path: &Path) -> Option<u32> {
        if let Some(&group) = self.files.get(path) {
            return Some(group);
        }
        let dir = match path.parent() {
            Some(dir) if !dir.as_os_str().is_empty() => dir,
            _ => Path::new("."),
        };
        self.add_dir(dir)?;
        let group = self.next;
        self.next = self.next.checked_add(1)?;
        self.files.insert(path.to_owned(), group);
        if self.budget > 0 {
            self.budget -= 1;
            self.vnodes.insert(group, (path.to_owned(), None));
            let _ = self.arm(group);
        }
        Some(group)
    }

    /// Registers the vnode of file `group`, opening it again when its path
    /// names another file than the one open (or none was); whether it did.
    fn arm(&mut self, group: u32) -> bool {
        let Some((path, vnode)) = self.vnodes.get_mut(&group) else {
            return false;
        };
        let now = std::fs::metadata(&*path)
            .ok()
            .map(|meta| (meta.dev(), meta.ino()));
        if now.is_some() && vnode.as_ref().map(|v| v.id) == now {
            return false;
        }
        let had = vnode.take().is_some();
        let Some((fd, id)) = open(path) else {
            return had;
        };
        let watch = change(
            fd.as_raw_fd() as usize,
            libc::EVFILT_VNODE,
            libc::EV_ADD | libc::EV_CLEAR,
            FILE_CHANGES,
            group as usize,
        );
        if register(&self.shared.queue, &watch) {
            *vnode = Some(Vnode { _fd: fd, id });
        }
        true
    }

    /// Makes the stream again over `roots`, from the last event the old one
    /// reported.
    fn start(&mut self) {
        self.restart = false;
        let since = {
            let inbox = self.shared.inbox.lock().unwrap_or_else(|e| e.into_inner());
            inbox.last.or(self.base)
        };
        let since = since.unwrap_or_else(|| {
            // SAFETY: a plain query.
            let now = unsafe { FSEventsGetCurrentEventId() };
            self.base = Some(now);
            SINCE_NOW
        });
        self.stop();
        let strings: Vec<CFStringRef> = self
            .roots
            .iter()
            .map(|root| {
                let bytes = root.as_os_str().as_bytes();
                // SAFETY: `bytes` is valid for its length for the call.
                unsafe {
                    CFStringCreateWithBytes(
                        std::ptr::null(),
                        bytes.as_ptr(),
                        bytes.len() as CFIndex,
                        UTF8,
                        0,
                    )
                }
            })
            .filter(|s| !s.is_null())
            .collect();
        // SAFETY: `strings` holds live CF strings; the array retains them,
        // so each is released after; the context's `info` outlives the
        // stream (`Drop`).
        unsafe {
            let array = CFArrayCreate(
                std::ptr::null(),
                strings.as_ptr(),
                strings.len() as CFIndex,
                &raw const kCFTypeArrayCallBacks,
            );
            for s in strings {
                CFRelease(s);
            }
            if array.is_null() {
                return;
            }
            let context = FSEventStreamContext {
                version: 0,
                info: Arc::as_ptr(&self.shared).cast_mut().cast(),
                retain: std::ptr::null(),
                release: std::ptr::null(),
                copy_description: std::ptr::null(),
            };
            let stream = FSEventStreamCreate(
                std::ptr::null(),
                on_events,
                &context,
                array,
                since,
                LATENCY,
                FLAG_NO_DEFER | FLAG_FILE_EVENTS,
            );
            CFRelease(array);
            if stream.is_null() {
                return;
            }
            FSEventStreamSetDispatchQueue(stream, self.queue);
            if FSEventStreamStart(stream) == 0 {
                FSEventStreamInvalidate(stream);
                FSEventStreamRelease(stream);
                return;
            }
            self.stream = Some(stream);
        }
    }

    fn stop(&mut self) {
        if let Some(stream) = self.stream.take() {
            // SAFETY: a started stream, stopped, invalidated and released
            // once.
            unsafe {
                FSEventStreamStop(stream);
                FSEventStreamInvalidate(stream);
                FSEventStreamRelease(stream);
            }
        }
    }

    /// Blocks until a watched tree changes, [`Wake::wake`] is called or
    /// `timeout` passes, and pushes the groups that changed to `touched`.
    pub(super) fn wait(&mut self, timeout: Option<Duration>, touched: &mut Vec<u32>) {
        if self.restart {
            self.start();
        }
        // SAFETY: `kevent` is plain data; the kernel overwrites the entries it
        // reports.
        let mut out: [libc::kevent; 32] = unsafe { std::mem::zeroed() };
        let limit = timeout.map(|t| libc::timespec {
            tv_sec: t.as_secs().min(i32::MAX as u64) as libc::time_t,
            tv_nsec: libc::c_long::from(t.subsec_nanos() as i32),
        });
        let pending = {
            let inbox = self.shared.inbox.lock().unwrap_or_else(|e| e.into_inner());
            !inbox.paths.is_empty() || inbox.everything
        };
        let zero = libc::timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: no change list; `out` has room for the events allowed;
        // the timeout lives across the call.
        let count = unsafe {
            libc::kevent(
                self.shared.queue.as_raw_fd(),
                std::ptr::null(),
                0,
                out.as_mut_ptr(),
                out.len() as libc::c_int,
                if pending {
                    &zero
                } else {
                    limit.as_ref().map_or(std::ptr::null(), |limit| limit)
                },
            )
        };
        let touch = |touched: &mut Vec<u32>, group: u32| {
            if !touched.contains(&group) {
                touched.push(group);
            }
        };
        let mut moved = Vec::new();
        for event in &out[..usize::try_from(count).unwrap_or(0)] {
            if event.filter != libc::EVFILT_VNODE {
                continue;
            }
            let Ok(group) = u32::try_from(event.udata as usize) else {
                continue;
            };
            touch(touched, group);
            if event.fflags & (libc::NOTE_DELETE | libc::NOTE_RENAME | libc::NOTE_REVOKE) != 0 {
                moved.push(group);
            }
        }
        let (paths, everything) = {
            let mut inbox = self.shared.inbox.lock().unwrap_or_else(|e| e.into_inner());
            (
                std::mem::take(&mut inbox.paths),
                std::mem::take(&mut inbox.everything),
            )
        };
        if everything {
            self.groups.values().for_each(|&g| touch(touched, g));
            self.files.values().for_each(|&g| touch(touched, g));
            moved.extend(self.vnodes.keys().copied());
        }
        for (path, flags) in &paths {
            let file = self.files.get(path).copied();
            let changed =
                flags & (EVENT_ITEM_CREATED | EVENT_ITEM_REMOVED | EVENT_ITEM_RENAMED) != 0;
            if let Some(group) = file {
                // A file with a vnode heard of its writes as they came; the
                // stream's report of them, late, could time a read into the
                // middle of the next.
                let armed = self.vnodes.get(&group).is_some_and(|(_, v)| v.is_some());
                if !armed {
                    touch(touched, group);
                }
                if changed {
                    moved.push(group);
                }
            }
            if let Some(&group) = self.groups.get(path) {
                touch(touched, group);
            }
            if (file.is_none() || changed)
                && let Some(&group) = path.parent().and_then(|dir| self.groups.get(dir))
            {
                touch(touched, group);
            }
        }
        // A file replaced or gone: its directory is scanned, and its vnode
        // opened again on what the path names now, which is a change.
        for group in moved {
            if !self.arm(group) {
                continue;
            }
            touch(touched, group);
            if let Some(dir) = self
                .vnodes
                .get(&group)
                .and_then(|(path, _)| path.parent())
                .and_then(|dir| self.groups.get(dir))
                .copied()
            {
                touch(touched, dir);
            }
        }
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        self.stop();
        // SAFETY: an empty work item run on the stream's serial queue waits
        // out any callback still running, so none reaches `shared` after it
        // is gone; the queue is released once.
        unsafe {
            dispatch_sync_f(self.queue, std::ptr::null_mut(), nothing);
            dispatch_release(self.queue);
        }
    }
}

impl Wake {
    pub(super) fn wake(&self) {
        self.0.wake();
    }
}

//! Background thread for the slow brightness backends (DDC/CI and WMI).
//!
//! The UI thread never blocks on a monitor. It records the brightness it wants
//! ("desired") and the worker applies only the latest value, so dragging a slider over a
//! slow DDC/CI link stays smooth. The thread is started on first use; when every display
//! is HDR (SDR white level is a fast local call) it is never created at all.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::System::Com::{COINIT_MULTITHREADED, CoInitializeEx};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::ddc::Ddc;
use crate::display::Status;
use crate::wmi::Wmi;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Ddc,
    Internal,
}

/// What the UI needs to know about one monitor.
#[derive(Clone, Copy, Debug)]
pub struct Snapshot {
    pub status: Status,
    pub value: u32,
    /// A value is waiting to be written; the UI's own value is newer than `value`.
    pub pending: bool,
}

struct Slot {
    path: String,
    hmon: isize,
    kind: Kind,
    alive: bool,
    need_probe: bool,
    need_read: bool,
    desired: Option<u32>,
    status: Status,
    value: u32,
}

#[derive(Default)]
struct Shared {
    slots: Vec<Slot>,
    notify: isize,
}

struct Worker {
    shared: Mutex<Shared>,
    wake: Condvar,
}

static WORKER: OnceLock<Arc<Worker>> = OnceLock::new();
static NOTIFY: Mutex<isize> = Mutex::new(0);

/// Window that receives `msg` (with no parameters) whenever results change.
pub fn set_notify(hwnd: HWND) {
    *NOTIFY.lock().unwrap() = hwnd.0 as isize;
    if let Some(w) = WORKER.get() {
        w.shared.lock().unwrap().notify = hwnd.0 as isize;
    }
}

pub const MSG_RESULTS: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 2;

fn worker() -> &'static Arc<Worker> {
    WORKER.get_or_init(|| {
        let w = Arc::new(Worker {
            shared: Mutex::new(Shared { slots: Vec::new(), notify: *NOTIFY.lock().unwrap() }),
            wake: Condvar::new(),
        });
        let w2 = w.clone();
        std::thread::Builder::new()
            .name("brightness-worker".into())
            .stack_size(256 * 1024)
            .spawn(move || run(w2))
            .expect("spawn worker");
        w
    })
}

/// Tells the worker which monitors exist now. New or re-plugged monitors get probed,
/// monitors that went away have their handles released.
pub fn sync(items: &[(String, HMONITOR, Kind)]) {
    if items.is_empty() && WORKER.get().is_none() {
        return; // nothing slow to manage: don't even start the thread
    }
    let w = worker();
    let mut g = w.shared.lock().unwrap();
    for s in g.slots.iter_mut() {
        s.alive = false;
    }
    for (path, hmon, kind) in items {
        let hmon = hmon.0 as isize;
        match g.slots.iter_mut().find(|s| &s.path == path && s.kind == *kind) {
            Some(s) => {
                s.alive = true;
                if s.hmon != hmon {
                    s.hmon = hmon;
                    s.need_probe = true;
                    s.status = Status::Probing;
                }
            }
            None => g.slots.push(Slot {
                path: path.clone(),
                hmon,
                kind: *kind,
                alive: true,
                need_probe: true,
                need_read: false,
                desired: None,
                status: Status::Probing,
                value: 0,
            }),
        }
    }
    drop(g);
    w.wake.notify_one();
}

/// Requests a new brightness; only the most recent request is applied.
pub fn set(path: &str, value: u32) {
    let w = worker();
    let mut g = w.shared.lock().unwrap();
    if let Some(s) = g.slots.iter_mut().find(|s| s.path == path && s.alive) {
        s.desired = Some(value.min(100));
        drop(g);
        w.wake.notify_one();
    }
}

/// Re-reads every ready monitor (e.g. its own OSD buttons may have changed brightness).
pub fn refresh_all() {
    let Some(w) = WORKER.get() else { return };
    let mut g = w.shared.lock().unwrap();
    for s in g.slots.iter_mut().filter(|s| s.alive && s.status == Status::Ready) {
        s.need_read = true;
    }
    drop(g);
    w.wake.notify_one();
}

pub fn snapshot(path: &str) -> Option<Snapshot> {
    let w = WORKER.get()?;
    let g = w.shared.lock().unwrap();
    g.slots.iter().find(|s| s.path == path && s.alive).map(|s| Snapshot {
        status: s.status,
        value: s.value,
        pending: s.desired.is_some(),
    })
}

enum Task {
    Drop(String),
    Probe(String, isize, Kind),
    Set(String, u32),
    Read(String),
}

fn next_task(g: &mut Shared) -> Option<Task> {
    if let Some(i) = g.slots.iter().position(|s| !s.alive) {
        let s = g.slots.remove(i);
        return Some(Task::Drop(s.path));
    }
    if let Some(s) = g.slots.iter_mut().find(|s| s.need_probe) {
        s.need_probe = false;
        s.need_read = false;
        return Some(Task::Probe(s.path.clone(), s.hmon, s.kind));
    }
    if let Some(s) = g.slots.iter_mut().find(|s| s.desired.is_some() && s.status == Status::Ready) {
        return Some(Task::Set(s.path.clone(), s.desired.unwrap()));
    }
    if let Some(s) = g.slots.iter_mut().find(|s| s.need_read) {
        s.need_read = false;
        return Some(Task::Read(s.path.clone()));
    }
    None
}

enum Channel {
    Ddc(Ddc),
    Wmi,
}

fn run(w: Arc<Worker>) {
    let mut channels: HashMap<String, Channel> = HashMap::new();
    let mut wmi: Option<Wmi> = None;
    let mut com_ready = false;

    loop {
        let task = {
            let mut g = w.shared.lock().unwrap();
            loop {
                if let Some(t) = next_task(&mut g) {
                    break t;
                }
                g = w.wake.wait(g).unwrap();
            }
        };

        // Do the slow I/O without holding the lock.
        let mut result: Option<(String, Status, Option<u32>)> = None;
        let mut applied: Option<(String, u32, bool)> = None;
        match task {
            Task::Drop(path) => {
                channels.remove(&path);
            }
            Task::Probe(path, hmon, kind) => {
                channels.remove(&path);
                let opened = match kind {
                    Kind::Ddc => Ddc::open(HMONITOR(hmon as *mut _)).map(|(d, v)| (Channel::Ddc(d), v)),
                    Kind::Internal => {
                        if !com_ready {
                            com_ready = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };
                        }
                        if wmi.is_none() && com_ready {
                            wmi = Wmi::connect();
                        }
                        wmi.as_ref().and_then(|m| m.get()).map(|v| (Channel::Wmi, v))
                    }
                };
                result = Some(match opened {
                    Some((ch, v)) => {
                        channels.insert(path.clone(), ch);
                        (path, Status::Ready, Some(v))
                    }
                    None => (path, Status::Unsupported, None),
                });
            }
            Task::Set(path, v) => {
                let ok = match channels.get(&path) {
                    Some(Channel::Ddc(d)) => d.set(v),
                    Some(Channel::Wmi) => wmi.as_ref().is_some_and(|m| m.set(v)),
                    None => false,
                };
                applied = Some((path, v, ok));
            }
            Task::Read(path) => {
                let v = match channels.get(&path) {
                    Some(Channel::Ddc(d)) => d.get(),
                    Some(Channel::Wmi) => wmi.as_ref().and_then(|m| m.get()),
                    None => None,
                };
                if let Some(v) = v {
                    result = Some((path, Status::Ready, Some(v)));
                }
            }
        }

        let mut g = w.shared.lock().unwrap();
        let mut changed = false;
        if let Some((path, status, value)) = result {
            if let Some(s) = g.slots.iter_mut().find(|s| s.path == path) {
                s.status = status;
                if let Some(v) = value {
                    s.value = v;
                }
                changed = true;
            }
        }
        if let Some((path, v, ok)) = applied {
            if let Some(s) = g.slots.iter_mut().find(|s| s.path == path) {
                if s.desired == Some(v) {
                    s.desired = None;
                }
                if ok {
                    s.value = v;
                } else {
                    // The link dropped (monitor asleep, cable re-plugged...): reopen it.
                    s.desired = None;
                    s.need_probe = true;
                    s.status = Status::Probing;
                    changed = true;
                }
            }
        }
        let notify = g.notify;
        drop(g);
        if changed && notify != 0 {
            unsafe {
                let _ = PostMessageW(Some(HWND(notify as *mut _)), MSG_RESULTS, WPARAM(0), LPARAM(0));
            }
        }
    }
}

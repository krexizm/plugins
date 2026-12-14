//! PlatformSpoof's native half: swaps the SocketSink::start_send vtable slot
//! on Discord's gateway transport and rewrites `os`, `browser` and `device`
//! inside the `properties` object of the IDENTIFY frame (op 2).

use std::{
    ffi::c_void,
    fs::{self, OpenOptions},
    io::Write as _,
    mem::offset_of,
    path::PathBuf,
    sync::{
        Mutex, OnceLock, PoisonError, RwLock,
        atomic::{AtomicU64, AtomicU8, AtomicUsize, Ordering},
    },
    time::{SystemTime, UNIX_EPOCH},
};

use phoenix_hook::image::Image;
use phoenix_sigs::{
    index::{
        Index,
        Isa,
        Op,
        Parts,
    },
    locate,
    locate::gateway::WS_MESSAGE_TEXT_TAG,
};
use serde::{
    Deserialize,
    Serialize,
    de::DeserializeOwned,
};

/// Sunbird's `phoenix_runtime::native::ABI_VERSION`.
const ABI_VERSION: u32 = 1;
const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;
const LOG_NAME: &str = "platform-spoof.log";
const CACHE_LOCATE: &str = "locate";
const CACHE_PLATFORM: &str = "platform";
const ADOPT_ANCHOR: &[u8] = b"gateway connect adopted the early socket";
const START_SEND_SLOT: usize = 32;
const PROP_KEYS: [&str; 3] = ["os", "browser", "device"];

/// What `sunbird_native_init` / `sunbird_native_early` receive, laid out as
/// Sunbird 0.8.1's `phoenix_runtime::native::Api`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Api {
    pub version:       u32,
    pub context:       usize,
    pub log:           unsafe extern "C" fn(context: usize, level: u32, text: *const u8, len: usize),
    pub hook:          unsafe extern "C" fn(
        context: usize,
        target: *mut c_void,
        detour: *mut c_void,
        original: *mut *mut c_void,
    ) -> i32,
    pub unhook:        unsafe extern "C" fn(context: usize, target: *mut c_void) -> i32,
    pub query:         unsafe extern "C" fn(
        context: usize,
        what: *const u8,
        len: usize,
        reply: Reply,
        slot: *mut c_void,
    ) -> i32,
    pub observe_draw:  unsafe extern "C" fn(context: usize, callback: Option<DrawCallback>) -> i32,
    pub redraw:        unsafe extern "C" fn(context: usize),
    pub index:         unsafe extern "C" fn(context: usize) -> *const c_void,
    pub cached:        unsafe extern "C" fn(
        context: usize,
        name: *const u8,
        len: usize,
        reply: Reply,
        slot: *mut c_void,
    ) -> i32,
    pub cache:         unsafe extern "C" fn(
        context: usize,
        name: *const u8,
        len: usize,
        value: *const u8,
        value_len: usize,
    ) -> i32,
    pub keep_frames:   unsafe extern "C" fn(context: usize, on: i32) -> i32,
    pub present_again: unsafe extern "C" fn(context: usize, pace_with_display: i32),
    pub backdrop:
        unsafe extern "C" fn(context: usize, drawing: i32, reason: *const u8, len: usize) -> i32,
}

const _: () = {
    assert!(size_of::<Api>() == 112);
    assert!(offset_of!(Api, context) == 8);
    assert!(offset_of!(Api, index) == 64);
    assert!(offset_of!(Api, cached) == 72);
    assert!(offset_of!(Api, cache) == 80);
    assert!(offset_of!(Api, backdrop) == 104);
};

pub type Reply = unsafe extern "C" fn(slot: *mut c_void, bytes: *const u8, len: usize);
pub type DrawCallback = unsafe extern "C" fn(renderer: usize, entering: i32);

/// `WsMessage::Text(String)`: tag then the host's `String` buffer.
#[repr(C)]
struct RawWsMessage {
    tag:     u64,
    payload: RawVec,
}

/// Desktop Phoenix's `String` layout (`crates/runtime-desktop/src/discord.rs`).
#[repr(C)]
struct RawVec {
    cap: usize,
    ptr: *mut u8,
    len: usize,
}

const _: () = {
    assert!(size_of::<RawVec>() == 24);
    assert!(offset_of!(RawVec, ptr) == 8);
    assert!(offset_of!(RawVec, len) == 16);
    assert!(size_of::<RawWsMessage>() == 32);
    assert!(offset_of!(RawWsMessage, payload) == 8);
};

type StartSendFn =
    unsafe extern "C" fn(*mut c_void, *mut c_void, *mut RawWsMessage) -> *mut c_void;
type HostAllocFn = unsafe extern "C" fn(usize, usize) -> *mut u8;
type HostDeallocFn = unsafe extern "C" fn(*mut u8, usize, usize);

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Platform {
    Off = 0,
    Desktop = 1,
    Web = 2,
    Mobile = 3,
    Meta = 4,
    Console = 5,
}

impl Platform {
    const fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Desktop => "desktop",
            Self::Web => "web",
            Self::Mobile => "mobile",
            Self::Meta => "meta",
            Self::Console => "console",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "off" => Some(Self::Off),
            "desktop" => Some(Self::Desktop),
            "web" => Some(Self::Web),
            "mobile" => Some(Self::Mobile),
            "meta" => Some(Self::Meta),
            "console" => Some(Self::Console),
            _ => None,
        }
    }

    fn from_u8(value: u8) -> Option<Self> {
        match value {
            0 => Some(Self::Off),
            1 => Some(Self::Desktop),
            2 => Some(Self::Web),
            3 => Some(Self::Mobile),
            4 => Some(Self::Meta),
            5 => Some(Self::Console),
            _ => None,
        }
    }

    /// PlatformSpoof's `getSpoofProps` table.
    const fn spoof(self) -> Option<Spoof> {
        match self {
            Self::Off => None,
            Self::Desktop => Some(Spoof {
                os:      "Windows",
                browser: "Discord Client",
                device:  "",
            }),
            Self::Web => Some(Spoof {
                os:      "Linux",
                browser: "Chrome",
                device:  "",
            }),
            Self::Mobile => Some(Spoof {
                os:      "Android",
                browser: "Discord Android",
                device:  "Discord Android",
            }),
            Self::Meta => Some(Spoof {
                os:      "Android",
                browser: "Discord VR",
                device:  "Meta Quest",
            }),
            Self::Console => Some(Spoof {
                os:      "Playstation",
                browser: "Discord Embedded",
                device:  "PlayStation",
            }),
        }
    }
}

#[derive(Clone, Copy)]
struct Spoof {
    os:      &'static str,
    browser: &'static str,
    device:  &'static str,
}

impl Spoof {
    const fn value(self, index: usize) -> &'static str {
        match index {
            0 => self.os,
            1 => self.browser,
            _ => self.device,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct Located {
    slots:   Vec<usize>,
    alloc:   usize,
    dealloc: usize,
}

struct Installed {
    slots: Vec<usize>,
    prev:  usize,
}

static API: RwLock<Option<Api>> = RwLock::new(None);
static STATE: Mutex<Option<Installed>> = Mutex::new(None);
static LOG_PATH: OnceLock<PathBuf> = OnceLock::new();
static PLATFORM: AtomicU8 = AtomicU8::new(Platform::Mobile as u8);
static PREV: AtomicUsize = AtomicUsize::new(0);
static ALLOC: AtomicUsize = AtomicUsize::new(0);
static DEALLOC: AtomicUsize = AtomicUsize::new(0);
static TEXT_FRAMES: AtomicU64 = AtomicU64::new(0);
static IDENTIFIES: AtomicU64 = AtomicU64::new(0);

fn api() -> Option<Api> {
    *API.read().unwrap_or_else(PoisonError::into_inner)
}

fn guard<T>(fallback: T, f: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(fallback)
}

unsafe extern "C" fn take_reply(slot: *mut c_void, bytes: *const u8, len: usize) {
    if slot.is_null() || bytes.is_null() {
        return;
    }
    // SAFETY: `slot` is the caller's `Option<Vec<u8>>`, and `bytes` is readable for `len`.
    unsafe {
        *slot.cast::<Option<Vec<u8>>>() =
            Some(std::slice::from_raw_parts(bytes, len).to_vec());
    }
}

fn query_text(api: &Api, what: &str) -> Option<String> {
    let mut answer = None::<Vec<u8>>;
    // SAFETY: `what` and `answer` outlive the call, and `take_reply` writes the type it has.
    let known = unsafe {
        (api.query)(
            api.context,
            what.as_ptr(),
            what.len(),
            take_reply,
            (&raw mut answer).cast(),
        )
    };
    (known == 0)
        .then_some(answer)
        .flatten()
        .and_then(|bytes| String::from_utf8(bytes).ok())
}

fn log_path() -> &'static PathBuf {
    LOG_PATH.get_or_init(|| {
        if let Some(api) = api()
            && let Some(home) = query_text(&api, "home")
        {
            let dir = PathBuf::from(home).join("storage");
            let _ = fs::create_dir_all(&dir);
            return dir.join(LOG_NAME);
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let dir = PathBuf::from(local)
                .join("DiscordPhoenix")
                .join("sunbird")
                .join("storage");
            let _ = fs::create_dir_all(&dir);
            return dir.join(LOG_NAME);
        }
        std::env::temp_dir().join(LOG_NAME)
    })
}

fn note(level: u32, text: &str) {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    if let Ok(mut file) = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path())
    {
        let _ = writeln!(file, "[{now}] {text}");
    }
    if let Some(api) = api() {
        // SAFETY: `text` is readable for its length and outlives the call.
        unsafe { (api.log)(api.context, level, text.as_ptr(), text.len()) };
    }
}

fn read_cache(api: &Api, name: &str) -> Option<Vec<u8>> {
    let mut saved = None::<Vec<u8>>;
    // SAFETY: `name` and `saved` outlive the call, and `take_reply` writes the type it has.
    let known = unsafe {
        (api.cached)(
            api.context,
            name.as_ptr(),
            name.len(),
            take_reply,
            (&raw mut saved).cast(),
        )
    };
    (known == 0).then_some(saved).flatten()
}

fn cached<T: Serialize + DeserializeOwned>(
    name: &str,
    locate: impl FnOnce() -> Result<T, String>,
) -> Result<T, String> {
    let Some(api) = api() else {
        return locate();
    };
    if let Some(saved) = read_cache(&api, name)
        && let Ok(value) = serde_json::from_slice::<T>(&saved)
    {
        return Ok(value);
    }
    let found = locate();
    if let Ok(value) = &found
        && let Ok(json) = serde_json::to_vec(value)
    {
        // SAFETY: `name` and `json` outlive the call.
        let status = unsafe {
            (api.cache)(
                api.context,
                name.as_ptr(),
                name.len(),
                json.as_ptr(),
                json.len(),
            )
        };
        if status != 0 {
            note(1, &format!("Sunbird did not cache {name}"));
        }
    }
    found
}

fn cached_platform(api: &Api) -> Option<Platform> {
    let saved = read_cache(api, CACHE_PLATFORM)?;
    let name: String = serde_json::from_slice(&saved).ok()?;
    Platform::parse(&name)
}

fn store_platform(api: &Api, platform: Platform) {
    let Ok(json) = serde_json::to_vec(platform.name()) else {
        return;
    };
    // SAFETY: `json` outlives the call.
    let status = unsafe {
        (api.cache)(
            api.context,
            CACHE_PLATFORM.as_ptr(),
            CACHE_PLATFORM.len(),
            json.as_ptr(),
            json.len(),
        )
    };
    if status != 0 {
        note(1, "Sunbird did not cache the platform");
    }
}

fn read_word(addr: usize) -> Option<usize> {
    if addr == 0 || !addr.is_multiple_of(8) {
        return None;
    }
    // SAFETY: callers pass slot addresses from the located vtable or its cache.
    Some(unsafe { *(addr as *const usize) })
}

fn detour_addr() -> usize {
    start_send_detour as *const () as usize
}

/// `[drop, size, align, poll_ready, start_send, poll_flush, poll_close]` of a
/// `dyn Sink` vtable. After Sunbird's own gateway hook, `start_send` points
/// outside Discord's image, so only the other four methods must be in-image.
fn vtable_start_send(image: &Image<'_>, vtable: usize) -> Option<usize> {
    if !vtable.is_multiple_of(8) {
        return None;
    }
    let read = |slot: usize| image.read_usize(vtable.checked_add(slot * 8)?);
    let drop_fn = read(0)?;
    let size = read(1)?;
    let align = read(2)?;
    let poll_ready = read(3)?;
    let start_send = read(4)?;
    let poll_flush = read(5)?;
    let poll_close = read(6)?;
    if !(0x20..=0x2000).contains(&size)
        || !align.is_power_of_two()
        || align > 64
        || start_send == 0
    {
        return None;
    }
    [drop_fn, poll_ready, poll_flush, poll_close]
        .into_iter()
        .all(|func| image.is_function(func))
        .then_some(start_send)
}

/// The SocketSink slots. When Sunbird's `gateway_send` already swapped them,
/// `gateway::send` refuses because the slot no longer points into Discord's
/// image; this repeats its vtable lookup without decoding the replaced slot.
fn locate_gateway(ix: &Index<'_>) -> Result<Vec<usize>, String> {
    match locate::gateway::send(ix) {
        Ok(found) => return Ok(found.start_send_slots),
        Err(err) => note(
            2,
            &format!("gateway::send missed ({err}); using hooked-slot locator"),
        ),
    }
    let anchor = match ix.text(ADOPT_ANCHOR).as_slice() {
        [only] => *only,
        found => return Err(format!("gateway adopt anchor matched {} times", found.len())),
    };
    let opens = ix.loaders(anchor..anchor + 1);
    if opens.is_empty() {
        return Err("gateway adopt anchor is never loaded".to_owned());
    }
    let mut candidates = Vec::new();
    for func in opens {
        for step in func.steps() {
            if let Op::Addr { target: vtable, .. } = step.op
                && vtable_start_send(ix.image, vtable).is_some()
            {
                candidates.push(vtable);
            }
        }
    }
    candidates.sort_unstable();
    candidates.dedup();
    let vtable = match candidates.as_slice() {
        [only] => *only,
        _ => return Err(format!("SocketSink vtable matched {} times", candidates.len())),
    };
    let primary = vtable + START_SEND_SLOT;
    let prev = ix
        .image
        .read_usize(primary)
        .filter(|&value| value != 0)
        .ok_or("SocketSink start_send slot is empty")?;
    let mut slots = ix
        .image
        .pointers_to(prev)
        .into_iter()
        .filter(|&slot| {
            slot.checked_sub(START_SEND_SLOT)
                .and_then(|table| vtable_start_send(ix.image, table))
                == Some(prev)
        })
        .collect::<Vec<_>>();
    slots.push(primary);
    slots.sort_unstable();
    slots.dedup();
    Ok(slots)
}

fn locate_allocator(ix: &Index<'_>) -> Result<(usize, usize), String> {
    let transport = locate::http::http_transport(ix)?;
    if let (Some(alloc), Some(dealloc)) = (transport.host_alloc, transport.host_dealloc) {
        return Ok((alloc, dealloc));
    }
    let gpui = locate::gpui::gpui(ix)?;
    locate::http::host_allocator(ix, gpui.alloc_or_oom)
}

fn locate_all() -> Result<Located, String> {
    let api = api().ok_or("Sunbird's API is gone")?;
    // SAFETY: Sunbird's `index` takes its context and returns Parts valid for the process.
    let parts = unsafe { (api.index)(api.context) };
    if parts.is_null() {
        return Err("Sunbird couldn't index Discord's code".to_owned());
    }
    // SAFETY: Sunbird keeps its shared index alive for the life of the process.
    let parts: &'static Parts = unsafe { &*parts.cast::<Parts>() };

    // SAFETY: Discord's modules stay mapped for the life of the process.
    let mut images = unsafe { Image::loaded() };
    if images.is_empty() {
        return Err("no loaded modules".to_owned());
    }
    let target = images
        .iter()
        .position(|image| phoenix_sigs::LIBRARIES.contains(&image.file_name()))
        .unwrap_or(0);
    let mut image = images.swap_remove(target);
    let base = |image: &Image<'_>| {
        image
            .segments
            .iter()
            .map(|segment| segment.addr)
            .min()
            .unwrap_or(0)
    };
    if base(&image) != parts.base {
        let Some(at) = images.iter().position(|other| base(other) == parts.base) else {
            return Err(format!(
                "no loaded module at Sunbird's index base {:#x}",
                parts.base
            ));
        };
        image = images.swap_remove(at);
    }
    // SAFETY: `parts` came from Sunbird's index of this image and outlives the process.
    let index = unsafe { Index::from_parts(&image, Isa::HOST, parts) }?;
    let slots = locate_gateway(&index)?;
    let (alloc, dealloc) = match locate_allocator(&index) {
        Ok(pair) => pair,
        Err(err) => {
            note(
                1,
                &format!("host allocator not found ({err}); longer payloads cannot be written"),
            );
            (0, 0)
        },
    };
    note(
        2,
        &format!("located gateway slots {slots:#x?}; alloc={alloc:#x} dealloc={dealloc:#x}"),
    );
    Ok(Located {
        slots,
        alloc,
        dealloc,
    })
}

fn install(located: Located) -> Result<(), String> {
    if located.slots.is_empty() {
        return Err("no SocketSink::start_send slots".to_owned());
    }
    let detour = detour_addr();
    let mut previous = Vec::with_capacity(located.slots.len());
    for &slot in &located.slots {
        let value = read_word(slot).ok_or_else(|| format!("slot {slot:#x} is not readable"))?;
        if value == 0 {
            return Err(format!("slot {slot:#x} is null"));
        }
        previous.push(value);
    }
    let prev = previous[0];
    if previous.iter().any(|&value| value != prev) {
        return Err(format!("slots hold different targets: {previous:#x?}"));
    }
    if prev == detour {
        return Err("slot already holds this library's detour".to_owned());
    }
    let writes = located
        .slots
        .iter()
        .map(|&slot| (slot, detour))
        .collect::<Vec<_>>();
    // SAFETY: every slot is a verified, aligned vtable word in Discord's image.
    let swapped = unsafe { phoenix_hook::image::swap_words(&writes) }
        .map_err(|err| format!("swapping vtable slots: {err}"))?;
    if swapped.iter().any(|&value| value != prev) {
        let rollback = located
            .slots
            .iter()
            .copied()
            .zip(swapped.iter().copied())
            .collect::<Vec<_>>();
        // SAFETY: undo the writes just made.
        let _ = unsafe { phoenix_hook::image::swap_words(&rollback) };
        return Err(format!("slots changed while installing: {swapped:#x?}"));
    }
    PREV.store(prev, Ordering::Release);
    ALLOC.store(located.alloc, Ordering::Release);
    DEALLOC.store(located.dealloc, Ordering::Release);
    let slots = located.slots;
    *STATE.lock().unwrap_or_else(PoisonError::into_inner) = Some(Installed {
        slots: slots.clone(),
        prev,
    });
    note(
        2,
        &format!(
            "hooks installed: {} slot(s) {slots:#x?}, chaining to {prev:#x}",
            slots.len()
        ),
    );
    Ok(())
}

fn start() -> i32 {
    let Some(api) = api() else {
        return -1;
    };
    let platform = cached_platform(&api).unwrap_or(Platform::Mobile);
    PLATFORM.store(platform as u8, Ordering::Release);

    {
        let state = STATE.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(installed) = state.as_ref() {
            let detour = detour_addr();
            if installed
                .slots
                .iter()
                .all(|&slot| read_word(slot) == Some(detour))
            {
                note(
                    2,
                    &format!(
                        "init again: hooks already installed, platform={}",
                        platform.name()
                    ),
                );
                return 0;
            }
            note(
                0,
                "init again: installed slots no longer hold this library's detour",
            );
            return -1;
        }
    }

    note(
        2,
        &format!(
            "init: api v{} context={} platform={}",
            api.version,
            api.context,
            platform.name()
        ),
    );
    let located = match cached(CACHE_LOCATE, locate_all) {
        Ok(located) => located,
        Err(err) => {
            note(0, &format!("locate failed: {err}"));
            return -1;
        }
    };
    match install(located) {
        Ok(()) => 0,
        Err(err) => {
            note(0, &format!("install failed: {err}"));
            -1
        }
    }
}

/// Starts the library: keeps `api`, loads the saved platform and hooks the
/// gateway send slot. Called again on the same image after an unload.
///
/// # Safety
///
/// `api` is null or points to Sunbird's `Api` for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sunbird_native_init(api: *const Api) -> i32 {
    guard(-1, || unsafe { with_api(api, start) })
}

/// Runs from Sunbird's loader before Discord's entry point on later starts, so
/// the hook is in place before the first IDENTIFY goes out.
///
/// # Safety
///
/// `api` is null or points to Sunbird's `Api` for this call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn sunbird_native_early(api: *const Api) -> i32 {
    guard(-1, || unsafe { with_api(api, start) })
}

/// Removes the vtable swaps so a reload starts clean.
#[unsafe(no_mangle)]
pub extern "C" fn sunbird_native_unload() {
    guard((), || {
        let installed = STATE
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(installed) = installed else {
            return;
        };
        let detour = detour_addr();
        let writes = installed
            .slots
            .iter()
            .filter(|&&slot| read_word(slot) == Some(detour))
            .map(|&slot| (slot, installed.prev))
            .collect::<Vec<_>>();
        if writes.is_empty() {
            return;
        }
        // SAFETY: these are the slots this library swapped, still holding its detour.
        match unsafe { phoenix_hook::image::swap_words(&writes) } {
            Ok(_) => note(2, &format!("unloaded: restored {} slot(s)", writes.len())),
            Err(err) => note(0, &format!("unloaded: restoring slots failed: {err}")),
        }
    });
}

unsafe fn with_api(api: *const Api, start: impl FnOnce() -> i32) -> i32 {
    if api.is_null() {
        return -2;
    }
    // SAFETY: Sunbird passes a live `Api` table for this call.
    let table = unsafe { *api };
    if table.version != ABI_VERSION {
        return -3;
    }
    *API.write().unwrap_or_else(PoisonError::into_inner) = Some(table);
    start()
}

/// `phoenix.native.call(library, "set-platform", "<name>")`: stores the choice
/// in memory and in Sunbird's per-build native cache for the next start.
///
/// # Safety
///
/// `arg` is null or points to `len` readable bytes.
#[unsafe(export_name = "set-platform")]
pub unsafe extern "C" fn set_platform(
    arg: *const u8,
    len: usize,
    _reply: Reply,
    _slot: *mut c_void,
) {
    guard((), || {
        if arg.is_null() {
            return;
        }
        // SAFETY: Sunbird passes `len` readable bytes that outlive the call.
        let bytes = unsafe { std::slice::from_raw_parts(arg, len) };
        let text = String::from_utf8_lossy(bytes);
        let text = text.trim().trim_matches('"');
        let Some(platform) = Platform::parse(text) else {
            let shown = text.chars().take(16).collect::<String>();
            note(1, &format!("set-platform: unknown platform {shown:?}"));
            return;
        };
        let previous = PLATFORM.swap(platform as u8, Ordering::AcqRel);
        let mut persisted = false;
        if let Some(api) = api() {
            store_platform(&api, platform);
            persisted = cached_platform(&api) == Some(platform);
        }
        note(2, &format!("set-platform: {}", platform.name()));
        // A live session keeps the platform it identified with; a fresh launch is the only
        // way to send a new IDENTIFY. Skipped when the cache could not hold the choice, so a
        // failed cache write can never make the client restart in a loop.
        if persisted && previous != platform as u8 {
            relaunch();
        }
    });
}

/// Restarts Discord through the Sunbird launcher so the next IDENTIFY carries the new platform.
fn relaunch() {
    use std::{
        os::windows::process::CommandExt as _,
        process::{Command, Stdio},
    };
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let script = format!(
        "Start-Sleep -Milliseconds 150; \
         Get-Process -Name 'Discord Phoenix Crash Handler' -ErrorAction SilentlyContinue | \
            Stop-Process -Force; \
         $p = Get-Process -Id {} -ErrorAction SilentlyContinue; \
         if ($p) {{ $p.Kill(); [void]$p.WaitForExit(1500) }}; \
         Start-Process (Join-Path $env:LOCALAPPDATA 'Sunbird\\sunbird.exe')",
        std::process::id()
    );
    let spawned = Command::new("powershell.exe")
        .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &script])
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    match spawned {
        Ok(_) => note(2, "platform changed: restarting Discord through Sunbird"),
        Err(err) => note(0, &format!("could not start the restart helper: {err}")),
    }
}

unsafe extern "C" fn start_send_detour(
    sret: *mut c_void,
    this: *mut c_void,
    item: *mut RawWsMessage,
) -> *mut c_void {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        if !item.is_null() {
            // SAFETY: `item` is the owned WsMessage passed indirectly to start_send.
            unsafe { rewrite_frame(&mut *item) };
        }
    }));
    let prev = PREV.load(Ordering::Acquire);
    if prev == 0 {
        return sret;
    }
    // SAFETY: `prev` is the vtable slot's previous value (Sunbird's detour or
    // Discord's own start_send), with this same signature.
    let forward: StartSendFn = unsafe { std::mem::transmute(prev) };
    unsafe { forward(sret, this, item) }
}

unsafe fn rewrite_frame(msg: &mut RawWsMessage) {
    if msg.tag != WS_MESSAGE_TEXT_TAG {
        return;
    }
    let seen = TEXT_FRAMES.fetch_add(1, Ordering::Relaxed) + 1;
    if seen == 1 {
        note(2, "detour active: first text frame seen");
    }
    if msg.payload.ptr.is_null()
        || msg.payload.len == 0
        || msg.payload.len > msg.payload.cap
        || msg.payload.len > MAX_FRAME_LEN
    {
        return;
    }
    let Some(platform) = Platform::from_u8(PLATFORM.load(Ordering::Acquire)) else {
        return;
    };
    let Some(spoof) = platform.spoof() else {
        return;
    };
    // SAFETY: checked above; the payload is a live host String.
    let bytes = unsafe { std::slice::from_raw_parts(msg.payload.ptr, msg.payload.len) };
    let Ok(text) = std::str::from_utf8(bytes) else {
        return;
    };
    let old_len = msg.payload.len;
    let cap = msg.payload.cap;
    match rewrite_identify(text.as_bytes(), &spoof) {
        Rewrite::NotIdentify => {},
        Rewrite::AlreadyMatches(before) => {
            let count = IDENTIFIES.fetch_add(1, Ordering::Relaxed) + 1;
            note(
                2,
                &format!(
                    "IDENTIFY #{count}: properties already match {} (os={}, browser={}, device={})",
                    platform.name(),
                    before.os,
                    before.browser,
                    before.device
                ),
            );
        },
        Rewrite::Patched { frame, before } => {
            // SAFETY: `msg.payload` is an owned host String.
            let replaced = unsafe { replace_payload(&mut msg.payload, &frame) };
            let count = IDENTIFIES.fetch_add(1, Ordering::Relaxed) + 1;
            match replaced {
                Some(how) => note(
                    2,
                    &format!(
                        "IDENTIFY #{count}: os {} -> {:?}, browser {} -> {:?}, device {} -> {:?} \
                         ({} -> {} bytes, {how}, old cap {cap})",
                        before.os, spoof.os, before.browser, spoof.browser, before.device,
                        spoof.device, old_len, frame.len()
                    ),
                ),
                None => note(
                    0,
                    &format!(
                        "IDENTIFY #{count}: could not replace payload (need {} bytes, cap {cap}); \
                         passing original",
                        frame.len()
                    ),
                ),
            }
        },
    }
}

unsafe fn replace_payload(vec: &mut RawVec, new_bytes: &[u8]) -> Option<&'static str> {
    if new_bytes.len() <= vec.cap && !vec.ptr.is_null() {
        // SAFETY: the host buffer has room for `new_bytes.len()` bytes.
        unsafe { std::ptr::copy_nonoverlapping(new_bytes.as_ptr(), vec.ptr, new_bytes.len()) };
        vec.len = new_bytes.len();
        return Some("in place");
    }
    let alloc = ALLOC.load(Ordering::Acquire);
    let dealloc = DEALLOC.load(Ordering::Acquire);
    if alloc == 0 || dealloc == 0 {
        return None;
    }
    // SAFETY: these are Discord's `__rust_alloc` and `__rust_dealloc`, located
    // by Sunbird's own HTTP transport locator.
    let alloc_fn: HostAllocFn = unsafe { std::mem::transmute(alloc) };
    let dealloc_fn: HostDeallocFn = unsafe { std::mem::transmute(dealloc) };
    let new_len = new_bytes.len();
    let new_ptr = unsafe { alloc_fn(new_len, 1) };
    if new_ptr.is_null() {
        return None;
    }
    // SAFETY: `new_ptr` is freshly allocated for `new_len` bytes.
    unsafe { std::ptr::copy_nonoverlapping(new_bytes.as_ptr(), new_ptr, new_len) };
    if vec.cap > 0 && !vec.ptr.is_null() {
        // SAFETY: the old buffer came from the same host allocator with align 1.
        unsafe { dealloc_fn(vec.ptr, vec.cap, 1) };
    }
    vec.cap = new_len;
    vec.ptr = new_ptr;
    vec.len = new_len;
    Some("reallocated with host allocator")
}

// ---------------------------------------------------------------------------
// IDENTIFY frame rewrite
// ---------------------------------------------------------------------------

struct Before {
    os:      String,
    browser: String,
    device:  String,
}

enum Rewrite {
    NotIdentify,
    AlreadyMatches(Before),
    Patched { frame: Vec<u8>, before: Before },
}

fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\n' | b'\r' | b'\t')
}

fn skip_ws(bytes: &[u8], at: &mut usize) {
    while bytes.get(*at).is_some_and(|&byte| is_space(byte)) {
        *at += 1;
    }
}

/// `at` is at `"`; returns the span including both quotes.
fn scan_string(bytes: &[u8], at: &mut usize) -> Option<(usize, usize)> {
    if bytes.get(*at) != Some(&b'"') {
        return None;
    }
    let start = *at;
    let mut index = start + 1;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'"' => {
                *at = index + 1;
                return Some((start, index + 1));
            },
            _ => index += 1,
        }
    }
    None
}

/// Advances past one JSON value.
fn skip_value(bytes: &[u8], at: &mut usize) -> Option<()> {
    skip_ws(bytes, at);
    match *bytes.get(*at)? {
        b'"' => {
            scan_string(bytes, at)?;
            Some(())
        },
        b'{' | b'[' => {
            let mut depth = 0usize;
            let mut in_string = false;
            let mut escaped = false;
            while *at < bytes.len() {
                let byte = bytes[*at];
                *at += 1;
                if in_string {
                    if escaped {
                        escaped = false;
                    } else if byte == b'\\' {
                        escaped = true;
                    } else if byte == b'"' {
                        in_string = false;
                    }
                } else {
                    match byte {
                        b'"' => in_string = true,
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => {
                            depth = depth.checked_sub(1)?;
                            if depth == 0 {
                                return Some(());
                            }
                        },
                        _ => {},
                    }
                }
            }
            None
        },
        _ => {
            let start = *at;
            while bytes
                .get(*at)
                .is_some_and(|&byte| !matches!(byte, b',' | b'}' | b']' | b' ' | b'\n' | b'\r' | b'\t'))
            {
                *at += 1;
            }
            (*at > start).then_some(())
        },
    }
}

fn push_json_string(out: &mut Vec<u8>, value: &str) {
    out.push(b'"');
    for byte in value.bytes() {
        match byte {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            0x00..=0x1f => {
                out.extend_from_slice(format!("\\u{byte:04x}").as_bytes());
            },
            _ => out.push(byte),
        }
    }
    out.push(b'"');
}

fn raw_token(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    let mut out = String::new();
    for ch in text.chars().take(48) {
        if ch.is_control() {
            out.push('?');
        } else {
            out.push(ch);
        }
    }
    out
}

fn rewrite_properties(
    frame: &[u8],
    start: usize,
    end: usize,
    spoof: Spoof,
) -> Option<(Vec<u8>, Before)> {
    let mut out = Vec::with_capacity(end - start + 24);
    out.push(b'{');
    let mut cursor = start + 1;
    let mut at = start + 1;
    let mut members = 0usize;
    let mut found = [false; 3];
    let mut before: [Option<String>; 3] = [None, None, None];
    let close;
    loop {
        skip_ws(frame, &mut at);
        if at >= end {
            return None;
        }
        if frame[at] == b'}' {
            close = at;
            break;
        }
        let (key_start, key_end) = scan_string(frame, &mut at)?;
        let key = &frame[key_start + 1..key_end - 1];
        skip_ws(frame, &mut at);
        if frame.get(at) != Some(&b':') {
            return None;
        }
        at += 1;
        skip_ws(frame, &mut at);
        let value_start = at;
        skip_value(frame, &mut at)?;
        let value_end = at;
        if value_end > end {
            return None;
        }
        if let Some(target) = (0..3).find(|&index| PROP_KEYS[index].as_bytes() == key) {
            if before[target].is_none() {
                before[target] = Some(raw_token(&frame[value_start..value_end]));
            }
            found[target] = true;
            out.extend_from_slice(&frame[cursor..value_start]);
            push_json_string(&mut out, spoof.value(target));
            cursor = value_end;
        }
        members += 1;
        skip_ws(frame, &mut at);
        match frame.get(at) {
            Some(b',') => at += 1,
            Some(b'}') => {
                close = at;
                break;
            },
            _ => return None,
        }
    }
    if close < cursor || close + 1 != end {
        return None;
    }
    out.extend_from_slice(&frame[cursor..close]);
    let mut added = false;
    for target in 0..3 {
        if !found[target] {
            if members > 0 || added {
                out.push(b',');
            }
            push_json_string(&mut out, PROP_KEYS[target]);
            out.push(b':');
            push_json_string(&mut out, spoof.value(target));
            added = true;
        }
    }
    out.push(b'}');
    let before = Before {
        os:      before[0].take().unwrap_or_else(|| "<missing>".to_owned()),
        browser: before[1].take().unwrap_or_else(|| "<missing>".to_owned()),
        device:  before[2].take().unwrap_or_else(|| "<missing>".to_owned()),
    };
    Some((out, before))
}

fn rewrite_identify(frame: &[u8], spoof: &Spoof) -> Rewrite {
    match plan_rewrite(frame, *spoof) {
        Some(rewrite) => rewrite,
        None => Rewrite::NotIdentify,
    }
}

fn plan_rewrite(frame: &[u8], spoof: Spoof) -> Option<Rewrite> {
    let mut at = 0usize;
    skip_ws(frame, &mut at);
    if frame.get(at) != Some(&b'{') {
        return None;
    }
    at += 1;
    let mut op = None::<(usize, usize)>;
    let mut data = None::<(usize, usize)>;
    loop {
        skip_ws(frame, &mut at);
        if frame.get(at) == Some(&b'}') {
            break;
        }
        let (key_start, key_end) = scan_string(frame, &mut at)?;
        let key = &frame[key_start + 1..key_end - 1];
        skip_ws(frame, &mut at);
        if frame.get(at) != Some(&b':') {
            return None;
        }
        at += 1;
        skip_ws(frame, &mut at);
        let value_start = at;
        skip_value(frame, &mut at)?;
        let value_end = at;
        match key {
            b"op" if op.is_none() => op = Some((value_start, value_end)),
            b"d" if data.is_none() => data = Some((value_start, value_end)),
            _ => {},
        }
        skip_ws(frame, &mut at);
        match frame.get(at) {
            Some(b',') => at += 1,
            Some(b'}') => break,
            _ => return None,
        }
    }
    let (op_start, op_end) = op?;
    if &frame[op_start..op_end] != b"2" {
        return None;
    }
    let (data_start, data_end) = data?;
    if frame.get(data_start) != Some(&b'{') || frame.get(data_end.checked_sub(1)?) != Some(&b'}')
    {
        return None;
    }

    let mut inner = data_start + 1;
    let mut properties = None::<(usize, usize)>;
    loop {
        skip_ws(frame, &mut inner);
        if inner >= data_end || frame[inner] == b'}' {
            break;
        }
        let (key_start, key_end) = scan_string(frame, &mut inner)?;
        let key = &frame[key_start + 1..key_end - 1];
        skip_ws(frame, &mut inner);
        if frame.get(inner) != Some(&b':') {
            return None;
        }
        inner += 1;
        skip_ws(frame, &mut inner);
        let value_start = inner;
        skip_value(frame, &mut inner)?;
        let value_end = inner;
        if key == b"properties" {
            properties = Some((value_start, value_end));
            break;
        }
        skip_ws(frame, &mut inner);
        match frame.get(inner) {
            Some(b',') => inner += 1,
            Some(b'}') => break,
            _ => return None,
        }
    }
    let (start, end) = properties?;
    if frame.get(start) != Some(&b'{')
        || end <= start + 1
        || frame.get(end.checked_sub(1)?) != Some(&b'}')
    {
        return None;
    }
    let (new_properties, before) = rewrite_properties(frame, start, end, spoof)?;
    if new_properties.as_slice() == &frame[start..end] {
        return Some(Rewrite::AlreadyMatches(before));
    }
    let mut out = Vec::with_capacity(frame.len() + new_properties.len() - (end - start));
    out.extend_from_slice(&frame[..start]);
    out.extend_from_slice(&new_properties);
    out.extend_from_slice(&frame[end..]);
    Some(Rewrite::Patched {
        frame: out,
        before,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    const IDENTIFY: &str = concat!(
        r#"{"op":2,"d":{"token":"secret-token","capabilities":30717,"#,
        r#""properties":{"os":"Windows","browser":"Discord Client","device":"","#,
        r#""system_locale":"en-US"},"presence":{"status":"online"},"compress":false,"#,
        r#""client_state":{"guild_versions":{}}}}"#
    );

    fn parse(frame: &str) -> Value {
        serde_json::from_str(frame).expect("rewritten frame is valid JSON")
    }

    fn patched(frame: &str, platform: Platform) -> (String, Before) {
        match rewrite_identify(frame.as_bytes(), &platform.spoof().unwrap()) {
            Rewrite::Patched { frame, before } => (String::from_utf8(frame).unwrap(), before),
            Rewrite::AlreadyMatches(_) => panic!("expected a patch"),
            Rewrite::NotIdentify => panic!("expected an IDENTIFY frame"),
        }
    }

    #[test]
    fn rewrites_mobile_in_identify_and_keeps_everything_else() {
        let (out, before) = patched(IDENTIFY, Platform::Mobile);
        let value = parse(&out);
        assert_eq!(value["op"], 2);
        assert_eq!(value["d"]["token"], "secret-token");
        assert_eq!(value["d"]["capabilities"], 30717);
        assert_eq!(value["d"]["properties"]["system_locale"], "en-US");
        assert_eq!(value["d"]["properties"]["os"], "Android");
        assert_eq!(value["d"]["properties"]["browser"], "Discord Android");
        assert_eq!(value["d"]["properties"]["device"], "Discord Android");
        assert_eq!(before.os, r#""Windows""#);
        assert_eq!(before.browser, r#""Discord Client""#);
        assert_eq!(before.device, r#""""#);
    }

    #[test]
    fn every_platform_matches_platformspoof() {
        let table = [
            (
                Platform::Desktop,
                ("Windows", "Discord Client", ""),
            ),
            (Platform::Web, ("Linux", "Chrome", "")),
            (
                Platform::Mobile,
                ("Android", "Discord Android", "Discord Android"),
            ),
            (Platform::Meta, ("Android", "Discord VR", "Meta Quest")),
            (
                Platform::Console,
                ("Playstation", "Discord Embedded", "PlayStation"),
            ),
        ];
        let base = r#"{"op":2,"d":{"properties":{"os":"Linux","browser":"Firefox","device":"PC"}}}"#;
        for (platform, (os, browser, device)) in table {
            let (out, _) = patched(base, platform);
            let value = parse(&out);
            assert_eq!(value["d"]["properties"]["os"], os);
            assert_eq!(value["d"]["properties"]["browser"], browser);
            assert_eq!(value["d"]["properties"]["device"], device);
        }
    }

    #[test]
    fn desktop_on_a_windows_client_is_already_matching() {
        match rewrite_identify(IDENTIFY.as_bytes(), &Platform::Desktop.spoof().unwrap()) {
            Rewrite::AlreadyMatches(before) => {
                assert_eq!(before.os, r#""Windows""#);
                assert_eq!(before.browser, r#""Discord Client""#);
                assert_eq!(before.device, r#""""#);
            },
            _ => panic!("expected already-matching IDENTIFY"),
        }
    }

    #[test]
    fn adds_missing_properties_members() {
        for frame in [
            r#"{"op":2,"d":{"properties":{}}}"#,
            r#"{"op":2,"d":{"properties":{ }}}"#,
        ] {
            let (out, before) = patched(frame, Platform::Mobile);
            let value = parse(&out);
            assert_eq!(value["d"]["properties"]["os"], "Android");
            assert_eq!(value["d"]["properties"]["browser"], "Discord Android");
            assert_eq!(value["d"]["properties"]["device"], "Discord Android");
            assert_eq!(before.os, "<missing>");
            assert_eq!(before.browser, "<missing>");
            assert_eq!(before.device, "<missing>");
        }

        let (out, before) = patched(
            r#"{"op":2,"d":{"properties":{"os":"Windows"}}}"#,
            Platform::Web,
        );
        let value = parse(&out);
        assert_eq!(value["d"]["properties"]["os"], "Linux");
        assert_eq!(value["d"]["properties"]["browser"], "Chrome");
        assert_eq!(value["d"]["properties"]["device"], "");
        assert_eq!(before.os, r#""Windows""#);
        assert_eq!(before.browser, "<missing>");
    }

    #[test]
    fn ignores_other_ops_and_non_json() {
        for frame in [
            r#"{"op":1,"d":{"properties":{"os":"Windows"}}}"#,
            r#"{"op":3,"d":{"properties":{"os":"Windows"}}}"#,
            r#"{"op":2.0,"d":{"properties":{"os":"Windows"}}}"#,
            r#"{"op":2,"d":{"properties":null}}"#,
            r#"{"op":2,"d":{}}"#,
            r#"{"op":1,"d":null}"#,
            "not json at all",
            "",
        ] {
            assert!(
                matches!(
                    rewrite_identify(frame.as_bytes(), &Platform::Mobile.spoof().unwrap()),
                    Rewrite::NotIdentify
                ),
                "unexpected rewrite for {frame:?}"
            );
        }
    }

    #[test]
    fn handles_op_after_d_and_whitespace() {
        let (out, _) = patched(
            " { \"d\" : { \"properties\" : { \"os\" : \"X\" } } , \"op\" : 2 } ",
            Platform::Console,
        );
        let value = parse(&out);
        assert_eq!(value["d"]["properties"]["os"], "Playstation");
        assert_eq!(value["d"]["properties"]["browser"], "Discord Embedded");
        assert_eq!(value["d"]["properties"]["device"], "PlayStation");
    }

    #[test]
    fn only_top_level_d_properties_are_rewritten() {
        let frame = concat!(
            r#"{"op":2,"d":{"client_state":{"properties":{"os":"Decoy"}},"#,
            r#""properties":{"os":"Windows","browser":"Chrome","device":"x"}}}"#
        );
        let (out, _) = patched(frame, Platform::Meta);
        let value = parse(&out);
        assert_eq!(value["d"]["client_state"]["properties"]["os"], "Decoy");
        assert_eq!(value["d"]["properties"]["os"], "Android");
        assert_eq!(value["d"]["properties"]["browser"], "Discord VR");
        assert_eq!(value["d"]["properties"]["device"], "Meta Quest");

        let decoy = r#"{"op":2,"d":{"client_state":{"properties":{"os":"Decoy"}}}}"#;
        assert!(matches!(
            rewrite_identify(decoy.as_bytes(), &Platform::Meta.spoof().unwrap()),
            Rewrite::NotIdentify
        ));
    }

    #[test]
    fn replaces_escaped_and_non_string_values_cleanly() {
        let frame = r#"{"op":2,"d":{"properties":{"os":"Win\"dows}","browser":"a,b","device":null}}}"#;
        let (out, _) = patched(frame, Platform::Mobile);
        let value = parse(&out);
        assert_eq!(value["d"]["properties"]["os"], "Android");
        assert_eq!(value["d"]["properties"]["browser"], "Discord Android");
        assert_eq!(value["d"]["properties"]["device"], "Discord Android");
    }

    #[test]
    fn preserves_extra_properties_and_duplicate_keys_are_all_replaced() {
        let frame = r#"{"op":2,"d":{"properties":{"extra":1,"os":"A","nested":{"x":[1,2,"},"]},"os":"B","browser":"C","device":"D"}}}"#;
        let (out, _) = patched(frame, Platform::Desktop);
        let value = parse(&out);
        assert_eq!(value["d"]["properties"]["extra"], 1);
        assert_eq!(value["d"]["properties"]["nested"]["x"][2], "},");
        assert_eq!(value["d"]["properties"]["os"], "Windows");
        assert_eq!(value["d"]["properties"]["browser"], "Discord Client");
        assert_eq!(value["d"]["properties"]["device"], "");
        assert_eq!(out.matches(r#""os":"Android""#).count(), 0);
    }
}

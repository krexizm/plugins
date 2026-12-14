# PlatformSpoof port — state & continuation

Goal: 1:1 port of https://github.com/k1ng0p/PlatformSpoof (IDENTIFY op 2 properties spoof:
`os` / `browser` / `device`, auto re-connect on change) to Sunbird.

## Hard constraint (verified, not guessed)

- `wit/gateway.wit` (`gateway-send`): "Identify (2) and Resume (6) carry the session's
  credentials and are never hooked." `crates/runtime/src/gateway.rs`: `BLOCKED_SEND_OPS = [2, 6]`.
  JS hooks: `crates/runtime/src/js/hooks.rs:400`. Installed host `Sunbird/phoenix.dll` 0.8.1
  contains the same message -> not a wasm/JS-reachable hook.
- No WIT API to reconnect/close the gateway socket.
- No `spoof` / platform tweak in SDK `Tweak` list or `phoenix.dll` strings.
- `native` interface IS in installed phoenix.dll (`sunbird_native_init`, `sunbird:plugin/native`,
  `native_unload`).

=> only a native DLL (Sunbird `native` grant) can rewrite IDENTIFY.

## Native API (crates/runtime/src/native.rs, sunbird @ f5d3c13)

`sunbird_native_init(api: *const Api) -> i32`; entry exported by the DLL.
`#[repr(C)] struct Api` field order (offset order matters):
```
version: u32, context: usize,
log(context, level, text, len),
hook(context, target, detour, original: *mut *mut c_void) -> i32,
unhook(context, target) -> i32,
query(context, what, len, reply: Reply, slot),
observe_draw(context, Option<DrawCallback>) -> i32,
redraw(context),
index(context) -> *const c_void,   // `phoenix_sigs::index::Parts`, valid for process life
cached(context, name, len, reply, slot) -> i32,
cache(context, name, len, value, value_len) -> i32,
keep_frames(context, on) -> i32,
present_again(context, pace_with_display),
backdrop(context, drawing, reason, len) -> i32,
```
`Reply = unsafe extern "C" fn(slot, bytes, len)`.
Load: wasm calls `native::load(url, sha256)` — **https:// only** (`native.rs:1236`),
sha256 verified, needs `native` grant + user consent dialog; optional `sunbird_native_unload`.
`wit/native.wit`: `load: async func(url, sha256) -> result<u32, string>`,
`call: func(library, name, arg: list<u8>) -> result<option<list<u8>>, string>`.

## Hook target: SocketSink::start_send (phoenix-sigs already locates it)

Sunbird's own `crates/runtime-desktop/src/gateway_send.rs`:
- `phoenix_sigs::locate::gateway::send(ix) -> Found<GatewaySend>` with
  `start_send_slots: Vec<usize>`, `start_send_fn: usize`, `ok_tag: u64`.
- It swaps every `.rdata` vtable slot to its detour (`image.swap_words`), passing
  `type StartSendFn = unsafe extern "C" fn(sret: *mut c_void, this: *mut c_void, item: *mut RawWsMessage) -> *mut c_void`,
  `#[repr(C)] struct RawWsMessage { tag: u64, payload: RawVec { ptr, cap, len } }`,
  `WS_MESSAGE_TEXT_TAG = 2`. (`raw name?` — `phoenix_sigs::locate::gateway::WS_MESSAGE_TEXT_TAG`).
- Our DLL can either chain to the current slot value (Sunbird's detour, then original) or
  overwrite the slot and call `start_send_fn` directly. Window: only text frames tagged 2.
- `Api::hook` cannot double-hook start_send; swap vtable words directly instead
  (VirtualProtect the slot page, write pointer).

## Reconnect

Not solved yet. PlatformSpoof forces re-identify (`ws.close(1000)` + reconnect). No locator
for socket close. Fallback: spoof applies at next gateway connect (client restart / reload);
needs decision.

## Allocator for longer payload

Rewritten JSON can be longer than `payload.cap` (RawVec capacity). Host allocator:
`phoenix_sigs::locate::http::host_allocator(ix, alloc_or_oom) -> Found<(usize, usize)>`,
`alloc_or_oom` from gpui locator (`locate::gpui`). In-place write works only if
`new_len <= cap && ptr != null`.

## phoenix-sigs API bits

- `phoenix_sigs::index::Parts` (in `crates/sigs/src/index/mod.rs`): `version, base, functions,
  functions_len, calls, calls_len, addrs, addrs_len` (+ more fields after, read file).
- `Index::from_parts(image: &Image, isa: Isa, parts: &'static Parts) -> Found<Self>` (line 543).
- `Index::new(image: &Image, isa: Isa)`.
- `Found<T> = Result<T, String>` essentially (see `fn one` in sigs/src/lib.rs).
- Image: `phoenix_hook::image::Image` loaded from the main module (see runtime-desktop
  `located.rs` `LazyIndex` for how it's built).
- Crate: `phoenix-sigs` in `github.com/sunbird-tools/sunbird` `crates/sigs`.

## Build environment (this machine)

- Rust stable 1.100 (no rustup) at `C:\Program Files\Rust stable MSVC 1.100\bin`.
- Native DLL build VERIFIED: `cargo build --release --target x86_64-pc-windows-msvc` for a
  trivial `cdylib` links and emits `ndlltest.dll` (linker resolves without extra flags;
  `link.exe` is not on PATH but cargo finds it).
- wasm builds: sysroot `C:\Users\Krexizm\AppData\Local\Temp\opencode\sysroot`,
  wasm-tools `C:\Users\Krexizm\AppData\Local\Temp\opencode\wasm-tools\wasm-tools-1.264.0-x86_64-windows\wasm-tools.exe`,
  SDK git rev `ad03d8db1b5c075e0254d4c4a801d752c4f7d028`.
- Sunbird plugins dir: `C:\Users\Krexizm\AppData\Local\DiscordPhoenix\sunbird\plugins`
  (cache `...\cache\wasm\<hash>\<sha256>.cwasm`; storage `...\storage\<name>.json`).
- Restart Discord via `C:\Users\Krexizm\AppData\Local\Sunbird\sunbird.exe` (direct exe = no phoenix.dll).
- Hosting: DLL must be at an https URL (GitHub raw/release asset on `krexizm/plugins` fork works);
  sha256 is the lower-case file hash.
- phoenix.dll build 356207, Sunbird 0.8.1, Discord Phoenix client `DiscordDevelopment.exe` 480.7 MB.

## Planned pieces

1. `native/` Rust cdylib `sunbird_native_init`:
   - get exe image + `index(context)` Parts -> `Index` -> `gateway::send` -> slots + fn.
   - swap slots to detour; detour rewrites the `"properties":{...}` object of op-2 frames
     (`os`/`browser`/`device` per selected platform; see table below), reallocs via host
     allocator if needed, forwards to previous slot.
   - export control function for `phoenix.native.call`: `set-platform`, `get-platform`.
   - settings persisted in native cache (`api.cache`/`api.cached`) or in wasm plugin and
     pushed by `native.call`.
2. `plugins/platform-spoof.wasm` (Rust, `grants: [native]`): settings select
   `off|desktop|web|mobile|meta|console` (default mobile), on init/change calls `native.call`.
3. Install + restart + consent dialog + verify with a second account? (platform visible to others).

## Spoof table (from PlatformSpoof index.tsx)

| option | os | browser | device |
|---|---|---|---|
| desktop | Windows | Discord Client | "" |
| web | Linux | Chrome | "" |
| mobile | Android | Discord Android | Discord Android |
| meta | Android | Discord VR | Meta Quest |
| console | Playstation | Discord Embedded | PlayStation |

---

# Final state (implemented and live-verified)

## Files

- `native/` — `platform-spoof-native` Rust cdylib (edition 2024, deps on
  `phoenix-hook` + `phoenix-sigs` at sunbird rev
  `f5d3c13b336d0e002cf5079dc3b22d51c22dd738`). Exports `sunbird_native_init`,
  `sunbird_native_early`, `sunbird_native_unload`, `set-platform`.
  `native/sunhook-sys-stub/` patches `sunhook-sys` to a build-only stub
  (shadowhook submodule/clang-cl not needed; this DLL never calls inline hooks).
- `dist/platform-spoof.wasm` — wasm component, author `krexizm`, size 43027,
  SHA-256 `a2ecbd6fd05784542b470c4a5b0a22eca7023368fac630a9248d7252208781cd`.
- `plugin/` — wasm crate (`grants: [native]`, settings select, default mobile),
  built with Sunbird SDK rev `ad03d8db1b5c075e0254d4c4a801d752c4f7d028`.
- `README.md` — build / install / verify / limits / rollback.
- Unit tests in `native/src/lib.rs`: 9 pass (`cargo test --release`).

## Hosted DLL

- URL: `https://raw.githubusercontent.com/krexizm/plugins/platform-spoof-assets/platform-spoof.dll`
  (orphan branch `platform-spoof-assets`, commit `ab3bfca`, only the DLL).
- SHA-256: `ead3833ee4fdc04c7499d4d31fad70e4e32d40a81ea53d79c25b265d115878a2`
- Size: 621056 bytes.

## What the native DLL does differently from the original plan

- Sunbird's own `gateway_send::install` has already swapped the SocketSink
  vtable slot when plugins load, so `gateway::send(ix)` misses (`SocketSink
  vtable matched 0 times`). Implemented a fallback locator: find the vtable via
  the `gateway connect adopted the early socket` anchor's loaders, accept a
  `dyn Sink` vtable whose four other methods are Discord functions and whose
  `start_send` word is nonzero (it points into phoenix.dll), then find other
  slots by `pointers_to(prev)`. It chains to the previous slot value (Sunbird's
  detour; observed `0x7ff93f33d100`), which then calls Discord's original.
- `host_allocator` via `http::http_transport` is unavailable at plugin load
  because Sunbird already hooked HTTP `send` (`SendFuture vtable not found`),
  so `alloc=0x0`. In-place rewrite succeeds because the live IDENTIFY is 2315
  bytes with cap 4628 (spoofed mobile frame 2343 bytes). If a frame ever needs
  more than its capacity, the detour logs and passes the original unchanged.
- `sunbird_native_early` is exported and runs on later starts from Sunbird's
  loader before Discord's entry point, using Sunbird's native cache for the
  platform and locator results; the later `sunbird_native_init` is idempotent
  (`init again: hooks already installed`). This makes the hook active before
  the first IDENTIFY.
- Platform cache uses `api.cache`/`api.cached` under key `platform`; locators
  cached under key `locate`; `unload` restores swapped slots.

## Live verification (2026-12-14, installed Sunbird 0.8.1)

- Plugin installed at
  `C:\Users\Krexizm\AppData\Local\DiscordPhoenix\sunbird\plugins\platform-spoof.wasm`.
- Consent accepted by user; `native.json` has plugin `platform-spoof` with DLL
  hash in `libraries` and `running`.
- DLL downloaded to `sunbird\native\ead3833...dll` (621056 bytes, hash matched).
- `.cwasm` compiled at
  `sunbird\cache\wasm\cb1...ea37b\<plugin-sha256>.cwasm` (216800 bytes) for
  current plugin sha `a2ecbd6f...`.
- Log `sunbird\storage\platform-spoof.log` proves early init + rewrite:
  - `init: api v1 context=0 platform=mobile`
  - `hooks installed: 1 slot(s) [0x7ff79126fb38], chaining to 0x7ff93f33d100`
  - `init again: hooks already installed, platform=mobile`
  - `set-platform: mobile`
  - `detour active: first text frame seen`
  - `IDENTIFY #1: os "Windows" -> "Android", browser "Discord Client" -> "Discord Android", device <missing> -> "Discord Android" (2315 -> 2343 bytes, in place, old cap 4628)`
- Discord's own `logs\discord-desktop.log` after the restart shows
  `gateway_hello` at 607 ms, `Identifying` at 30.999s, `READY` at 33.380s and
  `Connected`, so the rewritten IDENTIFY was accepted by Discord. Direct
  second-account visual confirmation of the platform icon remains for the user.

## Author metadata

- Plugin manifest/settings About author is `krexizm` (`author: "krexizm"`);
  built component contains `"author":"krexizm"` and no `k1ng0p` string. Credit
  to original PlatformSpoof is in the plugin source doc comment and README.

## Known limits

- No automatic reconnect/re-identify on setting change (no Sunbird socket
  close locator); applies on next IDENTIFY (restart Discord or next reconnect).
- Discord/Sunbird updates can break the vtable/locator matches; failure is
  logged and the frame is forwarded untouched.
- No host allocator available on this build; in-place works for this IDENTIFY
  frame size.

## Changing the platform (0.1.1)
- The DLL relaunches Discord through the Sunbird launcher when set-platform differs from the value seeded at start (cached_platform), so the next IDENTIFY carries the new platform. Skipped when the cache readback fails, so a broken cache cannot cause a restart loop.
- Helper is powershell.exe -NoProfile -WindowStyle Hidden -Command ... with CREATE_NO_WINDOW only — DETACHED_PROCESS made PowerShell exit without running the script.
- Verified 14:13:52: set-platform meta -> restart -> new process init platform=meta -> IDENTIFY #1: os Windows->Android, browser Discord Client->Discord VR, device ->Meta Quest.


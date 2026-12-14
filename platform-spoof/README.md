# PlatformSpoof for Sunbird

Spoofs the Discord platform icons others see by rewriting the gateway IDENTIFY
(op 2) `properties.os` / `properties.browser` / `properties.device` fields.

Port of [k1ng0p/PlatformSpoof](https://github.com/k1ng0p/PlatformSpoof) to
Sunbird. Plugin author: `krexizm`. Windows x86-64, Sunbird 0.8.1.

| Setting | `os` | `browser` | `device` |
|---|---|---|---|
| Off `off` | unchanged | unchanged | unchanged |
| Desktop (Windows) `desktop` | Windows | Discord Client | `""` |
| Web / Browser (Chrome) `web` | Linux | Chrome | `""` |
| Mobile (Discord Android) `mobile` (default) | Android | Discord Android | Discord Android |
| Meta Quest / VR `meta` | Android | Discord VR | Meta Quest |
| Console `console` | Playstation | Discord Embedded | PlayStation |

## How it works

Sunbird blocks gateway-send hooks for op 2 (IDENTIFY) and op 6 (RESUME) for
wasm/JS plugins, so the rewrite runs in a native DLL loaded through
`sunbird:plugin/native`:

- `native/` — Rust `cdylib` exporting `sunbird_native_init`,
  `sunbird_native_early`, `sunbird_native_unload` and `set-platform`.
  On start it finds `SocketSink::start_send` (the same vtable slot Sunbird's own
  `gateway.onSend` hook swaps), records the slot's current target (Sunbird's
  detour) and swaps in its own detour with `VirtualProtect`. The detour parses
  only enough JSON to find top-level `"op":2` → `d.properties`, replaces the
  three fields while keeping every other byte of the frame, then forwards to
  the previous target. If the new frame fits the existing host `String`
  capacity it is written in place; if it needs to grow it uses Discord's host
  allocator when located, otherwise the original frame is passed through.
- `sunbird_native_early` runs from Sunbird's loader before Discord's entry point
  on later starts, so the hook is installed before the first IDENTIFY goes out.
  The chosen platform is also cached with Sunbird's per-library native cache,
  so it applies before the wasm plugin calls `set-platform`.
- `plugin/` — Rust wasm component (`grants: [native]`, settings select,
  `author = "krexizm"`) that loads the hosted DLL, pushes the saved setting via
  `phoenix.native.call(library, "set-platform", ...)`, and pushes changes again
  in `setting_changed`.
- The native DLL writes a diagnostic log to
  `%LOCALAPPDATA%\DiscordPhoenix\sunbird\storage\platform-spoof.log`. It logs
  init, locator results, installed slots, and for each IDENTIFY only the three
  properties before/after and lengths — never the token or other payload data.

## Hosted native library

- URL: `https://raw.githubusercontent.com/krexizm/plugins/platform-spoof-assets/platform-spoof.dll`
- SHA-256: `ead3833ee4fdc04c7499d4d31fad70e4e32d40a81ea53d79c25b265d115878a2`
- Size: 621056 bytes (branch `platform-spoof-assets` of `krexizm/plugins`)

These values are pinned in `plugin/src/lib.rs` (`DLL_URL`, `DLL_SHA256`). After
changing the DLL, commit the new file to that branch, update both constants,
and rebuild/reinstall the wasm plugin.

## Build

Prerequisites: Rust 1.100 stable MSVC at
`C:\Program Files\Rust stable MSVC 1.100\bin`, `wasm32-unknown-unknown` std
(sysroot at `C:\Users\Krexizm\AppData\Local\Temp\opencode\sysroot` on this
machine), and `wasm-tools` 1.264.0.

Native DLL:

```powershell
$env:PATH="C:\Program Files\Rust stable MSVC 1.100\bin;$env:PATH"
cd native
cargo test --release
cargo build --release --target x86_64-pc-windows-msvc
# target\x86_64-pc-windows-msvc\release\platform_spoof_native.dll
```

`native/sunhook-sys-stub/` patches `sunhook-sys` (pulled in by `phoenix-hook`)
to a build-only stub. This DLL never calls inline hooks; it only uses
`Image::loaded` and `swap_words`. The stub avoids needing the shadowhook git
submodule and `clang-cl` on Windows; any accidental inline-hook call fails
closed.

Wasm plugin (component):

```powershell
$env:PATH="C:\Program Files\Rust stable MSVC 1.100\bin;$env:PATH"
cd plugin
cargo build --release --target wasm32-unknown-unknown --config "build.rustflags=['--sysroot=C:\Users\Krexizm\AppData\Local\Temp\opencode\sysroot']"
& "C:\Users\Krexizm\AppData\Local\Temp\opencode\wasm-tools\wasm-tools-1.264.0-x86_64-windows\wasm-tools.exe" component new target\wasm32-unknown-unknown\release\platform_spoof.wasm -o ..\dist\platform-spoof.wasm
& "C:\Users\Krexizm\AppData\Local\Temp\opencode\wasm-tools\wasm-tools-1.264.0-x86_64-windows\wasm-tools.exe" validate --features component-model ..\dist\platform-spoof.wasm
```

On a machine with the wasm target in the normal sysroot, drop the
`--config "build.rustflags=[...]"` flag.

Current built component: `dist/platform-spoof.wasm`, size 43027 bytes,
SHA-256 `a2ecbd6fd05784542b470c4a5b0a22eca7023368fac630a9248d7252208781cd`.

## Install

1. Copy `dist\platform-spoof.wasm` to
   `C:\Users\Krexizm\AppData\Local\DiscordPhoenix\sunbird\plugins\platform-spoof.wasm`.
2. Restart Discord through `C:\Users\Krexizm\AppData\Local\Sunbird\sunbird.exe`
   (kill `DiscordDevelopment` and `Discord Phoenix Crash Handler`, wait ~4 s,
   start `sunbird.exe`; do not start `DiscordDevelopment.exe` directly).
3. First install: click **Allow Native Code** in the consent dialog. Sunbird
   reloads the plugin, downloads the DLL into `sunbird\native\<sha256>.dll`,
   verifies its hash and records consent plus the running hash in
   `sunbird\native.json`. If the first IDENTIFY already went out before the
   hook was installed, restart once more (or wait for a reconnect); later
   starts hook early via `sunbird_native_early`.
4. In Sunbird's plugins settings, set **Platform to spoof as**.

The runtime compiles the wasm to
`sunbird\cache\wasm\<engine-hash>\<plugin-sha256>.cwasm`; the filename is the
SHA-256 of the installed `platform-spoof.wasm`.

## Verify

- Log: `C:\Users\Krexizm\AppData\Local\DiscordPhoenix\sunbird\storage\platform-spoof.log`
  should contain `hooks installed: 1 slot(s) ...` and
  `IDENTIFY #1: os ... -> "Android", browser ... -> "Discord Android", device ... -> "Discord Android"`.
- `sunbird\native\ead3833...dll` exists; `sunbird\native.json` lists the hash
  under `platform-spoof` `libraries` and `running`.
- For the UI result, check your own profile/platform icon from a second account
  or phone: the server stores the submitted IDENTIFY properties.

## Limits

- Changing the setting updates the DLL state immediately, but the new platform
  is sent on the next gateway IDENTIFY. PlatformSpoof's automatic reconnect
  (`ws.close(1000)` + re-identify) is not implemented: Sunbird exposes no
  reconnect/close hook, so restart Discord or wait for Discord's next gateway
  reconnect.
- The hook depends on Sunbird 0.8.1 / this Discord build's `SocketSink` vtable
  and `phoenix-sigs` locators. A Discord or Sunbird update can change them; the
  log then shows `locate failed` / `gateway::send missed` and the frame is left
  untouched rather than crashing.
- Sunbird's own HTTP hook makes `http::http_transport` unavailable to this
  library, so the host allocator is currently not located (`alloc=0x0`).
  Rewrites work in place because this build's IDENTIFY frame has spare
  capacity (2315 bytes, cap 4628, spoofed 2343). If a future frame needs more
  bytes than its capacity, the DLL logs the failure and passes the original
  frame unchanged.

## Rollback

1. Delete `C:\Users\Krexizm\AppData\Local\DiscordPhoenix\sunbird\plugins\platform-spoof.wasm`.
2. Optional cleanup: delete
   `sunbird\storage\platform-spoof.log`, `sunbird\native\ead3833...dll`,
   its `native-locators.json` entry and the `platform-spoof` entry in
   `native.json` / `plugins.json`, and cached `.cwasm` files for the plugin.
3. Restart Discord via `sunbird.exe`. Without the plugin loaded, no native
   library is loaded and the gateway send vtable is untouched.

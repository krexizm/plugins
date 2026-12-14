# Who's Watching — Sunbird plugin

Port of Equicord's `whosWatching` plugin to Sunbird's wasm plugin API.

While you are live (Go Live / screenshare), it shows who is watching your stream:

- **Beside your name** (member list and message headers): an eye icon and spectator count, e.g. `👁 2`.
- **User panel above the account row**: `Spectators (n)` with the first spectator's avatar and a **View all** button.
- **Who's Watching page** (View all, or right-click a message while live → **Who's Watching**): a wrapped facepile of 64px round spectator PFPs (no names), like Equicord's avatar summary.
- Everything updates live as viewers join or leave.

## Where the data comes from

- **Spectator ids**: gateway `STREAM_CREATE`, `STREAM_UPDATE` (payload `stream_key` + `viewer_ids`, sent when someone watches/unwatches) and `STREAM_DELETE`. Only streams whose `stream_key` ends in your user id are tracked.
- **Live fallback**: `VOICE_STATE_UPDATE` / `READY_SUPPLEMENTAL` `self_stream` and `channel_id`, so the panel still appears if the plugin loads mid-stream.
- **User info**: Phoenix's own cache (`cache.sqlite` via `stores.sql`): `users`, `members` (guild nickname, joined date, roles), `guilds` (names, icons, roles, shared servers).

## Differences from Equicord `whosWatching`

Sunbird's wasm UI has no slot in the screenshare / voice panel, no hover tooltip on the screenshare icon, and no way to put clickable images in name decorations. So:

- No tooltip on the screenshare icon; the panel sits above the account row at the foot of the channel list instead.
- Name decoration is the eye glyph plus count (text/glyph only — no avatars).
- Sunbird's page API draws images as passive elements and its buttons cannot take a custom image, so the PFPs on the Who's Watching page are display-only; clicking a PFP to open a profile is not possible in wasm.
- The user panel API holds one image only, so the panel shows the first spectator's PFP; all PFPs are on the Who's Watching page.

## Permissions

`gateway` — subscribe to the stream and voice-state events and read gateway payloads, plus read-only SQL over Phoenix's cache.

## Build

```powershell
cargo build --release --target wasm32-unknown-unknown --config "build.rustflags=['--sysroot=C:\Users\Krexizm\AppData\Local\Temp\opencode\sysroot']"
wasm-tools component new target\wasm32-unknown-unknown\release\whos_watching.wasm -o dist\whos-watching.wasm
wasm-tools validate --features component-model dist\whos-watching.wasm
```

Pure helper self-check:

```powershell
rustc tools\selfcheck.rs -o $env:TEMP\whos-watching-selfcheck.exe; & $env:TEMP\whos-watching-selfcheck.exe
```

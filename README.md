# Who's Watching — Sunbird plugin

Port of Equicord's `whosWatching` plugin to Sunbird's wasm plugin API.

While you are live (Go Live / screenshare), it shows who is watching your stream:

- **Beside your name** (member list and message headers): an eye icon and spectator count, e.g. `👁 2`.
- **User panel above the account row**: first spectator's avatar, `Spectators (n)` (or `Who's Watching` when nobody is watching), the names, and a **View all** button.
- **Who's Watching page** (View all, or right-click a message while live → **Who's Watching**): each spectator with a 40px round avatar and a clickable name button that opens an in-app **Profile** view (banner, avatar, user ID, account created, joined server, roles, shared servers) with a **Back** button.
- Everything updates live as viewers join or leave.

## Where the data comes from

- **Spectator ids**: gateway `STREAM_CREATE`, `STREAM_UPDATE` (payload `stream_key` + `viewer_ids`, sent when someone watches/unwatches) and `STREAM_DELETE`. Only streams whose `stream_key` ends in your user id are tracked.
- **Live fallback**: `VOICE_STATE_UPDATE` / `READY_SUPPLEMENTAL` `self_stream` and `channel_id`, so the panel still appears if the plugin loads mid-stream.
- **User info**: Phoenix's own cache (`cache.sqlite` via `stores.sql`): `users`, `members` (guild nickname, joined date, roles), `guilds` (names, icons, roles, shared servers).

## Differences from Equicord `whosWatching`

Sunbird's wasm UI has no slot in the screenshare / voice panel, no hover tooltip on the screenshare icon, and no way to put clickable images in name decorations. So:

- No tooltip on the screenshare icon; the panel sits above the account row at the foot of the channel list instead.
- Name decoration is the eye glyph plus count (text/glyph only — no avatars).
- Spectator avatars are shown in the panel (first spectator only) and on the Who's Watching page (all spectators). Avatars themselves are passive; clicking the name next to an avatar opens the in-app profile, matching the Server Info plugin.
- The profile view only includes join date/roles when you share a guild with the spectator (DM calls have no server).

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

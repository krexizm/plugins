# Server Info — Sunbird plugin

Port of Equicord's `serverInfo` plugin (Ven, Nuckyz, Z1xus) to Sunbird's wasm plugin API.

Right-click a server (guild context menu) → **Server Info** to open a page with:

- **Server Info** — icon, name, description, banner, owner, created at, joined at, vanity link, preferred locale, verification level, boosts, channel count, role count.
- **Friends (n)** — your friends who are members of this server.
- **Mutual Users (n)** — members who share more than one server with you (with up to 3 mutual server icons and a `+N` badge).
- **Blocked Users (n)** — blocked users who are members of this server.
- **Ignored Users (n)** — ignored users who are members of this server.

Sorting setting: Display Name (default), Username, or Don't Sort.

## How it reads data

It uses Sunbird's `stores.sql` (read-only SQL over Phoenix's own `cache.sqlite`), so it reads the same data the client's stores hold: `guilds`, `members`, `channels`, `users` and `relationships`.
Only the first 10 000 rows of a query are visible; member and user lists are limited to what Phoenix has cached.

## Differences from the Vencord/Equicord original

- Sunbird's page `image` draws square corners, so avatars and guild icons are cropped to a circle through wsrv.nl (`mask=circle`) — requires internet access to wsrv.nl; banners stay square.
- Field icons are Discord's own Mana SVG icons (`IconSpec::Mana`).
- The guild context menu row is Desktop-only (Sunbird refuses guild menu rows on phones).
- Sunbird has no image modal or user-profile popout API: pictures open in the system browser via **Open icon / Open banner / Open avatar** buttons, and user rows are not clickable.
- Equicord requests uncached guild members over the gateway (`GUILD_MEMBERS_REQUEST`); Sunbird has no such call, so Friends / Blocked / Ignored only list members already in the cache.
- "Channels" counts non-category cached channels.

## Build

```powershell
$env:PATH = "C:\Program Files\Rust stable MSVC 1.100\bin;$env:PATH"
cargo build --release --target wasm32-unknown-unknown --config "build.rustflags=['--sysroot=C:\Users\Krexizm\AppData\Local\Temp\opencode\sysroot']"
wasm-tools component new target\wasm32-unknown-unknown\release\server_info.wasm -o dist\server-info.wasm
wasm-tools validate --features component-model dist\server-info.wasm
```

## Install

Copy `dist\server-info.wasm` to `%LOCALAPPDATA%\DiscordPhoenix\sunbird\plugins\` and restart Discord through the Sunbird launcher (`Sunbird.exe`).

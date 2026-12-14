# Image Zoom — Sunbird plugin

Port of Equicord's `imageZoom` plugin to Sunbird's wasm plugin API.

Right-click a message that has an image → **Image Zoom**:

- Loads the original `/attachments/` file from `cdn.discordapp.com` with `animated=true` (the same URL rewrite Equicord's magnifier uses).
- Opens an **Image Zoom** dialog showing the image at **2.0×** by default.
- **- / +** buttons zoom out/in in 1.25× steps (1× to 8×); **Fit** resets to 1×.
- The preview box scrolls vertically when the zoomed image is taller than the box.
- If a message has several images, a picker asks which one to open.
- The image size is probed by fetching a 64px CDN copy and reading the PNG/GIF/JPEG/WebP/BMP/AVIF header; if that fails it falls back to 16:9.

## Differences from Equicord `imageZoom`

Sunbird's wasm UI has no hover, mouse-move, wheel or image-press events, and no overlay/lens layer, so the hover magnifier lens is not possible in wasm. This plugin implements the zoom-on-original-image part as a viewer dialog instead:

- No hover lens, no mouse-wheel zoom, no lens radius/speed settings, no nearest-neighbour or square lens options.
- No right-click image context menu entries; controls are buttons in the dialog.
- Horizontal panning is not available when the zoomed image is wider than the dialog; vertical panning works via the preview scroll.
- Embed images whose URL is not on a Discord CDN host are shown as-is (not rewritten) and fall back to 16:9.

## Permissions

`http` — used only to fetch the 64px probe copy of a Discord CDN attachment to read its dimensions.

## Build

```powershell
cargo build --release --target wasm32-unknown-unknown --config "build.rustflags=['--sysroot=C:\Users\Krexizm\AppData\Local\Temp\opencode\sysroot']"
wasm-tools component new target\wasm32-unknown-unknown\release\image_zoom.wasm -o dist\image-zoom.wasm
wasm-tools validate --features component-model dist\image-zoom.wasm
```

URL rewriting and image-header logic self-check (plain rustc, no SDK needed):

```powershell
rustc tools\selfcheck.rs -o $env:TEMP\image-zoom-selfcheck.exe; & $env:TEMP\image-zoom-selfcheck.exe
```

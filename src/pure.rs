//! URL rewriting, dimension probing and sizing, kept free of SDK imports so
//! `tools/selfcheck.rs` can compile them with plain rustc.

fn parts(url: &str) -> Option<(&str, &str, &str, &str)> {
   let scheme_end = url.find("://")?;
   let scheme = &url[..scheme_end];
   let rest = &url[scheme_end + 3..];
   let rest = rest.split('#').next().unwrap_or(rest);
   let (before, query) = match rest.find('?') {
      Some(i) => (&rest[..i], &rest[i + 1..]),
      None => (rest, ""),
   };
   let (host, path) = match before.find('/') {
      Some(i) => before.split_at(i),
      None => (before, ""),
   };
   (!host.is_empty()).then_some((scheme, host, path, query))
}

fn key_eq(pair: &str, key: &str) -> bool {
   pair.split('=').next() == Some(key)
}

fn keep_original(pair: &&str) -> bool {
   !key_eq(pair, "width") && !key_eq(pair, "height") && !key_eq(pair, "animated")
}

/// The original file on `cdn.discordapp.com`, like Equicord's media viewer
/// branch: drop the sizing params, keep signature params, always animate.
pub fn display_url(url: &str) -> String {
   let Some((_, _, path, query)) = parts(url) else {
      return url.to_owned();
   };
   if !path.starts_with("/attachments/") {
      return url.to_owned();
   }
   let mut pairs: Vec<&str> = query.split('&').filter(|pair| !pair.is_empty() && keep_original(pair)).collect();
   pairs.push("animated=true");
   format!("https://cdn.discordapp.com{path}?{}", pairs.join("&"))
}

/// A 64px-wide CDN copy of an attachment whose header carries the aspect ratio.
pub fn probe_url(url: &str) -> Option<String> {
   let (_, host, path, query) = parts(url)?;
   if !path.starts_with("/attachments/") {
      return None;
   }
   let hostname = host.split(':').next().unwrap_or(host);
   let discord = hostname == "cdn.discordapp.com"
      || hostname == "media.discordapp.net"
      || (hostname.starts_with("images-ext-") && hostname.ends_with(".discordapp.net"));
   if !discord {
      return None;
   }
   let mut pairs: Vec<&str> = query.split('&').filter(|pair| !pair.is_empty() && keep_original(pair)).collect();
   pairs.push("width=64");
   Some(format!("https://cdn.discordapp.com{path}?{}", pairs.join("&")))
}

fn good(w: u32, h: u32) -> Option<(u32, u32)> {
   (w > 0 && h > 0 && w <= 100_000 && h <= 100_000).then_some((w, h))
}

fn be16(b: &[u8]) -> u32 {
   u16::from_be_bytes([b[0], b[1]]) as u32
}

fn be32(b: &[u8]) -> u32 {
   u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn le16(b: &[u8]) -> u32 {
   u16::from_le_bytes([b[0], b[1]]) as u32
}

fn le32(b: &[u8]) -> u32 {
   u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

pub fn image_size(bytes: &[u8]) -> Option<(u32, u32)> {
   if bytes.len() >= 24 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
      return good(be32(&bytes[16..20]), be32(&bytes[20..24]));
   }
   if bytes.len() >= 10 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
      return good(le16(&bytes[6..8]), le16(&bytes[8..10]));
   }
   if bytes.len() >= 4 && bytes[0] == 0xFF && bytes[1] == 0xD8 {
      return jpeg_size(bytes);
   }
   if bytes.len() >= 30 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
      return webp_size(bytes);
   }
   if bytes.len() >= 26 && &bytes[..2] == b"BM" {
      return good(le32(&bytes[18..22]), le32(&bytes[22..26]));
   }
   if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
      return avif_size(bytes);
   }
   None
}

fn jpeg_size(bytes: &[u8]) -> Option<(u32, u32)> {
   let mut i = 2;
   while i + 1 < bytes.len() {
      if bytes[i] != 0xFF {
         i += 1;
         continue;
      }
      let mut marker = bytes[i + 1];
      while marker == 0xFF {
         i += 1;
         if i + 1 >= bytes.len() {
            return None;
         }
         marker = bytes[i + 1];
      }
      i += 2;
      if marker == 0xD8 || marker == 0x01 || (0xD0..=0xD7).contains(&marker) {
         continue;
      }
      if marker == 0xD9 || marker == 0xDA {
         return None;
      }
      if i + 2 > bytes.len() {
         return None;
      }
      let len = be16(&bytes[i..i + 2]) as usize;
      if len < 2 || i + len > bytes.len() {
         return None;
      }
      if matches!(marker, 0xC0..=0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF) {
         if len < 7 {
            return None;
         }
         return good(be16(&bytes[i + 5..i + 7]), be16(&bytes[i + 3..i + 5]));
      }
      i += len;
   }
   None
}

fn webp_size(bytes: &[u8]) -> Option<(u32, u32)> {
   match &bytes[12..16] {
      b"VP8 " => {
         if bytes.len() < 30 || &bytes[23..26] != b"\x9d\x01\x2a" {
            return None;
         }
         good(le16(&bytes[26..28]) & 0x3FFF, le16(&bytes[28..30]) & 0x3FFF)
      },
      b"VP8L" => {
         if bytes.len() < 25 || bytes[20] != 0x2F {
            return None;
         }
         let bits = le32(&bytes[21..25]);
         good((bits & 0x3FFF) + 1, ((bits >> 14) & 0x3FFF) + 1)
      },
      b"VP8X" => {
         if bytes.len() < 30 {
            return None;
         }
         let w = 1 + (bytes[24] as u32 | (bytes[25] as u32) << 8 | (bytes[26] as u32) << 16);
         let h = 1 + (bytes[27] as u32 | (bytes[28] as u32) << 8 | (bytes[29] as u32) << 16);
         good(w, h)
      },
      _ => None,
   }
}

fn avif_size(bytes: &[u8]) -> Option<(u32, u32)> {
   let mut from = 0;
   while let Some(found) = bytes[from..].windows(4).position(|w| w == b"ispe") {
      let at = from + found;
      if at + 16 <= bytes.len() {
         if let Some(size) = good(be32(&bytes[at + 8..at + 12]), be32(&bytes[at + 12..at + 16])) {
            return Some(size);
         }
      }
      from = at + 4;
   }
   None
}

/// Base display size: the intrinsic size, shrunk to fit the preview box.
pub fn fit_size(w: u32, h: u32, max_w: u32, max_h: u32) -> (u32, u32) {
   let w = w.max(1);
   let h = h.max(1);
   if w <= max_w && h <= max_h {
      return (w, h);
   }
   let scale = (max_w as f64 / w as f64).min(max_h as f64 / h as f64);
   (((w as f64 * scale).round() as u32).max(1), ((h as f64 * scale).round() as u32).max(1))
}

pub fn scaled(w: u32, h: u32, zoom: f32) -> (u32, u32) {
   let bump = |side: u32| (side as f32 * zoom).round().clamp(1.0, u16::MAX as f32) as u32;
   (bump(w), bump(h))
}

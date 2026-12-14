#[path = "../src/pure.rs"]
mod pure;

use pure::*;

fn png(w: u32, h: u32) -> Vec<u8> {
   let mut b = vec![0u8; 24];
   b[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
   b[16..20].copy_from_slice(&w.to_be_bytes());
   b[20..24].copy_from_slice(&h.to_be_bytes());
   b
}

fn main() {
   assert_eq!(
      display_url("https://media.discordapp.net/attachments/1/2/a.png?ex=1&is=2&hm=3&width=100&height=50&animated=false"),
      "https://cdn.discordapp.com/attachments/1/2/a.png?ex=1&is=2&hm=3&animated=true"
   );
   assert_eq!(
      display_url("https://cdn.discordapp.com/attachments/1/2/a.gif"),
      "https://cdn.discordapp.com/attachments/1/2/a.gif?animated=true"
   );
   assert_eq!(display_url("https://example.com/x.png?width=4"), "https://example.com/x.png?width=4");
   assert_eq!(
      probe_url("https://cdn.discordapp.com/attachments/1/2/a.png?ex=1&animated=true").as_deref(),
      Some("https://cdn.discordapp.com/attachments/1/2/a.png?ex=1&width=64")
   );
   assert_eq!(probe_url("https://example.com/attachments/1/a.png"), None);

   assert_eq!(image_size(&png(1280, 720)), Some((1280, 720)));

   let mut gif = b"GIF89a".to_vec();
   gif.extend_from_slice(&320u16.to_le_bytes());
   gif.extend_from_slice(&200u16.to_le_bytes());
   gif.extend_from_slice(&[0; 4]);
   assert_eq!(image_size(&gif), Some((320, 200)));

   // SOI, APP0 (len 16), SOF0 (len 17): precision 8, height 480, width 640
   let mut jpg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
   jpg.extend_from_slice(&[0; 14]);
   jpg.extend_from_slice(&[0xFF, 0xC0, 0x00, 0x10, 0x08, 0x01, 0xE0, 0x02, 0x80, 0x03]);
   jpg.extend_from_slice(&[0; 8]);
   assert_eq!(image_size(&jpg), Some((640, 480)));

   // RIFF WebP lossless: 800x600 encoded in 14-bit fields
   let bits: u32 = (799) | (599 << 14);
   let mut webp = b"RIFF".to_vec();
   webp.extend_from_slice(&[0; 4]);
   webp.extend_from_slice(b"WEBPVP8L");
   webp.extend_from_slice(&[0; 4]);
   webp.push(0x2F);
   webp.extend_from_slice(&bits.to_le_bytes());
   webp.extend_from_slice(&[0; 5]);
   assert_eq!(image_size(&webp), Some((800, 600)));

   assert_eq!(image_size(b"not an image"), None);
   assert_eq!(fit_size(4000, 3000, 420, 360), (420, 315));
   assert_eq!(fit_size(100, 50, 420, 360), (100, 50));
   assert_eq!(fit_size(300, 1200, 420, 360), (90, 360));
   assert_eq!(scaled(420, 315, 2.0), (840, 630));
   println!("selfcheck ok");
}

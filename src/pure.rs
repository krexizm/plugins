//! Stream event and display helpers, kept free of SDK imports so
//! `tools/selfcheck.rs` can compile them with plain rustc.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StreamOwner {
   pub guild:   Option<u64>,
   pub channel: u64,
   pub owner:   u64,
}

/// Splits `guild:<guild>:<channel>:<owner>` or `call:<channel>:<owner>`.
pub fn parse_stream_key(key: &str) -> Option<StreamOwner> {
   let parts: Vec<&str> = key.split(':').collect();
   match parts.as_slice() {
      ["guild", guild, channel, owner] => Some(StreamOwner {
         guild:   Some(guild.parse().ok()?),
         channel: channel.parse().ok()?,
         owner:   owner.parse().ok()?,
      }),
      ["call", channel, owner] => Some(StreamOwner {
         guild:   None,
         channel: channel.parse().ok()?,
         owner:   owner.parse().ok()?,
      }),
      _ => None,
   }
}

/// Keeps the first occurrence of each id, in order.
pub fn dedupe(ids: impl IntoIterator<Item = u64>) -> Vec<u64> {
   let mut out = Vec::new();
   for id in ids {
      if !out.contains(&id) {
         out.push(id);
      }
   }
   out
}

/// Comma-separated names that fit in `max_chars`, with a `+N more` tail.
pub fn summary_names(names: &[String], max_chars: usize) -> String {
   if names.is_empty() {
      return "No spectators".to_owned();
   }
   let mut out = String::new();
   let mut left = names.len();
   for (index, name) in names.iter().enumerate() {
      let rest = left - 1;
      let tail = if rest > 0 { format!(" +{rest} more") } else { String::new() };
      let sep = if out.is_empty() { 0 } else { 2 };
      if out.len() + sep + name.chars().count() + 1 + tail.chars().count() <= max_chars || out.is_empty() {
         if !out.is_empty() {
            out.push_str(", ");
         }
         let room = max_chars.saturating_sub(out.chars().count() + tail.chars().count());
         if name.chars().count() > room && room >= 2 {
            let taken: String = name.chars().take(room.saturating_sub(1)).collect();
            out.push_str(&taken);
            out.push('…');
         } else {
            out.push_str(name);
         }
         left -= 1;
         if name.chars().count() > room {
            break;
         }
      } else {
         break;
      }
      let _ = index;
   }
   if left > 0 {
      out.push_str(&format!(" +{left} more"));
   }
   out
}

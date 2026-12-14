//! Stream event helpers, kept free of SDK imports so `tools/selfcheck.rs` can
//! compile them with plain rustc.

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

#[path = "../src/pure.rs"]
mod pure;

use pure::*;

fn main() {
   assert_eq!(
      parse_stream_key("guild:839502008108580904:850360749460553769:852892297661906993"),
      Some(StreamOwner {
         guild:   Some(839502008108580904),
         channel: 850360749460553769,
         owner:   852892297661906993,
      })
   );
   assert_eq!(
      parse_stream_key("call:1110739331624210483:852892297661906993"),
      Some(StreamOwner {
         guild:   None,
         channel: 1110739331624210483,
         owner:   852892297661906993,
      })
   );
   assert_eq!(parse_stream_key("test:852892297661906993"), None);
   assert_eq!(parse_stream_key("guild:x:1:2"), None);

   assert_eq!(dedupe([3, 1, 3, 2, 1]), vec![3, 1, 2]);

   let names = vec!["Alice".to_owned(), "Bob".to_owned(), "Cara".to_owned()];
   assert_eq!(summary_names(&[], 50), "No spectators");
   assert_eq!(summary_names(&names, 50), "Alice, Bob, Cara");
   assert_eq!(summary_names(&names, 14), "Alice +2 more");
   assert_eq!(summary_names(&["A very long display name".to_owned()], 12), "A very long…");
   println!("selfcheck ok");
}

//! Who's Watching for Sunbird: port of Equicord's whosWatching to Sunbird's
//! wasm API. Viewer ids come from the gateway's STREAM_CREATE / STREAM_UPDATE
//! events; spectators are drawn as a facepile of round PFPs in the user panel
//! and on the Who's Watching page.

mod pure;

use std::cell::{
   Cell,
   RefCell,
};

use exports::sunbird::plugin::ui_handler::Event;
use pure::{
   dedupe,
   parse_stream_key,
};
use sunbird::plugin::{
   entities::Message,
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::current_user,
   json::{
      Kind,
      Value,
   },
   log::{
      Level,
      write,
   },
   stores::{
      Cell as SqlCell,
      sql,
   },
   types::{
      Icon,
      Place,
   },
   ui::{
      Action,
      Align,
      Choice,
      Component,
      Decorator,
      Glyph,
      GlyphArt,
      Image,
      MessageAction,
      Mounted,
      Node,
      Panel,
      PanelButton,
      Piece,
      Rendered,
      Space,
      Stack,
      Text,
      TextStyle,
      UserPanel,
      add_message_action,
      add_user_panel,
      decorate,
      open_page,
      toast,
   },
};
use sunbird_sdk::Decoration;

const MENU_TAG: u32 = 0;
const ROOT_TAG: u32 = 1;
const VIEW_TAG: u32 = 2;
const STREAM_CREATE_TAG: u32 = 0x10;
const STREAM_UPDATE_TAG: u32 = 0x11;
const STREAM_DELETE_TAG: u32 = 0x12;
const VOICE_TAG: u32 = 0x13;
const SUPPLEMENTAL_TAG: u32 = 0x14;
const MEMBER_DECOR_TAG: u32 = 0x15;
const AUTHOR_DECOR_TAG: u32 = 0x16;

const EYE_SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M12 5C6.5 5 2.7 9.1 1 12c1.7 2.9 5.5 7 11 7s9.3-4.1 11-7c-1.7-2.9-5.5-7-11-7zm0 11.5A4.5 4.5 0 1 1 12 7.5a4.5 4.5 0 0 1 0 9zm0-7A2.5 2.5 0 1 0 12 14.5a2.5 2.5 0 0 0 0-5z"/></svg>"#;

#[derive(Clone, Default)]
struct UserInfo {
   id:     u64,
   avatar: Option<String>,
}

struct Stream {
   key:     String,
   viewers: Vec<u64>,
}

struct PageState {
   _mounted: Mounted,
   content:  Node,
   children: Vec<Node>,
}

impl PageState {
   fn rebuild(&mut self, out: Vec<Node>) {
      for child in self.children.drain(..) {
         self.content.remove(&child);
      }
      for child in &out {
         self.content.insert(child, None);
      }
      self.children = out;
   }

   fn show(&mut self, active: bool, users: &[UserInfo]) {
      let mut out = Vec::new();
      if !active {
         add(&mut out, text_node("Who's Watching", TextStyle::Heading));
         add(&mut out, text_node("You are not streaming.", TextStyle::Muted));
      } else {
         add(
            &mut out,
            text_node(&format!("Spectators ({})", users.len()), TextStyle::Heading),
         );
         if users.is_empty() {
            add(&mut out, text_node("No spectators yet.", TextStyle::Muted));
         } else if let Some(grid) = node(
            next_tag(),
            Component::Row(stack(Space::Sm, Align::Center, true)),
         ) {
            for user in users {
               let avatar = round_avatar(user.id, user.avatar.as_deref(), 128);
               add_node(&grid, image_node(&avatar, 64, 64));
            }
            out.push(grid);
         }
      }
      self.rebuild(out);
   }
}

#[derive(Default)]
struct State {
   hooks:        Vec<Subscription>,
   stream:       Option<Stream>,
   self_stream:  bool,
   panel:        Option<UserPanel>,
   member_decor: Option<Decorator>,
   author_decor: Option<Decorator>,
   action:       Option<Action>,
   page:         Option<PageState>,
}

thread_local! {
   static STATE: RefCell<State> = RefCell::new(State::default());
   static NEXT_TAG: Cell<u32> = const { Cell::new(0x100) };
}

fn snapshot() -> (bool, Vec<u64>) {
   STATE.with_borrow(|state| {
      let active = state.stream.is_some() || state.self_stream;
      let viewers = state
         .stream
         .as_ref()
         .map(|stream| stream.viewers.clone())
         .unwrap_or_default();
      (active, viewers)
   })
}

fn payload_u64(json: &Value, key: &str) -> Option<u64> {
   let field = json.get(key)?;
   if let Some(number) = field.unsigned() {
      return Some(number);
   }
   if let Some(number) = field.integer() {
      return u64::try_from(number).ok();
   }
   field.text().and_then(|text| text.parse().ok())
}

fn viewer_ids(json: &Value) -> Vec<u64> {
   json.get("viewer_ids")
      .map(|list| {
         list.items()
            .iter()
            .filter_map(|item| {
               if let Some(number) = item.unsigned() {
                  return Some(number);
               }
               if let Some(number) = item.integer() {
                  return u64::try_from(number).ok();
               }
               item.text().and_then(|text| text.parse().ok())
            })
            .collect::<Vec<_>>()
      })
      .unwrap_or_default()
}

fn scan_self_voice(json: &Value, me: u64, found: &mut Option<(bool, Option<u64>)>) {
   match json.kind() {
      Kind::Array => {
         for item in json.items() {
            scan_self_voice(&item, me, found);
         }
      },
      Kind::Object => {
         if payload_u64(json, "user_id") == Some(me) && json.get("self_stream").is_some() {
            let streaming = json
               .get("self_stream")
               .and_then(|flag| flag.boolean())
               .unwrap_or(false);
            *found = Some((streaming, payload_u64(json, "channel_id")));
         }
         for key in ["voice_states", "guilds", "d"] {
            if let Some(child) = json.get(key) {
               scan_self_voice(&child, me, found);
            }
         }
      },
      _ => {},
   }
}

fn apply_event(state: &mut State, tag: u32, json: &Value, me: Option<u64>) -> bool {
   match tag {
      STREAM_CREATE_TAG | STREAM_UPDATE_TAG => {
         let Some(me) = me else {
            return false;
         };
         let Some(key) = json.get("stream_key").and_then(|value| value.text()) else {
            return false;
         };
         let Some(parsed) = parse_stream_key(&key) else {
            return false;
         };
         if parsed.owner != me {
            return false;
         }
         let viewers = dedupe(viewer_ids(json).into_iter().filter(|&id| id != me));
         let changed = state
            .stream
            .as_ref()
            .is_none_or(|old| old.key != key || old.viewers != viewers);
         state.stream = Some(Stream { key, viewers });
         changed
      },
      STREAM_DELETE_TAG => {
         let Some(key) = json.get("stream_key").and_then(|value| value.text()) else {
            return false;
         };
         if state.stream.as_ref().is_some_and(|stream| stream.key == key) {
            state.stream = None;
            true
         } else {
            false
         }
      },
      VOICE_TAG => {
         let Some(me) = me else {
            return false;
         };
         if payload_u64(json, "user_id") != Some(me) {
            return false;
         }
         let streaming = json
            .get("self_stream")
            .and_then(|flag| flag.boolean())
            .unwrap_or(false);
         let next = streaming && payload_u64(json, "channel_id").is_some();
         let changed = state.self_stream != next || (!next && state.stream.is_some());
         state.self_stream = next;
         if !next {
            state.stream = None;
         }
         changed
      },
      SUPPLEMENTAL_TAG => {
         let Some(me) = me else {
            return false;
         };
         let mut found = None;
         scan_self_voice(json, me, &mut found);
         let Some((streaming, channel)) = found else {
            return false;
         };
         let next = streaming && channel.is_some();
         let changed = state.self_stream != next;
         state.self_stream = next;
         changed
      },
      _ => false,
   }
}

fn build_panel(users: &[UserInfo]) -> Panel {
   let (title, subtitle, image) = if users.is_empty() {
      (
         "Spectators (0)".to_owned(),
         "No spectators yet".to_owned(),
         None,
      )
   } else {
      (
         format!("Spectators ({})", users.len()),
         String::new(),
         Some(avatar_url(users[0].id, users[0].avatar.as_deref(), 64)),
      )
   };
   Panel {
      image,
      title,
      subtitle,
      progress: None,
      buttons: vec![PanelButton {
         tag:    VIEW_TAG,
         label:  "View all".to_owned(),
         icon:   None,
         active: false,
      }],
   }
}

async fn refresh() {
   let (active, viewers) = snapshot();
   let users = if active {
      load_viewers(&viewers).await
   } else {
      Vec::new()
   };
   let me = current_user();
   let mut panel_error = None;
   STATE.with_borrow_mut(|state| {
      if let Some(decorator) = &state.member_decor {
         decorator.invalidate(me);
      }
      if let Some(decorator) = &state.author_decor {
         decorator.invalidate(me);
      }
      if active {
         let panel = build_panel(&users);
         if let Some(handle) = &state.panel {
            handle.update(Some(&panel));
         } else {
            match add_user_panel(Some(&panel)) {
               Ok(handle) => state.panel = Some(handle),
               Err(err) => panel_error = Some(format!("{err:?}")),
            }
         }
      } else {
         let old = state.panel.take();
         drop(old);
      }
      if let Some(page) = state.page.as_mut() {
         page.show(active, &users);
      }
   });
   if let Some(err) = panel_error {
      write(Level::Warn, &format!("whos-watching: user panel: {err}"));
   }
}

async fn open_page_view() {
   let (active, viewers) = snapshot();
   let users = if active {
      load_viewers(&viewers).await
   } else {
      Vec::new()
   };
   let existing = STATE.with_borrow_mut(|state| {
      let Some(page) = state.page.as_mut() else {
         return false;
      };
      page.show(active, &users);
      true
   });
   if existing {
      return;
   }
   let Some(root) = node(
      ROOT_TAG,
      Component::Column(stack(Space::Md, Align::Stretch, false)),
   ) else {
      toast("Could not open Who's Watching");
      return;
   };
   let Some(content) = node(
      next_tag(),
      Component::Column(stack(Space::Sm, Align::Start, false)),
   ) else {
      return;
   };
   root.insert(&content, None);
   let mounted = match open_page("Who's Watching", &root) {
      Ok(mounted) => mounted,
      Err(_) => {
         toast("Could not open Who's Watching");
         return;
      },
   };
   let mut page = PageState {
      _mounted: mounted,
      content,
      children: Vec::new(),
   };
   page.show(active, &users);
   STATE.with_borrow_mut(|state| {
      let old = state.page.replace(page);
      drop(old);
   });
}

struct WhosWatching;

#[sunbird_sdk::plugin(
   grants: [gateway],
   description: "Shows who is watching your stream: spectator PFPs in the user panel and on a Who's Watching page, plus a count beside your name",
   version: "1.1.0",
   author: "krexizm"
)]
impl Plugin for WhosWatching {
   async fn init() -> Result<(), String> {
      let all = Filter {
         channel: None,
         guild:   None,
         author:  None,
      };
      let mut hooks = Vec::new();
      for (tag, event) in [
         (STREAM_CREATE_TAG, "STREAM_CREATE"),
         (STREAM_UPDATE_TAG, "STREAM_UPDATE"),
         (STREAM_DELETE_TAG, "STREAM_DELETE"),
         (VOICE_TAG, "VOICE_STATE_UPDATE"),
         (SUPPLEMENTAL_TAG, "READY_SUPPLEMENTAL"),
      ] {
         match subscribe(tag, event, all) {
            Ok(subscription) => hooks.push(subscription),
            Err(err) => write(Level::Warn, &format!("whos-watching: {event}: {err:?}")),
         }
      }
      let member_decor = decorate(MEMBER_DECOR_TAG, Decoration::MemberName.name(), 0).ok();
      let author_decor = decorate(AUTHOR_DECOR_TAG, Decoration::AuthorName.name(), 0).ok();
      let action = MessageAction {
         row:         Choice {
            label:  "Who's Watching".to_owned(),
            icon:   Some(Icon::Mana("MagnifyingGlass".to_owned())),
            danger: false,
         },
         priority:    0,
         conditional: true,
         children:    Vec::new(),
      };
      let handle = add_message_action(MENU_TAG, &action).ok();
      STATE.with_borrow_mut(|state| {
         state.hooks = hooks;
         state.member_decor = member_decor;
         state.author_decor = author_decor;
         state.action = handle;
      });
      Ok(())
   }

   async fn gateway_event(tag: u32, payload: &Payload) {
      let json = payload.json();
      let me = current_user();
      let changed = STATE.with_borrow_mut(|state| apply_event(state, tag, &json, me));
      if changed {
         refresh().await;
      }
   }

   fn render(_tag: u32, id: u64) -> Option<Rendered> {
      let me = current_user()?;
      if id != me {
         return None;
      }
      let (active, count) = STATE.with_borrow(|state| {
         (
            state.stream.is_some() || state.self_stream,
            state
               .stream
               .as_ref()
               .map(|stream| stream.viewers.len())
               .unwrap_or(0),
         )
      });
      if !active {
         return None;
      }
      let gray = Some(0xFF94_9BA4);
      Some(Rendered {
         pieces: vec![
            Piece {
               text:  "👁".to_owned(),
               color: gray,
               icons: vec![Glyph {
                  art:   GlyphArt::Svg(EYE_SVG.to_owned()),
                  color: gray,
                  uri:   None,
               }],
            },
            Piece {
               text:  format!(" {count}"),
               color: gray,
               icons: Vec::new(),
            },
         ],
         tint: None,
      })
   }

   fn action_visible(_tag: u32, _message: &Message) -> bool {
      STATE.with_borrow(|state| state.stream.is_some() || state.self_stream)
   }

   async fn message_action(_tag: u32, _child: Option<u32>, _message: &Message) {
      open_page_view().await;
   }

   async fn ui_event(tag: u32, event: Event, _place: Place) {
      match event {
         Event::Dismissed if tag == ROOT_TAG => {
            let old = STATE.with_borrow_mut(|state| state.page.take());
            drop(old);
         },
         Event::Press if tag == VIEW_TAG => open_page_view().await,
         _ => {},
      }
   }
}

async fn load_viewers(viewers: &[u64]) -> Vec<UserInfo> {
   let mut out = Vec::with_capacity(viewers.len());
   for &uid in viewers {
      let user = load_user(uid).await.unwrap_or(UserInfo {
         id: uid,
         ..UserInfo::default()
      });
      out.push(user);
   }
   out
}

async fn load_user(uid: u64) -> Option<UserInfo> {
   let cell = rows(format!("SELECT v FROM users WHERE k = '{}'", key(uid)))
      .await
      .into_iter()
      .next()?
      .into_iter()
      .next()?;
   let doc = Value::parse(cell_text(&cell)?)?;
   Some(UserInfo {
      id:     number_of(&doc, "id")?,
      avatar: text_of(&doc, "avatar"),
   })
}

fn avatar_url(user: u64, hash: Option<&str>, size: u32) -> String {
   match hash {
      Some(hash) => {
         let ext = if hash.starts_with("a_") { "gif" } else { "png" };
         format!("https://cdn.discordapp.com/avatars/{user}/{hash}.{ext}?size={size}")
      },
      None => format!("https://cdn.discordapp.com/embed/avatars/{}.png", (user >> 22) % 6),
   }
}

/// Crops an image to a circle through wsrv.nl: the page `image` draws square corners.
fn round(url: &str, size: u32) -> String {
   format!(
      "https://wsrv.nl/?url={}&w={size}&h={size}&fit=cover&mask=circle",
      percent_encode(url)
   )
}

fn percent_encode(url: &str) -> String {
   let mut out = String::with_capacity(url.len() + 16);
   for byte in url.bytes() {
      match byte {
         b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
            out.push(char::from(byte));
         },
         _ => out.push_str(&format!("%{byte:02X}")),
      }
   }
   out
}

fn round_avatar(user: u64, hash: Option<&str>, size: u32) -> String {
   round(&avatar_url(user, hash, size), size)
}

fn next_tag() -> u32 {
   NEXT_TAG.with(|next| {
      let tag = next.get();
      next.set(tag + 1);
      tag
   })
}

fn stack(gap: Space, align: Align, wrap: bool) -> Stack {
   Stack { gap, align, wrap }
}

fn node(tag: u32, component: Component) -> Option<Node> {
   Node::create(tag, &component).ok()
}

fn text_node(value: &str, style: TextStyle) -> Option<Node> {
   node(
      next_tag(),
      Component::Text(Text {
         value: value.to_owned(),
         style,
         color: None,
      }),
   )
}

fn image_node(url: &str, width: u32, height: u32) -> Option<Node> {
   node(
      next_tag(),
      Component::Image(Image {
         url: url.to_owned(),
         width,
         height,
      }),
   )
}

fn add(out: &mut Vec<Node>, child: Option<Node>) {
   if let Some(child) = child {
      out.push(child);
   }
}

fn add_node(parent: &Node, child: Option<Node>) {
   if let Some(child) = child {
      parent.insert(&child, None);
   }
}

fn cell_text(cell: &SqlCell) -> Option<&str> {
   match cell {
      SqlCell::Text(text) => Some(text),
      SqlCell::Blob(bytes) => std::str::from_utf8(bytes).ok(),
      _ => None,
   }
}

async fn rows(query: String) -> Vec<Vec<SqlCell>> {
   match sql(query, Vec::new()).await {
      Ok(rows) => rows.rows,
      Err(err) => {
         write(Level::Warn, &format!("whos-watching: {err}"));
         Vec::new()
      },
   }
}

fn key(id: u64) -> String {
   format!("{id:020}")
}

fn text_of(value: &Value, key: &str) -> Option<String> {
   value.get(key).and_then(|field| field.text())
}

fn number_of(value: &Value, key: &str) -> Option<u64> {
   let field = value.get(key)?;
   if let Some(number) = field.unsigned() {
      return Some(number);
   }
   if let Some(number) = field.integer() {
      return u64::try_from(number).ok();
   }
   field.text().and_then(|text| text.parse().ok())
}

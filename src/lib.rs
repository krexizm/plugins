//! Who's Watching for Sunbird: port of Equicord's whosWatching to Sunbird's
//! wasm API. Stream viewer ids come from the gateway's STREAM_CREATE /
//! STREAM_UPDATE events; Sunbird has no hover/lens or voice-panel slot for
//! clickable avatars, so spectators get a user panel above the account row, a
//! count beside your name, and an in-app page with clickable avatars/names.

mod pure;

use std::{
   cell::{
      Cell,
      RefCell,
   },
   cmp::Ordering,
   collections::HashMap,
};

use exports::sunbird::plugin::ui_handler::Event;
use pure::{
   dedupe,
   parse_stream_key,
   summary_names,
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
      Button,
      ButtonStyle,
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
      Scroll,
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
const BACK_TAG: u32 = 3;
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
   id:          u64,
   username:    String,
   global_name: Option<String>,
   avatar:      Option<String>,
}

impl UserInfo {
   fn shown_name(&self) -> String {
      match &self.global_name {
         Some(name) if !name.is_empty() => name.clone(),
         _ if !self.username.is_empty() => self.username.clone(),
         _ => format!("User {}", self.id),
      }
   }
}

struct Shown {
   user: UserInfo,
   name: String,
}

struct Stream {
   key:     String,
   guild:   Option<u64>,
   viewers: Vec<u64>,
}

#[derive(Clone)]
struct GuildRef {
   name: String,
   icon: Option<String>,
}

#[derive(Clone)]
struct Profile {
   user:    UserInfo,
   banner:  Option<String>,
   created: u64,
   joined:  Option<u64>,
   roles:   Vec<String>,
   shared:  Vec<GuildRef>,
}

struct PageState {
   _mounted: Mounted,
   content:  Node,
   children: Vec<Node>,
   profile:  Option<Profile>,
   guild:    Option<u64>,
   tags:     HashMap<u32, u64>,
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

   fn show_list(&mut self, active: bool, shown: &[Shown]) {
      self.profile = None;
      self.tags.clear();
      let mut out = Vec::new();
      if !active {
         add(&mut out, text_node("Who's Watching", TextStyle::Heading));
         add(&mut out, text_node("You are not streaming.", TextStyle::Muted));
      } else {
         add(
            &mut out,
            text_node(&format!("Spectators ({})", shown.len()), TextStyle::Heading),
         );
         if shown.is_empty() {
            add(&mut out, text_node("No spectators yet.", TextStyle::Muted));
         }
         for person in shown {
            let Some(row) = row_node() else {
               continue;
            };
            let avatar = round_avatar(person.user.id, person.user.avatar.as_deref(), 80);
            add_node(&row, image_node(&avatar, 40, 40));
            let tag = next_tag();
            self.tags.insert(tag, person.user.id);
            add_node(
               &row,
               node(
                  tag,
                  Component::Button(Button {
                     label:    person.name.clone(),
                     icon:     None,
                     style:    ButtonStyle::Ghost,
                     active:   false,
                     disabled: false,
                  }),
               ),
            );
            if !person.user.username.is_empty() {
               add_node(
                  &row,
                  text_node(&format!("@{}", person.user.username), TextStyle::Muted),
               );
            }
            out.push(row);
         }
      }
      self.rebuild(out);
   }

   fn show_profile(&mut self, profile: &Profile) {
      self.tags.clear();
      let mut out = Vec::new();
      profile_view(profile, &mut out);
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

fn snapshot() -> (bool, Option<u64>, Vec<u64>) {
   STATE.with_borrow(|state| {
      let active = state.stream.is_some() || state.self_stream;
      let guild = state.stream.as_ref().and_then(|stream| stream.guild);
      let viewers = state
         .stream
         .as_ref()
         .map(|stream| stream.viewers.clone())
         .unwrap_or_default();
      (active, guild, viewers)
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
         state.stream = Some(Stream {
            key,
            guild: parsed.guild,
            viewers,
         });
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

fn build_panel(shown: &[Shown]) -> Panel {
   let (title, subtitle, image) = if shown.is_empty() {
      ("Who's Watching".to_owned(), "No spectators yet".to_owned(), None)
   } else {
      let names: Vec<String> = shown.iter().map(|person| person.name.clone()).collect();
      (
         format!("Spectators ({})", shown.len()),
         summary_names(&names, 80),
         Some(round_avatar(shown[0].user.id, shown[0].user.avatar.as_deref(), 64)),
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
   let (active, guild, viewers) = snapshot();
   let shown = if active {
      load_shown(guild, &viewers).await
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
         let panel = build_panel(&shown);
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
         if page.profile.is_none() {
            page.guild = guild;
            page.show_list(active, &shown);
         }
      }
   });
   if let Some(err) = panel_error {
      write(Level::Warn, &format!("whos-watching: user panel: {err}"));
   }
}

async fn open_page_view() {
   let (active, guild, viewers) = snapshot();
   let shown = if active {
      load_shown(guild, &viewers).await
   } else {
      Vec::new()
   };
   let existing = STATE.with_borrow_mut(|state| {
      let Some(page) = state.page.as_mut() else {
         return false;
      };
      page.guild = guild;
      page.show_list(active, &shown);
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
      profile: None,
      guild,
      tags: HashMap::new(),
   };
   page.show_list(active, &shown);
   STATE.with_borrow_mut(|state| {
      let old = state.page.replace(page);
      drop(old);
   });
}

async fn press(tag: u32) {
   if tag == VIEW_TAG {
      open_page_view().await;
      return;
   }
   let (active, guild, viewers) = snapshot();
   if tag == BACK_TAG {
      let shown = if active {
         load_shown(guild, &viewers).await
      } else {
         Vec::new()
      };
      STATE.with_borrow_mut(|state| {
         if let Some(page) = state.page.as_mut() {
            page.guild = guild;
            page.show_list(active, &shown);
         }
      });
      return;
   }
   let Some(uid) = STATE.with_borrow(|state| {
      state
         .page
         .as_ref()
         .and_then(|page| page.tags.get(&tag).copied())
   }) else {
      return;
   };
   let Some(profile) = load_profile(guild, uid).await else {
      toast("Could not read this profile");
      return;
   };
   STATE.with_borrow_mut(|state| {
      if let Some(page) = state.page.as_mut() {
         page.show_profile(&profile);
         page.profile = Some(profile);
      }
   });
}

struct WhosWatching;

#[sunbird_sdk::plugin(
   grants: [gateway],
   description: "Shows who is watching your stream: spectator count beside your name, a panel above your account, and a spectator page",
   version: "1.0.0",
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
         Event::Press => press(tag).await,
         _ => {},
      }
   }
}

async fn load_shown(guild: Option<u64>, viewers: &[u64]) -> Vec<Shown> {
   let mut out = Vec::with_capacity(viewers.len());
   for &uid in viewers {
      let user = load_user(uid).await.unwrap_or(UserInfo {
         id: uid,
         ..UserInfo::default()
      });
      let nick = match guild {
         Some(guild) => load_member_nick(guild, uid).await,
         None => None,
      };
      let name = nick
         .filter(|nick| !nick.is_empty())
         .unwrap_or_else(|| user.shown_name());
      out.push(Shown { user, name });
   }
   out
}

async fn load_user_doc(uid: u64) -> Option<Value> {
   let cell = rows(format!("SELECT v FROM users WHERE k = '{}'", key(uid)))
      .await
      .into_iter()
      .next()?
      .into_iter()
      .next()?;
   Value::parse(cell_text(&cell)?)
}

async fn load_user(uid: u64) -> Option<UserInfo> {
   let doc = load_user_doc(uid).await?;
   parse_user(&doc)
}

async fn load_member_nick(guild: u64, uid: u64) -> Option<String> {
   let cell = rows(format!(
      "SELECT v FROM members WHERE k = '{}:{}'",
      key(guild),
      key(uid)
   ))
   .await
   .into_iter()
   .next()?
   .into_iter()
   .next()?;
   let doc = Value::parse(cell_text(&cell)?)?;
   text_of(&doc, "nick")
}

async fn load_profile(guild: Option<u64>, uid: u64) -> Option<Profile> {
   let doc = load_user_doc(uid).await?;
   let user = parse_user(&doc)?;
   let banner = text_of(&doc, "banner").filter(|hash| !hash.is_empty());

   let (joined, held) = match guild {
      Some(guild) => {
         match rows(format!(
            "SELECT v FROM members WHERE k = '{}:{}'",
            key(guild),
            key(uid)
         ))
         .await
         .into_iter()
         .next()
         .and_then(|row| row.into_iter().next())
         .and_then(|cell| cell_text(&cell).and_then(Value::parse))
         {
            Some(member) => {
               let joined = text_of(&member, "joined_at").and_then(|text| iso_ms(&text));
               let held = member
                  .get("roles")
                  .map(|list| {
                     list.items()
                        .iter()
                        .filter_map(|role| role.text())
                        .collect::<Vec<String>>()
                  })
                  .unwrap_or_default();
               (joined, held)
            },
            None => (None, Vec::new()),
         }
      },
      None => (None, Vec::new()),
   };

   let mut roles = Vec::new();
   if let Some(guild) = guild
      && !held.is_empty()
   {
      let guild_doc = rows(format!("SELECT v FROM guilds WHERE k = '{}'", key(guild)))
         .await
         .into_iter()
         .next()
         .and_then(|row| row.into_iter().next())
         .and_then(|cell| cell_text(&cell).and_then(Value::parse));
      if let Some(doc) = guild_doc {
         let everyone = guild.to_string();
         if let Some(list) = doc.get("roles") {
            for role in list.items() {
               let Some(id) = text_of(&role, "id") else {
                  continue;
               };
               if id == everyone || !held.iter().any(|mine| *mine == id) {
                  continue;
               }
               if let Some(name) = text_of(&role, "name") {
                  roles.push(name);
               }
            }
         }
      }
   }

   let memberships = load_memberships().await;
   let guilds = load_guilds().await;
   let mut shared = Vec::new();
   if let Some(in_guilds) = memberships.get(&uid) {
      for gid in in_guilds {
         if Some(*gid) == guild {
            continue;
         }
         let Some((name, icon)) = guilds.get(gid) else {
            continue;
         };
         shared.push(GuildRef {
            name: name.clone(),
            icon: icon
               .as_deref()
               .map(|hash| round(&icon_url(*gid, hash, 64), 64)),
         });
      }
      shared.sort_by(|a, b| soft_cmp(&a.name, &b.name));
   }

   Some(Profile {
      user,
      banner,
      created: (uid >> 22) + 1_420_070_400_000,
      joined,
      roles,
      shared,
   })
}

fn profile_view(profile: &Profile, out: &mut Vec<Node>) {
   let user = &profile.user;
   if let Some(top) = row_node() {
      add_node(&top, ghost("Back", BACK_TAG));
      add_node(&top, text_node("Profile", TextStyle::Muted));
      out.push(top);
   }
   if let Some(hash) = profile.banner.as_deref() {
      add(out, image_node(&banner_url(user.id, hash), 480, 270));
   }
   if let Some(header) = row_node() {
      add_node(
         &header,
         image_node(&round_avatar(user.id, user.avatar.as_deref(), 256), 96, 96),
      );
      if let Some(titles) = node(
         next_tag(),
         Component::Column(stack(Space::Xs, Align::Start, false)),
      ) {
         add_node(&titles, text_node(&user.shown_name(), TextStyle::Heading));
         if !user.username.is_empty() {
            add_node(&titles, text_node(&format!("@{}", user.username), TextStyle::Muted));
         }
         header.insert(&titles, None);
      }
      out.push(header);
   }
   let mut fields = Vec::new();
   field(
      &mut fields,
      "Star",
      "User ID",
      text_node(&user.id.to_string(), TextStyle::Body),
   );
   field(
      &mut fields,
      "Calendar",
      "Account Created",
      text_node(&format_time(profile.created), TextStyle::Body),
   );
   if let Some(joined) = profile.joined {
      field(
         &mut fields,
         "Clock",
         "Joined Server",
         text_node(&format_time(joined), TextStyle::Body),
      );
   }
   if profile.joined.is_some() || !profile.roles.is_empty() {
      field(
         &mut fields,
         "Tags",
         "Roles",
         text_node(&profile.roles.len().to_string(), TextStyle::Body),
      );
   }
   if let Some(grid) = node(
      next_tag(),
      Component::Scroll(Scroll {
         max_height: None,
         columns:    2,
      }),
   ) {
      for item in &fields {
         grid.insert(item, None);
      }
      out.push(grid);
   }
   if !profile.roles.is_empty() {
      if let Some(block) = node(
         next_tag(),
         Component::Column(stack(Space::Xs, Align::Start, false)),
      ) {
         if let Some(head) = row_node() {
            add_node(&head, icon_node("Tag"));
            add_node(&head, text_node("Roles in this server", TextStyle::Label));
            block.insert(&head, None);
         }
         add_node(&block, text_node(&profile.roles.join(", "), TextStyle::Body));
         out.push(block);
      }
   }
   if !profile.shared.is_empty() {
      if let Some(block) = node(
         next_tag(),
         Component::Column(stack(Space::Xs, Align::Start, false)),
      ) {
         if let Some(head) = row_node() {
            add_node(&head, icon_node("GlobeEarth"));
            add_node(
               &head,
               text_node(
                  &format!("Servers you share ({})", profile.shared.len()),
                  TextStyle::Label,
               ),
            );
            block.insert(&head, None);
         }
         for guild in &profile.shared {
            let Some(row) = row_node() else {
               continue;
            };
            match &guild.icon {
               Some(url) => add_node(&row, image_node(url, 20, 20)),
               None => add_node(&row, text_node(&acronym(&guild.name), TextStyle::Muted)),
            }
            add_node(&row, text_node(&guild.name, TextStyle::Body));
            block.insert(&row, None);
         }
         out.push(block);
      }
   }
}

fn field(out: &mut Vec<Node>, icon: &str, label: &str, value: Option<Node>) {
   let Some(column) = node(
      next_tag(),
      Component::Column(stack(Space::Xs, Align::Start, false)),
   ) else {
      return;
   };
   let head = row_node();
   if let Some(head) = &head {
      add_node(head, icon_node(icon));
      add_node(head, text_node(label, TextStyle::Label));
      column.insert(head, None);
   }
   if let Some(value) = value {
      column.insert(&value, None);
   }
   out.push(column);
}

fn soft_cmp(a: &str, b: &str) -> Ordering {
   a.to_lowercase().cmp(&b.to_lowercase())
}

fn acronym(name: &str) -> String {
   let words: Vec<&str> = name
      .split(|c: char| !c.is_alphanumeric())
      .filter(|word| !word.is_empty())
      .collect();
   match words.as_slice() {
      [] => "?".to_owned(),
      [only] => only.chars().take(2).flat_map(char::to_uppercase).collect(),
      many => many
         .iter()
         .take(3)
         .filter_map(|word| word.chars().next())
         .flat_map(char::to_uppercase)
         .collect(),
   }
}

fn format_time(ms: u64) -> String {
   let secs = (ms / 1000) as i64;
   let days = secs.div_euclid(86_400);
   let rem = secs.rem_euclid(86_400);
   let (year, month, day) = civil_from_days(days);
   format!(
      "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
      rem / 3600,
      (rem % 3600) / 60
   )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
   let z = days + 719_468;
   let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
   let doe = z - era * 146_097;
   let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
   let y = yoe + era * 400;
   let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
   let mp = (5 * doy + 2) / 153;
   let d = doy - (153 * mp + 2) / 5 + 1;
   let m = if mp < 10 { mp + 3 } else { mp - 9 };
   let year = if m <= 2 { y + 1 } else { y };
   (year, m as u32, d as u32)
}

fn icon_url(guild: u64, hash: &str, size: u32) -> String {
   let ext = if hash.starts_with("a_") { "gif" } else { "png" };
   format!("https://cdn.discordapp.com/icons/{guild}/{hash}.{ext}?size={size}")
}

fn banner_url(id: u64, hash: &str) -> String {
   let ext = if hash.starts_with("a_") { "gif" } else { "png" };
   format!("https://cdn.discordapp.com/banners/{id}/{hash}.{ext}?size=1024")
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

fn icon_node(name: &str) -> Option<Node> {
   node(next_tag(), Component::Icon(Icon::Mana(name.to_owned())))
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

fn row_node() -> Option<Node> {
   node(
      next_tag(),
      Component::Row(stack(Space::Sm, Align::Center, false)),
   )
}

fn ghost(label: &str, tag: u32) -> Option<Node> {
   node(
      tag,
      Component::Button(Button {
         label: label.to_owned(),
         icon: None,
         style: ButtonStyle::Ghost,
         active: false,
         disabled: false,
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

fn parse_user(value: &Value) -> Option<UserInfo> {
   Some(UserInfo {
      id:          number_of(value, "id")?,
      username:    text_of(value, "username").unwrap_or_default(),
      global_name: text_of(value, "global_name"),
      avatar:      text_of(value, "avatar"),
   })
}

async fn load_memberships() -> HashMap<u64, Vec<u64>> {
   let mut memberships: HashMap<u64, Vec<u64>> = HashMap::new();
   for row in rows("SELECT k FROM members".to_owned()).await {
      let Some(key) = row.first().and_then(cell_text) else {
         continue;
      };
      let Some((guild, user)) = key.split_once(':') else {
         continue;
      };
      let (Ok(guild), Ok(user)) = (guild.parse::<u64>(), user.parse::<u64>()) else {
         continue;
      };
      memberships.entry(user).or_default().push(guild);
   }
   memberships
}

async fn load_guilds() -> HashMap<u64, (String, Option<String>)> {
   let mut guilds = HashMap::new();
   for row in rows("SELECT v FROM guilds".to_owned()).await {
      let Some(text) = row.first().and_then(cell_text) else {
         continue;
      };
      let Some(document) = Value::parse(text) else {
         continue;
      };
      let Some(properties) = document.get("properties") else {
         continue;
      };
      let Some(id) = number_of(&properties, "id") else {
         continue;
      };
      let name = text_of(&properties, "name").unwrap_or_else(|| format!("Server {id}"));
      guilds.insert(id, (name, text_of(&properties, "icon")));
   }
   guilds
}

fn iso_ms(text: &str) -> Option<u64> {
   if text.len() < 19 {
      return None;
   }
   let field = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
   let year = field(0..4)?;
   let month = field(5..7)?;
   let day = field(8..10)?;
   let hour = field(11..13)?;
   let minute = field(14..16)?;
   let second = field(17..19)?;
   let mut secs = days_from_civil(year, month, day) * 86_400 + hour * 3600 + minute * 60 + second;
   let rest = text.get(19..).unwrap_or_default();
   if let Some(sign) = rest.chars().next().filter(|c| *c == '+' || *c == '-') {
      let offset = rest.get(1..6)?;
      let oh = offset.get(0..2)?.parse::<i64>().ok()?;
      let om = offset.get(3..5)?.parse::<i64>().ok()?;
      let delta = oh * 3600 + om * 60;
      secs -= if sign == '+' { delta } else { -delta };
   }
   u64::try_from(secs).ok().map(|secs| secs * 1000)
}

fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
   let y = if month <= 2 { year - 1 } else { year };
   let era = if y >= 0 { y } else { y - 399 } / 400;
   let yoe = y - era * 400;
   let mp = if month > 2 { month - 3 } else { month + 9 };
   let doy = (153 * mp + 2) / 5 + day - 1;
   let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
   era * 146_097 + doe - 719_468
}

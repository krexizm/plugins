//! Server Info for Sunbird: view info about a server, and see the friends,
//! blocked, ignored and mutual users in it.
//! Port of Equicord's serverInfo plugin (Ven, Nuckyz, Z1xus) to Sunbird's wasm
//! API. Reads Phoenix's own cache through `stores.sql`, the same data the
//! client's stores hold.

use std::{
   cell::{
      Cell,
      RefCell,
   },
   cmp::Ordering,
   collections::{
      HashMap,
      HashSet,
   },
};

use exports::sunbird::plugin::ui_handler::Event;
use sunbird::plugin::{
   host::current_user,
   json::Value,
   log::{
      Level,
      write,
   },
   stores::{
      Cell as SqlCell,
      sql,
   },
   storage,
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
      Image,
      MenuTarget,
      MessageAction,
      Mounted,
      Node,
      Scroll,
      Space,
      Stack,
      Text,
      TextStyle,
      add_menu_action,
      copy,
      open_page,
      open_url,
      toast,
   },
};

/// The guild context menu row.
const MENU_TAG: u32 = 0;
/// The dialog root, which hears `dismissed` when it is closed.
const ROOT_TAG: u32 = 1;
/// One tag per tab button, in display order.
const TAB_BASE: u32 = 0x10;
/// Buttons on the Server Info tab that open a picture in the browser.
const OPEN_ICON: u32 = 0x20;
const OPEN_BANNER: u32 = 0x21;
const OPEN_OWNER: u32 = 0x22;
const COPY_VANITY: u32 = 0x23;
const BACK: u32 = 0x24;

const TAB_COUNT: usize = 5;
const TAB_INFO: usize = 0;
const TAB_FRIENDS: usize = 1;
const TAB_MUTUAL: usize = 2;
const TAB_BLOCKED: usize = 3;
const TAB_IGNORED: usize = 4;

const VERIFICATION: [&str; 5] = ["None", "Low", "Medium", "High", "Highest"];

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Choice)]
enum Sorting {
   #[choice(value = "username", label = "Username")]
   Username,
   #[choice(value = "displayname", label = "Display Name")]
   DisplayName,
   #[choice(value = "none", label = "Don't Sort")]
   Unsorted,
}

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "sorting",
      title = "Sorting",
      description = "Username or if applicable Display Name",
      default = Sorting::DisplayName
   )]
   sorting: Sorting,
}

thread_local! {
   /// Dropping an `Action` takes its row out of the menu, so it stays here.
   static KEPT: RefCell<Vec<Action>> = const { RefCell::new(Vec::new()) };
   /// The open dialog, with the handles its buttons and tabs act on.
   static MODAL: RefCell<Option<Modal>> = const { RefCell::new(None) };
   /// The user whose profile each name button opens, by tag.
   static USER_TAGS: RefCell<HashMap<u32, u64>> = RefCell::new(HashMap::new());
   static NEXT_TAG: Cell<u32> = const { Cell::new(0x100) };
}

struct ServerInfo;

#[sunbird_sdk::plugin(
   grants: [gateway],
   description: "Allows you to view info about a server, and see friends, blocked and ignored users in it",
   version: "1.5.0",
   author: "krexizm",
   settings: Options
)]
impl Plugin for ServerInfo {
   async fn init() -> Result<(), String> {
      // Phones have no context menus and refuse this row.
      let action = add_menu_action(MENU_TAG, MenuTarget::Guild, &row()).map_err(|err| err.name())?;
      KEPT.with_borrow_mut(|kept| kept.push(action));
      let _ = storage::set("status", r#"{"menu":true}"#);
      Ok(())
   }

   async fn ui_event(tag: u32, event: Event, _place: Place) {
      match event {
         Event::Dismissed if tag == ROOT_TAG => {
            let old = MODAL.with_borrow_mut(Option::take);
            drop(old);
         },
         Event::Press => press(tag).await,
         _ => {},
      }
   }

   fn menu_action_visible(_tag: u32, target: MenuTarget, _id: u64) -> bool {
      matches!(target, MenuTarget::Guild)
   }

   async fn menu_action(_tag: u32, _child: Option<u32>, target: MenuTarget, id: u64) {
      if matches!(target, MenuTarget::Guild) {
         open(id).await;
      }
   }

   async fn setting_changed(key: OptionsKey, options: Options) {
      if key != OptionsKey::Sorting {
         return;
      }
      MODAL.with_borrow_mut(|slot| {
         if let Some(modal) = slot.as_mut() {
            modal.set_sorting(options.sorting);
         }
      });
   }
}

fn row() -> MessageAction {
   MessageAction {
      row:         Choice {
         label:  "Server Info".to_owned(),
         icon:   None,
         danger: false,
      },
      priority:    0,
      conditional: false,
      children:    Vec::new(),
   }
}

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

struct GuildRef {
   name: String,
   icon: Option<String>,
}

#[derive(Default, Clone)]
struct Server {
   id:           u64,
   name:         String,
   description:  Option<String>,
   icon:         Option<String>,
   banner:       Option<String>,
   owner_id:     Option<u64>,
   joined_at:    Option<u64>,
   vanity:       Option<String>,
   locale:       Option<String>,
   verification: u64,
   boosts:       u64,
   tier:         u64,
   channels:     u64,
   roles:        u64,
}

/// A user's profile shown in place of the tab content, loaded from the cache.
struct Profile {
   user:    UserInfo,
   banner:  Option<String>,
   created: u64,
   joined:  Option<u64>,
   roles:   Vec<String>,
   shared:  Vec<GuildRef>,
}

struct Modal {
   server:   Server,
   owner:    Option<UserInfo>,
   friends:  Vec<UserInfo>,
   blocked:  Vec<UserInfo>,
   ignored:  Vec<UserInfo>,
   mutual:   Vec<(UserInfo, Vec<GuildRef>)>,
   sorting:  Sorting,
   tab:      usize,
   profile:  Option<Profile>,
   content:  Node,
   children: Vec<Node>,
   tabs:     Vec<Node>,
   _mounted: Mounted,
}

async fn open(id: u64) {
   let Some(server) = load_server(id).await else {
      toast("Could not read this server");
      return;
   };
   let sorting = Options::load().sorting;
   let rels = load_relationships().await;
   let users = load_users().await;
   let members = guild_members(id).await;
   let member_set: HashSet<u64> = members.iter().copied().collect();
   let me = current_user();

   let list_of = |ids: &[u64], sorting: Sorting| {
      let mut users: Vec<UserInfo> = ids
         .iter()
         .filter(|uid| member_set.contains(uid))
         .filter_map(|uid| users.get(uid).cloned())
         .collect();
      users.sort_by(|a, b| by_name(a, b, sorting));
      users
   };
   let friends = list_of(&rels.friends, sorting);
   let blocked = list_of(&rels.blocked, sorting);
   let ignored = list_of(&rels.ignored, sorting);

   let mut mutual: Vec<(UserInfo, Vec<GuildRef>)> = Vec::new();
   if me.is_some() {
      let memberships = load_memberships().await;
      let guilds = load_guilds().await;
      for uid in &members {
         if Some(*uid) == me {
            continue;
         }
         let Some(in_guilds) = memberships.get(uid) else {
            continue;
         };
         if in_guilds.len() <= 1 {
            continue;
         }
         let Some(user) = users.get(uid) else {
            continue;
         };
         let refs = in_guilds
            .iter()
            .filter_map(|gid| {
               let (name, icon) = guilds.get(gid)?;
               Some(GuildRef {
                  name: name.clone(),
                  icon: icon
                     .as_deref()
                     .map(|hash| round(&icon_url(*gid, hash, 64), 64)),
               })
            })
            .collect();
         mutual.push((user.clone(), refs));
      }
      mutual.sort_by(|a, b| {
         by_name(&a.0, &b.0, sorting).then_with(|| b.1.len().cmp(&a.1.len()))
      });
   }

   let owner = server.owner_id.map(|owner_id| {
      users.get(&owner_id).cloned().unwrap_or(UserInfo {
         id: owner_id,
         ..UserInfo::default()
      })
   });

   let Some(root) = node(
      ROOT_TAG,
      Component::Column(stack(Space::Md, Align::Stretch, false)),
   ) else {
      toast("Could not show this server");
      return;
   };
   build_header(&root, &server);
   let tabs = build_tabs(
      &root,
      &friends.len(),
      &mutual.len(),
      &blocked.len(),
      &ignored.len(),
   );
   let content = match node(
      next_tag(),
      Component::Column(stack(Space::Sm, Align::Start, false)),
   ) {
      Some(content) => content,
      None => return,
   };
   root.insert(&content, None);

   let mounted = match open_page("Server Info", &root) {
      Ok(mounted) => mounted,
      Err(_) => {
         toast("Could not show this server");
         return;
      },
   };
   let mut modal = Modal {
      server,
      owner,
      friends,
      blocked,
      ignored,
      mutual,
      sorting,
      tab: TAB_INFO,
      profile: None,
      content,
      children: Vec::new(),
      tabs,
      _mounted: mounted,
   };
   modal.rebuild();
   let old = MODAL.with_borrow_mut(|slot| slot.replace(modal));
   drop(old);
}

async fn press(tag: u32) {
   let user = USER_TAGS.with_borrow(|users| users.get(&tag).copied());
   if let Some(user) = user {
      open_profile(user).await;
      return;
   }
   if tag == BACK {
      MODAL.with_borrow_mut(|slot| {
         if let Some(modal) = slot.as_mut() {
            modal.profile = None;
            modal.rebuild();
         }
      });
      return;
   }
   if (TAB_BASE as usize..TAB_BASE as usize + TAB_COUNT).contains(&(tag as usize)) {
      let tab = (tag - TAB_BASE) as usize;
      MODAL.with_borrow_mut(|slot| {
         if let Some(modal) = slot.as_mut() {
            modal.set_tab(tab);
         }
      });
      return;
   }
   let act = MODAL.with_borrow(|slot| {
      let modal = slot.as_ref()?;
      let server = &modal.server;
      Some(match tag {
         OPEN_ICON => server.icon.as_deref().map(|hash| icon_url(server.id, hash, 512)),
         OPEN_BANNER => server.banner.as_deref().map(|hash| banner_url(server.id, hash)),
         OPEN_OWNER => modal
            .owner
            .as_ref()
            .map(|owner| avatar_url(owner.id, owner.avatar.as_deref(), 512)),
         COPY_VANITY => server
            .vanity
            .as_deref()
            .map(|code| format!("https://discord.gg/{code}")),
         _ => None,
      })
   });
   let Some(link) = act.flatten() else {
      return;
   };
   if tag == COPY_VANITY {
      copy(&link);
      toast("Copied the vanity link");
   } else if open_url(&link).is_err() {
      toast("Could not open a browser for this picture");
   }
}

impl Modal {
   fn tab_label(&self, tab: usize) -> String {
      match tab {
         TAB_INFO => "Server Info".to_owned(),
         TAB_FRIENDS => format!("Friends ({})", self.friends.len()),
         TAB_MUTUAL => format!("Mutual Users ({})", self.mutual.len()),
         TAB_BLOCKED => format!("Blocked Users ({})", self.blocked.len()),
         _ => format!("Ignored Users ({})", self.ignored.len()),
      }
   }

   fn set_tab(&mut self, tab: usize) {
      if tab >= TAB_COUNT || (tab == self.tab && self.profile.is_none()) {
         return;
      }
      self.tab = tab;
      self.profile = None;
      for (index, button) in self.tabs.iter().enumerate() {
         let _ = button.update(&Component::Button(tab_button(
            &self.tab_label(index),
            index,
            self.tab == index,
         )));
      }
      self.rebuild();
   }

   fn set_sorting(&mut self, sorting: Sorting) {
      self.sorting = sorting;
      self.friends.sort_by(|a, b| by_name(a, b, sorting));
      self.blocked.sort_by(|a, b| by_name(a, b, sorting));
      self.ignored.sort_by(|a, b| by_name(a, b, sorting));
      self.mutual
         .sort_by(|a, b| by_name(&a.0, &b.0, sorting).then_with(|| b.1.len().cmp(&a.1.len())));
      self.rebuild();
   }

   fn set_profile(&mut self, profile: Profile) {
      self.profile = Some(profile);
      self.rebuild();
   }

   fn rebuild(&mut self) {
      USER_TAGS.with_borrow_mut(|users| users.clear());
      for child in self.children.drain(..) {
         self.content.remove(&child);
      }
      let mut out = Vec::new();
      if let Some(profile) = &self.profile {
         self.profile_view(profile, &mut out);
      } else {
         match self.tab {
            TAB_INFO => self.info_tab(&mut out),
            TAB_FRIENDS | TAB_BLOCKED | TAB_IGNORED => self.user_tab(&mut out),
            TAB_MUTUAL => self.mutual_tab(&mut out),
            _ => {},
         }
      }
      for child in &out {
         self.content.insert(child, None);
      }
      self.children = out;
   }

   fn profile_view(&self, profile: &Profile, out: &mut Vec<Node>) {
      let user = &profile.user;
      if let Some(top) = row_node() {
         add_node(&top, ghost("Back", BACK));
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
      let joined = profile
         .joined
         .map(format_time)
         .unwrap_or_else(|| "-".to_owned());
      let mut fields = Vec::new();
      self.field(
         &mut fields,
         "Star",
         "User ID",
         text_node(&user.id.to_string(), TextStyle::Body),
      );
      self.field(
         &mut fields,
         "Calendar",
         "Account Created",
         text_node(&format_time(profile.created), TextStyle::Body),
      );
      self.field(
         &mut fields,
         "Clock",
         "Joined Server",
         text_node(&joined, TextStyle::Body),
      );
      self.field(
         &mut fields,
         "Tags",
         "Roles",
         text_node(&profile.roles.len().to_string(), TextStyle::Body),
      );
      if let Some(grid) = node(
         next_tag(),
         Component::Scroll(Scroll {
            max_height: None,
            columns:    2,
         }),
      ) {
         for field in &fields {
            grid.insert(field, None);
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

   fn info_tab(&self, out: &mut Vec<Node>) {
      let server = &self.server;

      let owner = self.owner.as_ref().and_then(|owner| {
         let row = row_node()?;
         add_node(
            &row,
            image_node(&round_avatar(owner.id, owner.avatar.as_deref(), 64), 28, 28),
         );
         add_node(&row, profile_button(owner));
         add_node(&row, ghost("Open avatar", OPEN_OWNER));
         Some(row)
      });

      let created = (server.id >> 22) + 1_420_070_400_000;
      let joined = server
         .joined_at
         .map(|ms| format_time(ms))
         .unwrap_or_else(|| "-".to_owned());
      let vanity = match server.vanity.as_deref() {
         Some(code) => ghost(&format!("discord.gg/{code}"), COPY_VANITY),
         None => text_node("-", TextStyle::Body),
      };
      let locale = server.locale.clone().unwrap_or_else(|| "-".to_owned());
      let verification = VERIFICATION
         .get(server.verification as usize)
         .copied()
         .unwrap_or("?");
      let channels = if server.channels == 0 {
         "?".to_owned()
      } else {
         server.channels.to_string()
      };

      let mut fields = Vec::new();
      self.field(&mut fields, "Crown", "Server Owner", owner);
      self.field(
         &mut fields,
         "Calendar",
         "Created At",
         text_node(&format_time(created), TextStyle::Body),
      );
      self.field(
         &mut fields,
         "Clock",
         "Joined At",
         text_node(&joined, TextStyle::Body),
      );
      self.field(&mut fields, "Link", "Vanity Link", vanity);
      self.field(
         &mut fields,
         "GlobeEarth",
         "Preferred Locale",
         text_node(&locale, TextStyle::Body),
      );
      self.field(
         &mut fields,
         "Shield",
         "Verification Level",
         text_node(verification, TextStyle::Body),
      );
      self.field(
         &mut fields,
         "BoostGem",
         "Server Boosts",
         text_node(
            &format!("{} (Level {})", server.boosts, server.tier),
            TextStyle::Body,
         ),
      );
      self.field(&mut fields, "Channel", "Channels", text_node(&channels, TextStyle::Body));
      self.field(
         &mut fields,
         "Tags",
         "Roles",
         text_node(&server.roles.to_string(), TextStyle::Body),
      );

      if let Some(grid) = node(
         next_tag(),
         Component::Scroll(Scroll {
            max_height: None,
            columns:    2,
         }),
      ) {
         for field in &fields {
            grid.insert(field, None);
         }
         out.push(grid);
      }
   }

   fn field(&self, out: &mut Vec<Node>, icon: &str, label: &str, value: Option<Node>) {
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

   fn user_tab(&self, out: &mut Vec<Node>) {
      let (users, empty) = match self.tab {
         TAB_FRIENDS => (&self.friends, "No friends in this server"),
         TAB_BLOCKED => (&self.blocked, "No blocked users in this server"),
         _ => (&self.ignored, "No ignored users in this server"),
      };
      if users.is_empty() {
         add(out, text_node(empty, TextStyle::Muted));
         return;
      }
      for user in users {
         add(out, user_row(user));
      }
   }

   fn mutual_tab(&self, out: &mut Vec<Node>) {
      if self.mutual.is_empty() {
         add(out, text_node("No mutual users in this server", TextStyle::Muted));
         return;
      }
      for (user, guilds) in &self.mutual {
         let Some(row) = row_node() else {
            continue;
         };
         add_node(
            &row,
            image_node(&round_avatar(user.id, user.avatar.as_deref(), 64), 24, 24),
         );
         add_node(&row, profile_button(user));
         for guild in guilds.iter().take(3) {
            match &guild.icon {
               Some(url) => add_node(&row, image_node(url, 20, 20)),
               None => add_node(&row, text_node(&acronym(&guild.name), TextStyle::Muted)),
            }
         }
         if guilds.len() > 3 {
            add_node(&row, text_node(&format!("+{}", guilds.len() - 3), TextStyle::Muted));
         }
         out.push(row);
      }
   }
}

fn user_row(user: &UserInfo) -> Option<Node> {
   let row = row_node()?;
   add_node(
      &row,
      image_node(&round_avatar(user.id, user.avatar.as_deref(), 64), 24, 24),
   );
   add_node(&row, profile_button(user));
   Some(row)
}

/// The name as a ghost button that opens the user's profile page in the app.
fn profile_button(user: &UserInfo) -> Option<Node> {
   let tag = next_tag();
   USER_TAGS.with_borrow_mut(|users| {
      users.insert(tag, user.id);
   });
   ghost(&user.shown_name(), tag)
}

fn build_header(root: &Node, server: &Server) {
   if let Some(hash) = server.banner.as_deref() {
      add_node(root, image_node(&banner_url(server.id, hash), 480, 270));
   }
   let Some(header) = row_node() else {
      return;
   };
   if let Some(hash) = server.icon.as_deref() {
      add_node(
         &header,
         image_node(&round(&icon_url(server.id, hash, 128), 128), 64, 64),
      );
   } else {
      add_node(&header, text_node(&acronym(&server.name), TextStyle::Heading));
   }
   let Some(titles) = node(
      next_tag(),
      Component::Column(stack(Space::Xs, Align::Start, false)),
   ) else {
      return;
   };
   add_node(&titles, text_node(&server.name, TextStyle::Heading));
   if let Some(description) = &server.description {
      if !description.is_empty() {
         add_node(&titles, text_node(description, TextStyle::Muted));
      }
   }
   if server.icon.is_some() || server.banner.is_some() {
      let actions = row_node();
      if let Some(actions) = &actions {
         if server.icon.is_some() {
            if let Some(button) = ghost("Open icon", OPEN_ICON) {
               actions.insert(&button, None);
            }
         }
         if server.banner.is_some() {
            if let Some(button) = ghost("Open banner", OPEN_BANNER) {
               actions.insert(&button, None);
            }
         }
      }
      if let Some(actions) = actions {
         titles.insert(&actions, None);
      }
   }
   header.insert(&titles, None);
   root.insert(&header, None);
}

fn build_tabs(
   root: &Node,
   friends: &usize,
   mutual: &usize,
   blocked: &usize,
   ignored: &usize,
) -> Vec<Node> {
   let labels = [
      "Server Info".to_owned(),
      format!("Friends ({friends})"),
      format!("Mutual Users ({mutual})"),
      format!("Blocked Users ({blocked})"),
      format!("Ignored Users ({ignored})"),
   ];
   let Some(row) = row_node() else {
      return Vec::new();
   };
   let mut tabs = Vec::new();
   for (index, label) in labels.iter().enumerate() {
      if let Some(button) = node(
         TAB_BASE + index as u32,
         Component::Button(tab_button(label, index, index == TAB_INFO)),
      ) {
         row.insert(&button, None);
         tabs.push(button);
      }
   }
   root.insert(&row, None);
   tabs
}

fn tab_button(label: &str, _index: usize, active: bool) -> Button {
   Button {
      label: label.to_owned(),
      icon: None,
      style: ButtonStyle::Secondary,
      active,
      disabled: false,
   }
}

fn by_name(a: &UserInfo, b: &UserInfo, sorting: Sorting) -> Ordering {
   match sorting {
      Sorting::Username => soft_cmp(&a.username, &b.username),
      Sorting::DisplayName => {
         let b_name = b.global_name.as_deref().unwrap_or(&b.username);
         let first = match a.global_name.as_deref() {
            Some(name) => soft_cmp(name, b_name),
            None => soft_cmp(&a.username, b_name),
         };
         first.then_with(|| soft_cmp(&a.username, b_name))
      },
      Sorting::Unsorted => Ordering::Equal,
   }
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

/// Howard Hinnant's days-from-civil inverse: days since 1970-01-01 to (y, m, d).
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

fn banner_url(guild: u64, hash: &str) -> String {
   let ext = if hash.starts_with("a_") { "gif" } else { "png" };
   format!("https://cdn.discordapp.com/banners/{guild}/{hash}.{ext}?size=1024")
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
      Component::Row(stack(Space::Sm, Align::Center, true)),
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
         write(Level::Warn, &format!("server-info: {err}"));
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

async fn load_server(id: u64) -> Option<Server> {
   let query = format!("SELECT v FROM guilds WHERE k = '{}'", key(id));
   let row = rows(query).await.into_iter().next()?;
   let document = Value::parse(cell_text(row.first()?)?)?;
   let properties = document.get("properties")?;
   let roles = document.get("roles").map(|list| list.items().len()).unwrap_or(0);
   let mut channels = 0u64;
   let channel_rows = rows(format!(
      "SELECT v FROM channels WHERE k LIKE '{}:%'",
      key(id)
   ))
   .await;
   for row in channel_rows {
      let Some(text) = row.first().and_then(cell_text) else {
         continue;
      };
      let Some(channel) = Value::parse(text) else {
         continue;
      };
      // Categories are not channels; the client counts the rest.
      if number_of(&channel, "type") != Some(4) {
         channels += 1;
      }
   }
   let has_description = text_of(&properties, "description").filter(|text| !text.is_empty());
   Some(Server {
      id,
      name: text_of(&properties, "name").unwrap_or_else(|| format!("Server {id}")),
      description: has_description,
      icon: text_of(&properties, "icon"),
      banner: text_of(&properties, "banner"),
      owner_id: number_of(&properties, "owner_id"),
      joined_at: number_of(&document, "joined_at_ms"),
      vanity: text_of(&properties, "vanity_url_code").filter(|text| !text.is_empty()),
      locale: text_of(&properties, "preferred_locale").filter(|text| !text.is_empty()),
      verification: number_of(&properties, "verification_level").unwrap_or(0),
      boosts: number_of(&properties, "premium_subscription_count").unwrap_or(0),
      tier: number_of(&properties, "premium_tier").unwrap_or(0),
      channels,
      roles: roles.saturating_sub(1) as u64,
   })
}

#[derive(Default)]
struct Relationships {
   friends: Vec<u64>,
   blocked: Vec<u64>,
   ignored: Vec<u64>,
}

async fn load_relationships() -> Relationships {
   let mut rels = Relationships::default();
   for row in rows("SELECT v FROM relationships".to_owned()).await {
      let Some(text) = row.first().and_then(cell_text) else {
         continue;
      };
      let Some(value) = Value::parse(text) else {
         continue;
      };
      let Some(id) = number_of(&value, "id") else {
         continue;
      };
      match number_of(&value, "type").unwrap_or(0) {
         1 => rels.friends.push(id),
         2 => rels.blocked.push(id),
         _ => {},
      }
      if value
         .get("user_ignored")
         .and_then(|flag| flag.boolean())
         .unwrap_or(false)
      {
         rels.ignored.push(id);
      }
   }
   rels
}

async fn load_users() -> HashMap<u64, UserInfo> {
   let mut users = HashMap::new();
   for row in rows("SELECT v FROM users".to_owned()).await {
      let Some(text) = row.first().and_then(cell_text) else {
         continue;
      };
      let Some(value) = Value::parse(text) else {
         continue;
      };
      if let Some(user) = parse_user(&value) {
         users.insert(user.id, user);
      }
   }
   users
}

async fn guild_members(id: u64) -> Vec<u64> {
   let query = format!("SELECT k FROM members WHERE k LIKE '{}:%'", key(id));
   rows(query)
      .await
      .iter()
      .filter_map(|row| {
         let key = row.first().and_then(cell_text)?;
         key.rsplit(':').next()?.parse().ok()
      })
      .collect()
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

async fn open_profile(uid: u64) {
   let Some(guild) = MODAL.with_borrow(|slot| slot.as_ref().map(|modal| modal.server.id)) else {
      return;
   };
   let Some(profile) = load_profile(guild, uid).await else {
      toast("Could not read this profile");
      return;
   };
   MODAL.with_borrow_mut(|slot| {
      if let Some(modal) = slot.as_mut() {
         modal.set_profile(profile);
      }
   });
}

async fn load_profile(guild: u64, uid: u64) -> Option<Profile> {
   let user_text = rows(format!("SELECT v FROM users WHERE k = '{}'", key(uid)))
      .await
      .into_iter()
      .next()?
      .into_iter()
      .next()?;
   let user_doc = Value::parse(cell_text(&user_text)?)?;
   let user = parse_user(&user_doc)?;
   let banner = text_of(&user_doc, "banner").filter(|hash| !hash.is_empty());

   let (joined, held) = match rows(format!(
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
   };

   let mut roles = Vec::new();
   if !held.is_empty() {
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
         if *gid == guild {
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

/// Milliseconds since the epoch from a Discord ISO timestamp, like
/// `2026-12-12T10:14:15.610000+00:00`.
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

/// Howard Hinnant's days-from-civil: (y, m, d) to days since 1970-01-01.
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
   let y = if month <= 2 { year - 1 } else { year };
   let era = if y >= 0 { y } else { y - 399 } / 400;
   let yoe = y - era * 400;
   let mp = if month > 2 { month - 3 } else { month + 9 };
   let doy = (153 * mp + 2) / 5 + day - 1;
   let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
   era * 146_097 + doe - 719_468
}

//! Image Zoom for Sunbird: port of Equicord's imageZoom to Sunbird's wasm API.
//! Sunbird exposes no hover/wheel/mouse hooks for chat images, so the magnifier
//! lens becomes a message-menu viewer: the original image on cdn.discordapp.com
//! at a larger size, with zoom controls and a scrollable preview.

mod pure;

use std::cell::{
   Cell,
   RefCell,
};

use exports::sunbird::plugin::ui_handler::Event;
use pure::{
   display_url,
   fit_size,
   image_size,
   probe_url,
   scaled,
};
use sunbird::plugin::{
   entities::Message,
   http::{
      self,
      Method as HttpMethod,
      Request as HttpRequest,
   },
   log::{
      Level,
      write,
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
      Dialog,
      DialogSize,
      Image,
      MessageAction,
      Mounted,
      Node,
      Scroll,
      Space,
      Stack,
      Text,
      TextStyle,
      add_message_action,
      choose,
      open_dialog,
      toast,
   },
};

const MENU_TAG: u32 = 0;
const ROOT_TAG: u32 = 1;
const IMAGE_TAG: u32 = 2;
const LABEL_TAG: u32 = 3;
const OUT_TAG: u32 = 0x10;
const IN_TAG: u32 = 0x11;
const FIT_TAG: u32 = 0x12;
const CLOSE_TAG: u32 = 0x13;

const ZOOM_MIN: f32 = 1.0;
const ZOOM_MAX: f32 = 8.0;
const ZOOM_DEFAULT: f32 = 2.0;
const ZOOM_STEP: f32 = 1.25;
const PREVIEW_MAX_W: u32 = 420;
const PREVIEW_MAX_H: u32 = 360;
const SCROLL_H: u32 = 480;
const FALLBACK_SIZE: (u32, u32) = (16, 9);

struct FoundImage {
   label: String,
   url:   String,
}

struct Viewer {
   _dialog: Mounted,
   url:     String,
   base:    (u32, u32),
   zoom:    f32,
   image:   Node,
   label:   Node,
}

thread_local! {
   /// Dropping an `Action` takes its row out of the menu, so it stays here.
   static KEPT: RefCell<Vec<Action>> = const { RefCell::new(Vec::new()) };
   static VIEWER: RefCell<Option<Viewer>> = const { RefCell::new(None) };
   static NEXT_TAG: Cell<u32> = const { Cell::new(0x100) };
}

struct ImageZoom;

#[sunbird_sdk::plugin(
   grants: [http],
   description: "Opens chat images in a zoomable viewer that loads the original image",
   version: "1.0.0",
   author: "krexizm"
)]
impl Plugin for ImageZoom {
   async fn init() -> Result<(), String> {
      let action = MessageAction {
         row:         Choice {
            label:  "Image Zoom".to_owned(),
            icon:   Some(Icon::Mana("MagnifyingGlass".to_owned())),
            danger: false,
         },
         priority:    0,
         conditional: true,
         children:    Vec::new(),
      };
      match add_message_action(MENU_TAG, &action) {
         Ok(handle) => KEPT.with_borrow_mut(|kept| kept.push(handle)),
         Err(err) => write(Level::Info, &format!("image-zoom: no message action: {}", err.name())),
      }
      Ok(())
   }

   fn action_visible(_tag: u32, message: &Message) -> bool {
      !images(message).is_empty()
   }

   async fn message_action(_tag: u32, _child: Option<u32>, message: &Message) {
      let list = images(message);
      let Some(index) = pick_image(&list).await else {
         return;
      };
      let Some(picked) = list.get(index) else {
         return;
      };
      open_viewer(picked).await;
   }

   async fn ui_event(tag: u32, event: Event, _place: Place) {
      match event {
         Event::Dismissed if tag == ROOT_TAG => drop_viewer(),
         Event::Press => press(tag),
         _ => {},
      }
   }
}

fn is_image_ext(filename: &str) -> bool {
   let lower = filename.to_ascii_lowercase();
   let Some(dot) = lower.rfind('.') else {
      return false;
   };
   let rest = &lower[dot + 1..];
   let rest = rest.split(['?', '#']).next().unwrap_or(rest);
   matches!(rest, "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp" | "avif")
}

fn images(message: &Message) -> Vec<FoundImage> {
   let mut found = Vec::new();
   for attachment in message.attachments() {
      let content_type = attachment.content_type().unwrap_or_default();
      let filename = attachment.filename().unwrap_or_default();
      if !content_type.starts_with("image/") && !is_image_ext(&filename) {
         continue;
      }
      let Some(url) = attachment.url() else {
         continue;
      };
      found.push(FoundImage {
         label: if filename.is_empty() {
            "Attachment".to_owned()
         } else {
            filename
         },
         url,
      });
   }
   for embed in message.embeds() {
      let Some(media) = embed.image().or_else(|| embed.thumbnail()) else {
         continue;
      };
      let Some(url) = media.url() else {
         continue;
      };
      let label = embed.title().unwrap_or_else(|| {
         url.rsplit('/').next().unwrap_or("Embed image").to_owned()
      });
      found.push(FoundImage {
         label: if label.is_empty() {
            "Embed image".to_owned()
         } else {
            label
         },
         url,
      });
   }
   found
}

async fn pick_image(list: &[FoundImage]) -> Option<usize> {
   if list.len() <= 1 {
      return (!list.is_empty()).then_some(0);
   }
   let options = list
      .iter()
      .map(|image| Choice {
         label:  image.label.clone(),
         icon:   None,
         danger: false,
      })
      .collect::<Vec<_>>();
   choose(Some("Which image?".to_owned()), None, options)
      .await
      .map(|index| index as usize)
}

async fn probe_size(display: &str) -> Option<(u32, u32)> {
   let probe = probe_url(display)?;
   let response = http::fetch(HttpRequest {
      method:  HttpMethod::Get,
      url:     probe,
      headers: Vec::new(),
      body:    None,
   })
   .await
   .ok()?;
   if !(200..300).contains(&response.status) {
      return None;
   }
   image_size(&response.body)
}

async fn open_viewer(picked: &FoundImage) {
   let url = display_url(&picked.url);
   let (w, h) = match probe_size(&url).await {
      Some(size) => size,
      None => FALLBACK_SIZE,
   };
   let base = fit_size(w, h, PREVIEW_MAX_W, PREVIEW_MAX_H);
   drop_viewer();
   let Some(viewer) = open_viewer_dialog(&picked.label, url, base) else {
      toast("Could not open the zoom viewer");
      return;
   };
   VIEWER.with_borrow_mut(|slot| *slot = Some(viewer));
}

fn drop_viewer() {
   let old = VIEWER.with_borrow_mut(Option::take);
   drop(old);
}

fn zoom_label(zoom: f32) -> String {
   format!("Zoom {zoom:.1}x")
}

fn open_viewer_dialog(subtitle: &str, url: String, base: (u32, u32)) -> Option<Viewer> {
   let root = Node::create(
      ROOT_TAG,
      &Component::Column(Stack {
         gap:   Space::Sm,
         align: Align::Stretch,
         wrap:  false,
      }),
   )
   .ok()?;

   let controls = Node::create(
      next_tag(),
      &Component::Row(Stack {
         gap:   Space::Sm,
         align: Align::Center,
         wrap:  false,
      }),
   )
   .ok()?;
   for (tag, label) in [(OUT_TAG, "-"), (IN_TAG, "+"), (FIT_TAG, "Fit")] {
      let button = Node::create(
         tag,
         &Component::Button(Button {
            label:   label.to_owned(),
            icon:    None,
            style:   ButtonStyle::Secondary,
            active:  false,
            disabled: false,
         }),
      )
      .ok()?;
      controls.insert(&button, None);
   }
   let label = Node::create(
      LABEL_TAG,
      &Component::Text(Text {
         value: zoom_label(ZOOM_DEFAULT),
         style: TextStyle::Label,
         color: None,
      }),
   )
   .ok()?;
   controls.insert(&label, None);

   let preview = Node::create(
      next_tag(),
      &Component::Scroll(Scroll {
         max_height: Some(SCROLL_H),
         columns:    1,
      }),
   )
   .ok()?;
   let (w, h) = scaled(base.0, base.1, ZOOM_DEFAULT);
   let image = Node::create(
      IMAGE_TAG,
      &Component::Image(Image {
         url: url.clone(),
         width: w,
         height: h,
      }),
   )
   .ok()?;
   preview.insert(&image, None);

   let hint = Node::create(
      next_tag(),
      &Component::Text(Text {
         value: "Original image from cdn.discordapp.com. Scroll the preview to pan vertically.".to_owned(),
         style: TextStyle::Muted,
         color: None,
      }),
   )
   .ok()?;

   root.insert(&controls, None);
   root.insert(&preview, None);
   root.insert(&hint, None);

   let footer = Node::create(
      next_tag(),
      &Component::Row(Stack {
         gap:   Space::Sm,
         align: Align::End,
         wrap:  false,
      }),
   )
   .ok()?;
   let close = Node::create(
      CLOSE_TAG,
      &Component::Button(Button {
         label:    "Close".to_owned(),
         icon:     None,
         style:    ButtonStyle::Primary,
         active:   false,
         disabled: false,
      }),
   )
   .ok()?;
   footer.insert(&close, None);

   let mounted = open_dialog(
      &Dialog {
         title:    "Image Zoom".to_owned(),
         subtitle: (!subtitle.is_empty()).then(|| subtitle.to_owned()),
         size:     DialogSize::Large,
      },
      &root,
      Some(&footer),
   )
   .ok()?;

   Some(Viewer {
      _dialog: mounted,
      url,
      base,
      zoom: ZOOM_DEFAULT,
      image,
      label,
   })
}

fn next_tag() -> u32 {
   NEXT_TAG.with(|next| {
      let tag = next.get();
      next.set(tag + 1);
      tag
   })
}

fn press(tag: u32) {
   if tag == CLOSE_TAG {
      drop_viewer();
      return;
   }
   VIEWER.with_borrow_mut(|slot| {
      let Some(viewer) = slot.as_mut() else {
         return;
      };
      let next = match tag {
         OUT_TAG => (viewer.zoom / ZOOM_STEP).max(ZOOM_MIN),
         IN_TAG => (viewer.zoom * ZOOM_STEP).min(ZOOM_MAX),
         FIT_TAG => ZOOM_MIN,
         _ => return,
      };
      if (next - viewer.zoom).abs() < 0.001 {
         return;
      }
      viewer.zoom = next;
      let (w, h) = scaled(viewer.base.0, viewer.base.1, next);
      let _ = viewer.image.update(&Component::Image(Image {
         url:    viewer.url.clone(),
         width:  w,
         height: h,
      }));
      let _ = viewer.label.update(&Component::Text(Text {
         value: zoom_label(next),
         style: TextStyle::Label,
         color: None,
      }));
   });
}

//! PlatformSpoof for Sunbird: holds the platform choice and hands it to the
//! native library, which rewrites Discord's gateway IDENTIFY properties.
//! Port of k1ng0p's PlatformSpoof (https://github.com/k1ng0p/PlatformSpoof).

use std::cell::RefCell;

use sunbird::plugin::{
    log::{
        Level,
        write,
    },
    native,
};

/// The native library built from `native/` in this repository.
const DLL_URL: &str =
    "https://raw.githubusercontent.com/krexizm/plugins/platform-spoof-assets/platform-spoof.dll";
const DLL_SHA256: &str = "c63432eddb7200747b8f8700e796bfeed81f84c7fab27e191da1dd6a96780ef6";
const SET_PLATFORM: &str = "set-platform";

#[derive(Clone, Copy, PartialEq, Eq, sunbird_sdk::Choice)]
enum Platform {
    #[choice(value = "off", label = "Off")]
    Off,
    #[choice(value = "desktop", label = "Desktop (Windows)")]
    Desktop,
    #[choice(value = "web", label = "Web / Browser (Chrome)")]
    Web,
    #[choice(value = "mobile", label = "Mobile (Discord Android)")]
    Mobile,
    #[choice(value = "meta", label = "Meta Quest / VR → VR: Online")]
    Meta,
    #[choice(value = "console", label = "Console")]
    Console,
}

#[derive(sunbird_sdk::Settings)]
struct Options {
    #[setting(
        key = "platform",
        title = "Platform to spoof as",
        description = "Changing this restarts Discord to apply",
        default = Platform::Mobile
    )]
    platform: Platform,
}

thread_local! {
    static LIBRARY: RefCell<Option<u32>> = const { RefCell::new(None) };
}

fn set_platform(library: u32, platform: Platform) -> Result<(), String> {
    native::call(library, SET_PLATFORM, platform.as_str().as_bytes()).map(|_| ())
}

struct PlatformSpoof;

#[sunbird_sdk::plugin(
    grants: [native],
    description: "Spoofs your Discord client platform (desktop, web, mobile, VR or console)",
    version: "0.1.1",
    author: "krexizm",
    platform: ["windows-x86_64"],
    settings: Options,
    warning: "Downloads and runs native code inside Discord to rewrite the gateway IDENTIFY properties"
)]
impl Plugin for PlatformSpoof {
    async fn init() -> Result<(), String> {
        let library = native::load(DLL_URL.to_owned(), DLL_SHA256.to_owned()).await?;
        let options = Options::load();
        if let Err(err) = set_platform(library, options.platform) {
            write(Level::Warn, &format!("platform-spoof: set-platform: {err}"));
            return Err(err);
        }
        LIBRARY.with_borrow_mut(|slot| *slot = Some(library));
        Ok(())
    }

    async fn setting_changed(key: OptionsKey, options: Options) {
        if key != OptionsKey::Platform {
            return;
        }
        let Some(library) = LIBRARY.with_borrow(|slot| *slot) else {
            return;
        };
        if let Err(err) = set_platform(library, options.platform) {
            write(Level::Warn, &format!("platform-spoof: set-platform: {err}"));
        }
    }
}

//! The real macOS.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

use babydeer_core::{Error, Result};
use block2::RcBlock;
use objc2::{
    AnyThread as _, MainThreadMarker, available,
    rc::{Retained, autoreleasepool},
    runtime::{AnyObject, NSObjectProtocol as _},
};
use objc2_app_kit::NSWorkspace;
use objc2_core_foundation::{CFRunLoop, CFURL, kCFRunLoopDefaultMode};
use objc2_core_services::LSRegisterURL;
use objc2_foundation::{
    NSArray, NSBundle, NSDictionary, NSError, NSFileManager, NSMutableDictionary, NSNumber,
    NSString, NSURL, NSUserDefaults, ns_string,
};
use objc2_uniform_type_identifiers::UTType;

use super::mac::Mac;
use crate::{table::APP_ID, unix::files};

/// For the answer to a question. It counts as no afterwards.
const PATIENCE: Duration = Duration::from_secs(300);
/// Settings of the program that collects the entries of menus.
const SWITCHES: &str = "pbs";

/// Calls the function with the computer this program runs on.
pub fn with_this_mac<T>(work: impl FnOnce(&dyn Mac) -> Result<T>) -> Result<T> {
    if !available!(macos = 12.0) {
        let message = "this needs macos 12 or later";
        return Err(Error::unsupported_operation(message));
    }
    // Most threads have no pool for the objects macOS returns.
    autoreleasepool(|_| {
        work(&ThisMac {
            workspace: NSWorkspace::sharedWorkspace(),
        })
    })
}

struct ThisMac {
    workspace: Retained<NSWorkspace>,
}

/// The name of the type depends on the apps that are installed. macOS makes one up
/// for extensions that none of them knows.
fn content_type(extension: &str) -> Option<Retained<UTType>> {
    UTType::typeWithFilenameExtension(&NSString::from_str(extension))
}

fn bundle(app: &Path) -> Option<Retained<NSBundle>> {
    NSBundle::bundleWithURL(&*NSURL::from_directory_path(app)?)
}

fn bundle_id(app: &Path) -> Option<String> {
    Some(bundle(app)?.bundleIdentifier()?.to_string())
}

/// Whether an app has a type in its `Info.plist`, by one of its two names.
fn lists(app: &Path, content_type: &str, extension: &str) -> bool {
    let key = ns_string!("CFBundleDocumentTypes");
    let types = bundle(app).and_then(|bundle| array(bundle.objectForInfoDictionaryKey(key)));
    let mut types = types.into_iter().flatten();
    types.any(|entry| {
        let Ok(entry) = entry.downcast::<NSDictionary>() else {
            return false;
        };
        let has = |key: &NSString, name: &str| {
            let mut names = array(entry.objectForKey(key)).into_iter().flatten();
            names.any(|other| {
                let other = other.downcast::<NSString>();
                other.is_ok_and(|other| other.to_string().eq_ignore_ascii_case(name))
            })
        };
        has(ns_string!("LSItemContentTypes"), content_type)
            || has(ns_string!("CFBundleTypeExtensions"), extension)
    })
}

/// The members of a value that should be an array.
fn array(value: Option<Retained<AnyObject>>) -> Option<Vec<Retained<AnyObject>>> {
    Some(value?.downcast::<NSArray>().ok()?.to_vec())
}

impl Mac for ThisMac {
    fn app_for(&self, extension: &str) -> Option<PathBuf> {
        let content_type = content_type(extension)?;
        let app = self
            .workspace
            .URLForApplicationToOpenContentType(&content_type)?;
        // It can have been deleted.
        app.to_file_path().filter(|app| app.exists())
    }

    fn apps_for(&self, extension: &str) -> Vec<PathBuf> {
        let Some(content_type) = content_type(extension) else {
            return Vec::new();
        };
        let name = content_type.identifier().to_string();
        let apps = self
            .workspace
            .URLsForApplicationsToOpenContentType(&content_type);
        let apps = apps.iter().filter_map(|app| app.to_file_path());
        apps.filter(|app| app.exists() && lists(app, &name, extension))
            .collect()
    }

    fn set_app_for(&self, extension: &str, app: &Path) -> Result<()> {
        let refused = || {
            let message = "macos has not changed the program for these files";
            Error::unsupported_operation(message).with_path(format!("*.{extension}"))
        };
        // Types that nobody has declared cannot have an app.
        let content_type = content_type(extension).filter(|t| !t.isDynamic());
        let content_type = content_type.ok_or_else(refused)?;
        let url = NSURL::from_directory_path(app).ok_or_else(refused)?;
        let (sender, receiver) = mpsc::channel();
        let done = RcBlock::new(move |error: *mut NSError| {
            // SAFETY: macOS passes a valid object, or null after success.
            let error = unsafe { error.as_ref() };
            let _ = sender.send(error.map(|error| error.localizedDescription().to_string()));
        });
        self.workspace
            .setDefaultApplicationAtURL_toOpenContentType_completionHandler(
                &url,
                &content_type,
                Some(&done),
            );
        if let Some(Some(reason)) = wait_for(&receiver) {
            return Err(refused().with_source(reason));
        }
        let found = self.app_for(extension);
        if found.is_some_and(|found| self.is_same_app(&found, app)) {
            Ok(())
        } else {
            Err(refused())
        }
    }

    fn is_same_app(&self, a: &Path, b: &Path) -> bool {
        // macOS remembers the name of an app and not where it is.
        files::same(a, b) || bundle_id(a).is_some_and(|id| bundle_id(b) == Some(id))
    }

    fn is_babydeer(&self, app: &Path) -> bool {
        bundle_id(app).as_deref() == Some(APP_ID)
    }

    fn name_of(&self, app: &Path) -> String {
        let path = NSString::from_str(&app.to_string_lossy());
        let name = NSFileManager::defaultManager()
            .displayNameAtPath(&path)
            .to_string();
        // Finder can be told to show it.
        name.strip_suffix(".app").unwrap_or(&name).to_owned()
    }

    fn read_again(&self, app: &Path) {
        if let Some(url) = CFURL::from_directory_path(app) {
            // SAFETY: a call of plain C with a valid address.
            let _ = unsafe { LSRegisterURL(&url, true) };
        }
    }

    fn icon_of(&self, app: &Path) -> Option<Vec<u8>> {
        // There are also those of the types it opens.
        let name = bundle(app)?.objectForInfoDictionaryKey(ns_string!("CFBundleIconFile"))?;
        let name = name.downcast::<NSString>().ok()?.to_string();
        let icon = app.join("Contents/Resources").join(name);
        let folder = tempfile::tempdir().ok()?;
        let png = folder.path().join("icon.png");
        run(Command::new("/usr/bin/sips")
            .args(["-s", "format", "png", "-Z", "64"])
            .arg(icon.with_extension("icns"))
            .arg("--out")
            .arg(&png));
        fs::read(png).ok()
    }

    fn types_of(&self, extension: &str) -> Vec<String> {
        // UTTagClassFilenameExtension. Finder may use a different app's declaration.
        let types = UTType::typesWithTag_tagClass_conformingToType(
            &NSString::from_str(extension),
            ns_string!("public.filename-extension"),
            None,
        );
        types.iter().map(|ty| ty.identifier().to_string()).collect()
    }

    fn switch_on(&self, labels: &[String]) -> bool {
        let allowed = allowed();
        change_switches(|switches| {
            for label in labels {
                let key = switch(label);
                if switches.objectForKey(&key).is_none() {
                    switches.insert(&*key, &*allowed);
                }
            }
        })
    }

    fn forget(&self, labels: &[String]) {
        let allowed = allowed();
        change_switches(|switches| {
            for label in labels {
                let key = switch(label);
                // Anything else is a decision of the user, for the next time.
                let value = switches.objectForKey(&key);
                if value.is_some_and(|value| allowed.isEqual(Some(&value))) {
                    switches.removeObjectForKey(&key);
                }
            }
        });
    }

    fn update_menu(&self) {
        run(Command::new("/System/Library/CoreServices/pbs").arg("-update"));
    }
}

/// macOS does not say on which thread it calls back. If it is the main one, which
/// the command line uses for its work, it has to be free for that.
fn wait_for<T>(receiver: &Receiver<T>) -> Option<T> {
    if MainThreadMarker::new().is_none() {
        return receiver.recv_timeout(PATIENCE).ok();
    }
    let begin = Instant::now();
    while begin.elapsed() < PATIENCE {
        // SAFETY: a constant.
        CFRunLoop::run_in_mode(unsafe { kCFRunLoopDefaultMode }, 0.05, true);
        if let Ok(answer) = receiver.recv_timeout(Duration::from_millis(50)) {
            return Some(answer);
        }
    }
    None
}

/// Failures have no consequences but a missing icon, or a menu that is only complete
/// after the next login.
fn run(command: &mut Command) {
    let _ = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// The name of an entry's switch in the settings.
fn switch(label: &str) -> Retained<NSString> {
    NSString::from_str(&format!("(null) - {label} - runWorkflowAsService"))
}

/// The value of a switch after somebody has turned it on.
fn allowed() -> Retained<NSDictionary<NSString, NSDictionary<NSString, NSNumber>>> {
    let (yes, no) = (NSNumber::new_bool(true), NSNumber::new_bool(false));
    let modes = NSDictionary::from_retained_objects(
        &[
            ns_string!("ContextMenu"),
            ns_string!("FinderPreview"),
            ns_string!("ServicesMenu"),
            ns_string!("TouchBar"),
        ],
        &[yes.clone(), yes.clone(), yes, no],
    );
    NSDictionary::from_retained_objects(&[ns_string!("presentation_modes")], &[modes])
}

fn change_switches(change: impl FnOnce(&NSMutableDictionary<NSString, AnyObject>)) -> bool {
    const KEY: &str = "NSServicesStatus";
    let name = NSString::from_str(SWITCHES);
    let Some(settings) = NSUserDefaults::initWithSuiteName(NSUserDefaults::alloc(), Some(&name))
    else {
        return false;
    };
    let key = NSString::from_str(KEY);
    let before = settings.dictionaryForKey(&key).unwrap_or_default();
    let after = NSMutableDictionary::dictionaryWithDictionary(&before);
    change(&after);
    if !after.isEqual(Some(&before)) {
        // SAFETY: a dictionary of strings, dictionaries and numbers is a valid value.
        unsafe { settings.setObject_forKey(Some(&after), &key) };
        // Another program reads it next, and this one may end at any time.
        settings.synchronize();
        return true;
    }
    false
}

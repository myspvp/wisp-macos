//! Saved passwords on the Mac: kept in the system's Keychain, saved and filled through keys.js.
//! Private tabs neither save nor fill. One entry per site and name.

use std::ptr::{null, null_mut};

use block2::DynBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSData, NSDictionary, NSNumber, NSObject, NSObjectProtocol, NSString, ns_string};
use objc2_web_kit::{
    WKContentWorld, WKScriptMessage, WKScriptMessageHandlerWithReply, WKUserContentController, WKUserScript, WKUserScriptInjectionTime,
};
use serde_json::{Value, json};

#[link(name = "Security", kind = "framework")]
unsafe extern "C" {
    static kSecClass: &'static NSString;
    static kSecClassGenericPassword: &'static NSString;
    static kSecAttrService: &'static NSString;
    static kSecAttrAccount: &'static NSString;
    static kSecAttrDescription: &'static NSString;
    static kSecAttrLabel: &'static NSString;
    static kSecValueData: &'static NSString;
    static kSecReturnData: &'static NSString;
    static kSecReturnAttributes: &'static NSString;
    static kSecMatchLimit: &'static NSString;
    static kSecMatchLimitOne: &'static NSString;
    fn SecItemAdd(attributes: *const AnyObject, result: *mut *mut AnyObject) -> i32;
    fn SecItemCopyMatching(query: *const AnyObject, result: *mut *mut AnyObject) -> i32;
    fn SecItemUpdate(query: *const AnyObject, changes: *const AnyObject) -> i32;
    fn SecItemDelete(query: *const AnyObject) -> i32;
}

/// Marks our entries, so clearing takes them and nothing else.
const OURS: &str = "Wisp web password";

type Dictionary = Retained<NSDictionary<NSString, AnyObject>>;

fn dictionary(entries: &[(&NSString, &AnyObject)]) -> Dictionary {
    let (keys, values): (Vec<&NSString>, Vec<&AnyObject>) = entries.iter().copied().unzip();
    NSDictionary::from_slices(&keys, &values)
}

fn pointer(d: &Dictionary) -> *const AnyObject {
    Retained::as_ptr(d).cast()
}

/// (name, password) saved for `site`; for that name if one is given.
fn find(site: &str, user: &str) -> Option<(String, String)> {
    let (service, account, yes) = (NSString::from_str(site), NSString::from_str(user), NSNumber::numberWithBool(true));
    // SAFETY: the constants are the system's own strings.
    let mut query = unsafe {
        vec![
            (kSecClass, kSecClassGenericPassword.as_ref()),
            (kSecAttrService, service.as_ref()),
            (kSecReturnData, yes.as_ref()),
            (kSecReturnAttributes, yes.as_ref()),
            (kSecMatchLimit, kSecMatchLimitOne.as_ref()),
        ]
    };
    if !user.is_empty() {
        query.push((unsafe { kSecAttrAccount }, account.as_ref()));
    }
    let mut result = null_mut();
    // SAFETY: a found item is handed over to us (Retained releases it).
    let found = unsafe {
        if SecItemCopyMatching(pointer(&dictionary(&query)), &mut result) != 0 {
            return None;
        }
        Retained::from_raw(result)?.downcast::<NSDictionary>().ok()?
    };
    let value = |key: &NSString| found.objectForKey(key.as_ref());
    let password = value(unsafe { kSecValueData })?.downcast::<NSData>().ok()?.to_vec();
    let name = value(unsafe { kSecAttrAccount }).and_then(|v| v.downcast::<NSString>().ok()).map(|n| n.to_string()).unwrap_or_default();
    Some((name, String::from_utf8(password).ok()?))
}

fn store(site: &str, host: &str, user: &str, password: &str) {
    let (service, account) = (NSString::from_str(site), NSString::from_str(user));
    let (secret, label, ours) = (NSData::with_bytes(password.as_bytes()), NSString::from_str(&format!("Wisp ({host})")), NSString::from_str(OURS));
    // SAFETY: the constants are the system's own strings.
    unsafe {
        let which = [(kSecClass, kSecClassGenericPassword.as_ref()), (kSecAttrService, service.as_ref()), (kSecAttrAccount, account.as_ref())];
        let changed = dictionary(&[(kSecValueData, secret.as_ref())]);
        if SecItemUpdate(pointer(&dictionary(&which)), pointer(&changed)) != 0 {
            let mut new = which.to_vec();
            new.extend([(kSecValueData, secret.as_ref() as &AnyObject), (kSecAttrLabel, label.as_ref()), (kSecAttrDescription, ours.as_ref())]);
            SecItemAdd(pointer(&dictionary(&new)), null_mut());
        }
    }
}

pub fn forget_all() {
    let ours = NSString::from_str(OURS);
    // SAFETY: the constants are the system's own strings.
    let query = unsafe { dictionary(&[(kSecClass, kSecClassGenericPassword.as_ref()), (kSecAttrDescription, ours.as_ref())]) };
    // One call may take one entry only; the bound stops a delete that keeps reporting success.
    for _ in 0..10_000 {
        if unsafe { SecItemDelete(pointer(&query)) } != 0 {
            break;
        }
    }
}

/// What the script in a page asked. The site is taken from WebKit, never from the page's own words.
fn answer(message: &WKScriptMessage) -> Option<String> {
    // SAFETY: plain getters of the message WebKit just passed in.
    let (host, port, text) = unsafe {
        let view = message.webView()?;
        let frame = message.frameInfo();
        let origin = frame.securityOrigin();
        if !view.configuration().websiteDataStore().isPersistent() || !frame.isMainFrame() || origin.protocol().to_string() != "https" {
            return None;
        }
        (origin.host().to_string(), origin.port(), message.body().downcast::<NSString>().ok()?.to_string())
    };
    let site = if port == 0 { format!("Wisp https://{host}") } else { format!("Wisp https://{host}:{port}") };
    let asked: Value = serde_json::from_str(&text).ok()?;
    let user = asked["user"].as_str()?;
    match asked["k"].as_str()? {
        "want" => find(&site, user).map(|(user, password)| json!({ "user": user, "password": password }).to_string()),
        "save" => {
            let password = asked["password"].as_str().filter(|p| !p.is_empty())?;
            // A name left empty would match any entry, so only one saved without a name counts as the same.
            let known = find(&site, user).filter(|(name, _)| name == user);
            if known.as_ref().is_some_and(|(_, old)| old == password) {
                return None;
            }
            let what = if known.is_some() { "güncellensin" } else { "kaydedilsin" };
            if crate::platform::confirm(0, &format!("{host} için şifre {what} mi?\n\n{user}")) {
                store(&site, &host, user, password);
            }
            None
        }
        _ => None,
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    struct Handler;

    unsafe impl NSObjectProtocol for Handler {}

    unsafe impl WKScriptMessageHandlerWithReply for Handler {
        #[unsafe(method(userContentController:didReceiveScriptMessage:replyHandler:))]
        fn received(&self, _controller: &WKUserContentController, message: &WKScriptMessage, reply: &DynBlock<dyn Fn(*mut AnyObject, *mut NSString)>) {
            // WebKit requires exactly one reply.
            let text = answer(message).map(|t| NSString::from_str(&t));
            let value = text.as_ref().map_or(null(), Retained::as_ptr);
            reply.call((value.cast_mut().cast(), null_mut()));
        }
    }
);

/// Adds the script and its channel to a new view's controller. Windows a page opens share it already.
pub fn attach(controller: &WKUserContentController, mtm: MainThreadMarker) {
    let handler: Retained<Handler> = unsafe { msg_send![Handler::alloc(mtm), init] };
    // SAFETY: a controller made a moment ago has no handler of this name yet.
    unsafe {
        let world = WKContentWorld::worldWithName(ns_string!("wisp"), mtm);
        let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
            WKUserScript::alloc(mtm),
            &NSString::from_str(include_str!("keys.js")),
            WKUserScriptInjectionTime::AtDocumentEnd,
            true,
            &world,
        );
        controller.addUserScript(&script);
        controller.addScriptMessageHandlerWithReply_contentWorld_name(ProtocolObject::from_ref(&*handler), &world, ns_string!("wispKeys"));
    }
}

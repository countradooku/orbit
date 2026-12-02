//! The functions the mobile app's OS extensions call.
//!
//! The NSH app itself links `orbit-relay` as a crate. The operating system
//! also runs code outside the app: the Notification Service Extension that
//! opens an alert before it shows (iOS), the Live Activity and widget views
//! (WidgetKit), the push receiver and app widget (Android). Those targets
//! are separate binaries in Swift or Kotlin; each is a thin shim that reads
//! the device's key for the host from the keychain or keystore and calls
//! these functions, which do the work in Rust (`orbit_relay::render`).
//!
//! Strings cross as UTF-8 C strings; results are JSON or a sealed blob,
//! freed with [`orbit_push_free`]. `include/orbit_push.h` declares them;
//! `OrbitPush.kt` declares the JNI ones.

use std::ffi::{CStr, CString, c_char};

use orbit_relay::payload::Notice;
use orbit_relay::render;
use orbit_relay::seal::PushKey;

/// Opens a sealed notice and decides what to show: the JSON of
/// [`render::Shown`], or `{"error": "…"}`.
pub fn open_json(key: &str, device: &str, host: &str, blob: &str) -> String {
    let opened = PushKey::from_base64(key).and_then(|key| Notice::open(&key, device, blob));
    match opened {
        Ok(notice) => serde_json::to_string(&render::show(&notice, host)).unwrap_or_default(),
        Err(err) => serde_json::json!({ "error": err.to_string() }).to_string(),
    }
}

/// The sealed answer for pressing `action` on request `request` of
/// `thread`, ready to post to the device's mailbox; `None` when the button
/// answers nothing or the key is wrong.
pub fn answer_blob(key: &str, device: &str, thread: u64, request: u64, action: &str, text: Option<&str>, now_ms: u64) -> Option<String> {
    let key = PushKey::from_base64(key).ok()?;
    let answer = render::respond(thread, request, action, text, now_ms).ok()??;
    answer.seal(&key, device).ok()
}

/// A fresh key for a host, URL-safe base64 (the app makes one when it
/// registers for push and keeps it in the keychain or keystore).
pub fn new_key() -> Option<String> {
    PushKey::generate().ok().map(|k| k.to_base64())
}

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// # Safety
/// `ptr` is null or a valid NUL-terminated string.
unsafe fn text<'a>(ptr: *const c_char) -> Option<&'a str> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the caller passes a NUL-terminated string.
    unsafe { CStr::from_ptr(ptr) }.to_str().ok()
}

fn out(value: Option<String>) -> *mut c_char {
    value.and_then(|v| CString::new(v).ok()).map_or(std::ptr::null_mut(), CString::into_raw)
}

/// Opens `blob` sealed for `device` with `key` (base64) and returns the
/// JSON to show. Free the result with [`orbit_push_free`].
///
/// # Safety
/// Every argument is null or a valid NUL-terminated UTF-8 string.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn orbit_push_open(key: *const c_char, device: *const c_char, host: *const c_char, blob: *const c_char) -> *mut c_char {
    // SAFETY: forwarded from the caller's contract.
    let (key, device, host, blob) = unsafe { (text(key), text(device), text(host), text(blob)) };
    out(Some(open_json(key.unwrap_or_default(), device.unwrap_or_default(), host.unwrap_or_default(), blob.unwrap_or_default())))
}

/// The sealed answer to post to the device's mailbox, or null.
///
/// # Safety
/// `key`, `device` and `action` are valid NUL-terminated strings; `reply`
/// is null or one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn orbit_push_answer(
    key: *const c_char,
    device: *const c_char,
    thread: u64,
    request: u64,
    action: *const c_char,
    reply: *const c_char,
) -> *mut c_char {
    // SAFETY: forwarded from the caller's contract.
    let (key, device, action, reply) = unsafe { (text(key), text(device), text(action), text(reply)) };
    let (Some(key), Some(device), Some(action)) = (key, device, action) else { return std::ptr::null_mut() };
    out(answer_blob(key, device, thread, request, action, reply, now_ms()))
}

/// A fresh key, or null.
#[unsafe(no_mangle)]
pub extern "C" fn orbit_push_new_key() -> *mut c_char {
    out(new_key())
}

/// Frees a string these functions returned.
///
/// # Safety
/// `ptr` is null or came from one of these functions, freed once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn orbit_push_free(ptr: *mut c_char) {
    if !ptr.is_null() {
        // SAFETY: it came from CString::into_raw.
        drop(unsafe { CString::from_raw(ptr) });
    }
}

/// JNI for `dev.orbit.mobile.push.OrbitPush` (see `OrbitPush.kt`).
#[cfg(target_os = "android")]
mod android {
    use jni::JNIEnv;
    use jni::objects::{JClass, JString};
    use jni::sys::{jlong, jstring};

    fn get(env: &mut JNIEnv, s: &JString) -> Option<String> {
        if s.is_null() {
            return None;
        }
        env.get_string(s).ok().map(Into::into)
    }

    fn put(env: &mut JNIEnv, s: Option<String>) -> jstring {
        match s.and_then(|s| env.new_string(s).ok()) {
            Some(s) => s.into_raw(),
            None => std::ptr::null_mut(),
        }
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_orbit_mobile_push_OrbitPush_open<'a>(
        mut env: JNIEnv<'a>,
        _class: JClass<'a>,
        key: JString<'a>,
        device: JString<'a>,
        host: JString<'a>,
        blob: JString<'a>,
    ) -> jstring {
        let key = get(&mut env, &key).unwrap_or_default();
        let device = get(&mut env, &device).unwrap_or_default();
        let host = get(&mut env, &host).unwrap_or_default();
        let blob = get(&mut env, &blob).unwrap_or_default();
        let json = super::open_json(&key, &device, &host, &blob);
        put(&mut env, Some(json))
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_orbit_mobile_push_OrbitPush_answer<'a>(
        mut env: JNIEnv<'a>,
        _class: JClass<'a>,
        key: JString<'a>,
        device: JString<'a>,
        thread: jlong,
        request: jlong,
        action: JString<'a>,
        reply: JString<'a>,
    ) -> jstring {
        let key = get(&mut env, &key).unwrap_or_default();
        let device = get(&mut env, &device).unwrap_or_default();
        let action = get(&mut env, &action).unwrap_or_default();
        let reply = get(&mut env, &reply);
        let blob = super::answer_blob(&key, &device, thread as u64, request as u64, &action, reply.as_deref(), super::now_ms());
        put(&mut env, blob)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_dev_orbit_mobile_push_OrbitPush_newKey<'a>(mut env: JNIEnv<'a>, _class: JClass<'a>) -> jstring {
        put(&mut env, super::new_key())
    }
}

#[cfg(test)]
mod tests {
    use orbit_relay::payload::{Alert, AlertKind, Answer, AnswerReply};

    use super::*;

    #[test]
    fn the_c_functions_open_and_answer() {
        let key = new_key().unwrap();
        let notice = Notice::Alert(Alert {
            kind: AlertKind::Approval,
            host: "studio".into(),
            thread: 1,
            title: "T".into(),
            body: "B".into(),
            request: Some(2),
            actions: vec![],
            at_ms: 0,
        });
        let blob = notice.seal(&PushKey::from_base64(&key).unwrap(), "dev").unwrap();
        let c = |s: &str| CString::new(s).unwrap();
        let (k, d, h, b) = (c(&key), c("dev"), c("Studio"), c(&blob));
        // SAFETY: valid C strings; the result is freed once.
        let json = unsafe {
            let ptr = orbit_push_open(k.as_ptr(), d.as_ptr(), h.as_ptr(), b.as_ptr());
            let json = CStr::from_ptr(ptr).to_str().unwrap().to_owned();
            orbit_push_free(ptr);
            json
        };
        let shown: render::Shown = serde_json::from_str(&json).unwrap();
        assert_eq!(shown.category, "orbit.approval");
        assert_eq!(shown.subtitle, "Studio");

        // A wrong device: an error, not a crash.
        let other = c("other");
        // SAFETY: as above; null arguments are allowed.
        let json = unsafe {
            let ptr = orbit_push_open(k.as_ptr(), other.as_ptr(), std::ptr::null(), b.as_ptr());
            let json = CStr::from_ptr(ptr).to_str().unwrap().to_owned();
            orbit_push_free(ptr);
            json
        };
        assert!(json.contains("error"));

        let action = c("allow");
        // SAFETY: as above.
        let sealed = unsafe {
            let ptr = orbit_push_answer(k.as_ptr(), d.as_ptr(), 1, 2, action.as_ptr(), std::ptr::null());
            assert!(!ptr.is_null());
            let s = CStr::from_ptr(ptr).to_str().unwrap().to_owned();
            orbit_push_free(ptr);
            s
        };
        let answer = Answer::open(&PushKey::from_base64(&key).unwrap(), "dev", &sealed, now_ms()).unwrap();
        assert_eq!((answer.thread, answer.request, answer.reply), (1, 2, AnswerReply::Allow));
        let open = c("open");
        // SAFETY: as above.
        assert!(unsafe { orbit_push_answer(k.as_ptr(), d.as_ptr(), 1, 2, open.as_ptr(), std::ptr::null()) }.is_null());
    }
}

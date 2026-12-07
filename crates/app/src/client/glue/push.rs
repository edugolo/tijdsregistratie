//! Web Push in the browser: the notification permission and the push subscription of this
//! browser, through the service worker registration. Everything goes through `js_sys::Reflect`, so
//! no extra web-sys features are needed and a browser without the API (iOS Safari outside the
//! installed app) is just "not supported".

use js_sys::{Array, Function, Object, Promise, Reflect, Uint8Array};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

/// How long to wait for the service worker before giving up.
const READY_TIMEOUT_MS: i32 = 10_000;

/// This browser's subscription as `PushSubscription.toJSON()` reports it (keys base64url).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Subscription {
    pub endpoint: String,
    pub p256dh: String,
    pub auth: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushError {
    /// The person (or the browser) blocks notifications.
    Denied,
    /// The permission prompt was closed without an answer.
    Dismissed,
    Failed,
}

fn has(target: &JsValue, name: &str) -> bool {
    Reflect::has(target, &name.into()).unwrap_or(false)
}

/// Whether this browser can do Web Push: the Push API, notifications and a service worker.
pub fn supported() -> bool {
    let global = js_sys::global();
    has(&global, "PushManager")
        && has(&global, "Notification")
        && web_sys::window().is_some_and(|w| has(&w.navigator(), "serviceWorker"))
}

/// `Notification.permission`: `granted`, `denied` or `default`.
pub fn permission() -> Option<String> {
    let notification = Reflect::get(&js_sys::global(), &"Notification".into()).ok()?;
    Reflect::get(&notification, &"permission".into())
        .ok()?
        .as_string()
}

/// Calls `target.method(...args)` and awaits the promise it returns (a plain value is awaited
/// too). `Err` carries the JavaScript exception.
async fn call(target: &JsValue, method: &str, args: &[JsValue]) -> Result<JsValue, JsValue> {
    let function: Function = Reflect::get(target, &method.into())?.dyn_into()?;
    let result = Reflect::apply(&function, target, &args.iter().collect::<Array>())?;
    JsFuture::from(Promise::resolve(&result)).await
}

/// The name of a JavaScript exception, e.g. `NotAllowedError`.
fn error_name(error: &JsValue) -> Option<String> {
    Reflect::get(error, &"name".into()).ok()?.as_string()
}

fn classify(error: &JsValue) -> PushError {
    match error_name(error).as_deref() {
        Some("NotAllowedError") => PushError::Denied,
        _ => PushError::Failed,
    }
}

/// Asks for the notification permission when it is not decided yet; returns the answer.
async fn ensure_permission() -> Result<(), PushError> {
    if permission().as_deref() == Some("granted") {
        return Ok(());
    }
    let notification =
        Reflect::get(&js_sys::global(), &"Notification".into()).map_err(|_| PushError::Failed)?;
    let answer = call(&notification, "requestPermission", &[])
        .await
        .map_err(|_| PushError::Failed)?;
    match answer.as_string().as_deref() {
        Some("granted") => Ok(()),
        Some("denied") => Err(PushError::Denied),
        _ => Err(PushError::Dismissed),
    }
}

/// The service worker registration, once active; `Failed` when it takes too long.
async fn registration() -> Result<JsValue, PushError> {
    let window = web_sys::window().ok_or(PushError::Failed)?;
    let ready = Reflect::get(&window.navigator().service_worker(), &"ready".into())
        .map_err(|_| PushError::Failed)?;
    let timeout = Promise::new(&mut |_, reject| {
        let _ =
            window.set_timeout_with_callback_and_timeout_and_arguments_0(&reject, READY_TIMEOUT_MS);
    });
    let race = Promise::race(
        &[Promise::resolve(&ready), timeout]
            .iter()
            .collect::<Array>(),
    );
    JsFuture::from(race).await.map_err(|_| PushError::Failed)
}

async fn push_manager() -> Result<JsValue, PushError> {
    let registration = registration().await?;
    Reflect::get(&registration, &"pushManager".into()).map_err(|_| PushError::Failed)
}

/// Reads endpoint and keys from a `PushSubscription`.
fn read(subscription: &JsValue) -> Option<Subscription> {
    let to_json: Function = Reflect::get(subscription, &"toJSON".into())
        .ok()?
        .dyn_into()
        .ok()?;
    let json = to_json.call0(subscription).ok()?;
    let text = |target: &JsValue, key: &str| Reflect::get(target, &key.into()).ok()?.as_string();
    let keys = Reflect::get(&json, &"keys".into()).ok()?;
    Some(Subscription {
        endpoint: text(&json, "endpoint")?,
        p256dh: text(&keys, "p256dh")?,
        auth: text(&keys, "auth")?,
    })
}

/// The browser's existing subscription object, if any.
async fn existing() -> Result<Option<JsValue>, PushError> {
    let manager = push_manager().await?;
    let found = call(&manager, "getSubscription", &[])
        .await
        .map_err(|_| PushError::Failed)?;
    Ok((!found.is_null() && !found.is_undefined()).then_some(found))
}

/// This browser's current subscription, if it has one.
pub async fn current() -> Option<Subscription> {
    existing().await.ok().flatten().as_ref().and_then(read)
}

/// Asks for the permission when needed and subscribes with the server's public key (base64url).
/// An existing subscription with the same key is returned as it is.
pub async fn subscribe(public_key: &str) -> Result<Subscription, PushError> {
    let key = decode_base64url(public_key).ok_or(PushError::Failed)?;
    ensure_permission().await?;
    let manager = push_manager().await?;
    let options = Object::new();
    Reflect::set(&options, &"userVisibleOnly".into(), &JsValue::TRUE)
        .map_err(|_| PushError::Failed)?;
    Reflect::set(
        &options,
        &"applicationServerKey".into(),
        &Uint8Array::from(key.as_slice()),
    )
    .map_err(|_| PushError::Failed)?;
    let subscription = call(&manager, "subscribe", &[options.into()])
        .await
        .map_err(|e| classify(&e))?;
    read(&subscription).ok_or(PushError::Failed)
}

/// Removes this browser's subscription; returns its endpoint so the server can drop its copy.
pub async fn unsubscribe() -> Option<String> {
    let subscription = existing().await.ok().flatten()?;
    let endpoint = read(&subscription)?.endpoint;
    call(&subscription, "unsubscribe", &[]).await.ok()?;
    Some(endpoint)
}

/// base64url (padding optional) to bytes; `None` for any other character.
pub fn decode_base64url(text: &str) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut bits, mut count) = (0u32, 0u32);
    for c in text.trim_end_matches('=').chars() {
        let value = match c {
            'A'..='Z' => u32::from(c) - u32::from('A'),
            'a'..='z' => u32::from(c) - u32::from('a') + 26,
            '0'..='9' => u32::from(c) - u32::from('0') + 52,
            '-' => 62,
            '_' => 63,
            _ => return None,
        };
        bits = (bits << 6) | value;
        count += 6;
        if count >= 8 {
            count -= 8;
            out.push(u8::try_from((bits >> count) & 0xff).ok()?);
            bits &= (1 << count) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_decodes_with_and_without_padding() {
        assert_eq!(decode_base64url("AQID"), Some(vec![1, 2, 3]));
        assert_eq!(decode_base64url("_-8"), Some(vec![0xff, 0xef]));
        assert_eq!(decode_base64url("_-8="), Some(vec![0xff, 0xef]));
        assert_eq!(decode_base64url(""), Some(vec![]));
        assert_eq!(decode_base64url("a+b"), None, "standard base64 is refused");
        assert_eq!(decode_base64url("ab cd"), None);
    }
}

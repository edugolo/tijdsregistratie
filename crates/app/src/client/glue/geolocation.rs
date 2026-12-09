//! `navigator.geolocation` as async functions: one reading, or the best reading within a budget.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use js_sys::{Function, Promise, Reflect};
use wasm_bindgen::closure::Closure;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;

/// A single position reading.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Fix {
    pub lat: f64,
    pub lng: f64,
    pub accuracy_m: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeoError {
    /// The user (or the OS) denied the permission.
    Denied,
    /// The position could not be determined.
    Unavailable,
    /// No fix within the timeout.
    Timeout,
    /// No geolocation API in this browser.
    Unsupported,
}

/// Maps a `PositionError.code` to a [`GeoError`].
pub fn geo_error_from_code(code: u16) -> GeoError {
    match code {
        1 => GeoError::Denied,
        3 => GeoError::Timeout,
        // 2 = POSITION_UNAVAILABLE and anything unknown.
        _ => GeoError::Unavailable,
    }
}

/// Reads the position once: high accuracy, `maximumAge` 0, given timeout. No tracking.
pub async fn current_position(timeout_ms: u32) -> Result<Fix, GeoError> {
    let geo = web_sys::window()
        .and_then(|w| w.navigator().geolocation().ok())
        .ok_or(GeoError::Unsupported)?;

    let opts = web_sys::PositionOptions::new();
    opts.set_enable_high_accuracy(true);
    opts.set_timeout(timeout_ms);
    opts.set_maximum_age(0);

    let promise = Promise::new(&mut |resolve, reject| {
        if geo
            .get_current_position_with_error_callback_and_options(&resolve, Some(&reject), &opts)
            .is_err()
        {
            let _ = reject.call1(&JsValue::NULL, &JsValue::NULL);
        }
    });

    match JsFuture::from(promise).await {
        Ok(pos) => fix_from_position(&pos).ok_or(GeoError::Unavailable),
        Err(err) => Err(err
            .dyn_ref::<web_sys::PositionError>()
            .map_or(GeoError::Unavailable, |e| geo_error_from_code(e.code()))),
    }
}

/// The better of two readings: the smaller accuracy radius wins, a tie goes to the newer one.
/// A reading without a usable accuracy never replaces one that has it.
pub fn better_fix(current: Option<Fix>, new: Fix) -> Fix {
    match current {
        Some(kept) if new.accuracy_m.is_nan() || new.accuracy_m > kept.accuracy_m => kept,
        _ => new,
    }
}

/// Stops the watch and its timer when dropped, also when the future that owns it is dropped
/// while waiting (the page moved on).
struct WatchGuard {
    window: web_sys::Window,
    geo: web_sys::Geolocation,
    watch_id: i32,
    timer: Option<i32>,
}

impl Drop for WatchGuard {
    fn drop(&mut self) {
        self.geo.clear_watch(self.watch_id);
        if let Some(timer) = self.timer {
            self.window.clear_timeout_with_handle(timer);
        }
    }
}

/// Resolves the promise of [`best_position`]; harmless when it is resolved already.
fn resolve_now(resolver: &RefCell<Option<Function>>) {
    if let Some(resolve) = resolver.borrow().as_ref() {
        let _ = resolve.call0(&JsValue::NULL);
    }
}

/// Watches the position (high accuracy, `maximumAge` 0) for at most `timeout_ms` and returns the
/// reading with the smallest accuracy radius: as soon as one is at most `good_enough_m`, else
/// the best one when the time is up. The first reading is often coarse, so a single reading is
/// not enough on a phone. Errors only when no reading came at all; a refused permission ends
/// the wait at once. The watch and its callbacks are released before this returns.
pub async fn best_position(timeout_ms: u32, good_enough_m: f64) -> Result<Fix, GeoError> {
    let window = web_sys::window().ok_or(GeoError::Unsupported)?;
    let geo = window
        .navigator()
        .geolocation()
        .map_err(|_| GeoError::Unsupported)?;

    let opts = web_sys::PositionOptions::new();
    opts.set_enable_high_accuracy(true);
    opts.set_timeout(timeout_ms);
    opts.set_maximum_age(0);

    let best = Rc::new(Cell::new(None::<Fix>));
    let failure = Rc::new(Cell::new(None::<GeoError>));
    // The executor runs at once: it only hands out the `resolve` function.
    let resolver = Rc::new(RefCell::new(None::<Function>));
    let promise = Promise::new(&mut |resolve, _reject| {
        *resolver.borrow_mut() = Some(resolve);
    });

    let on_position = Closure::<dyn FnMut(JsValue)>::new({
        let (best, resolver) = (Rc::clone(&best), Rc::clone(&resolver));
        move |pos: JsValue| {
            if let Some(fix) = fix_from_position(&pos) {
                let kept = better_fix(best.get(), fix);
                best.set(Some(kept));
                if kept.accuracy_m <= good_enough_m {
                    resolve_now(&resolver);
                }
            }
        }
    });
    let on_error = Closure::<dyn FnMut(JsValue)>::new({
        let (failure, resolver) = (Rc::clone(&failure), Rc::clone(&resolver));
        move |err: JsValue| {
            let error = err
                .dyn_ref::<web_sys::PositionError>()
                .map_or(GeoError::Unavailable, |e| geo_error_from_code(e.code()));
            failure.set(Some(error));
            // "Unavailable" can pass: the watch goes on until the time is up.
            if error != GeoError::Unavailable {
                resolve_now(&resolver);
            }
        }
    });

    let watch_id = geo
        .watch_position_with_error_callback_and_options(
            on_position.as_ref().unchecked_ref(),
            Some(on_error.as_ref().unchecked_ref()),
            &opts,
        )
        .map_err(|_| GeoError::Unavailable)?;
    let timer = resolver.borrow().as_ref().and_then(|resolve| {
        window
            .set_timeout_with_callback_and_timeout_and_arguments_0(
                resolve,
                i32::try_from(timeout_ms).unwrap_or(i32::MAX),
            )
            .ok()
    });
    // Declared after the closures, so it stops the watch before they are dropped.
    let _guard = WatchGuard {
        window,
        geo,
        watch_id,
        timer,
    };

    let _ = JsFuture::from(promise).await;
    best.get()
        .ok_or_else(|| failure.get().unwrap_or(GeoError::Timeout))
}

/// True when the geolocation permission is already granted (Permissions API; false when unknown).
pub async fn permission_granted() -> bool {
    async fn state() -> Option<String> {
        let nav = web_sys::window()?.navigator();
        let perms = Reflect::get(nav.as_ref(), &"permissions".into())
            .ok()
            .filter(|v| !v.is_undefined())?;
        let query: Function = Reflect::get(&perms, &"query".into())
            .ok()?
            .dyn_into()
            .ok()?;
        let arg = js_sys::Object::new();
        Reflect::set(&arg, &"name".into(), &"geolocation".into()).ok()?;
        let promise: Promise = query.call1(&perms, &arg).ok()?.dyn_into().ok()?;
        let status = JsFuture::from(promise).await.ok()?;
        Reflect::get(&status, &"state".into()).ok()?.as_string()
    }
    state().await.as_deref() == Some("granted")
}

fn fix_from_position(pos: &JsValue) -> Option<Fix> {
    let coords = Reflect::get(pos, &"coords".into()).ok()?;
    let num = |key: &str| Reflect::get(&coords, &key.into()).ok()?.as_f64();
    Some(Fix {
        lat: num("latitude")?,
        lng: num("longitude")?,
        accuracy_m: num("accuracy")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_position_error_codes() {
        assert_eq!(geo_error_from_code(1), GeoError::Denied);
        assert_eq!(geo_error_from_code(2), GeoError::Unavailable);
        assert_eq!(geo_error_from_code(3), GeoError::Timeout);
        assert_eq!(geo_error_from_code(0), GeoError::Unavailable);
        assert_eq!(geo_error_from_code(99), GeoError::Unavailable);
    }

    fn fix(accuracy_m: f64) -> Fix {
        Fix {
            lat: 50.0,
            lng: 4.0,
            accuracy_m,
        }
    }

    #[test]
    fn the_first_reading_is_kept_when_there_is_none_yet() {
        assert_eq!(better_fix(None, fix(3000.0)), fix(3000.0));
    }

    #[test]
    fn a_smaller_accuracy_replaces_a_coarser_one() {
        assert_eq!(better_fix(Some(fix(3000.0)), fix(40.0)), fix(40.0));
    }

    #[test]
    fn a_coarser_reading_never_replaces_a_better_one() {
        assert_eq!(better_fix(Some(fix(40.0)), fix(3000.0)), fix(40.0));
    }

    #[test]
    fn a_tie_goes_to_the_newer_reading() {
        let older = Fix {
            lat: 1.0,
            ..fix(40.0)
        };
        let newer = Fix {
            lat: 2.0,
            ..fix(40.0)
        };
        assert_eq!(better_fix(Some(older), newer), newer);
    }

    #[test]
    fn an_unusable_accuracy_does_not_replace_a_reading() {
        assert_eq!(better_fix(Some(fix(900.0)), fix(f64::NAN)), fix(900.0));
        assert_eq!(better_fix(Some(fix(f64::NAN)), fix(900.0)), fix(900.0));
    }
}

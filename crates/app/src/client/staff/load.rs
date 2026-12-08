//! Loading without flicker: fetched data stays visible while it refreshes, and skeleton rows
//! show up only when loading takes longer than [`SKELETON_DELAY_MS`].

use std::future::Future;

use dioxus::prelude::*;

use super::flow::SIGN_IN;
use super::map::is_auth_error;
use super::timing::sleep_ms;

/// Fast pages never show a skeleton.
pub const SKELETON_DELAY_MS: i32 = 300;

/// How often a staff page that follows the day fetches again while it is on screen.
pub const REFRESH_MS: u32 = 60_000;

/// The latest successful result of a server call. A refresh keeps the previous value until the
/// new one arrives. Made by [`use_loaded`], which sends a signed-out person to sign-in, or by
/// [`use_loaded_quiet`], which never navigates.
pub struct Loaded<T: 'static> {
    data: Signal<Option<T>>,
    failed: Signal<bool>,
    resource: Resource<()>,
}

impl<T> Clone for Loaded<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Loaded<T> {}

impl<T: Clone + 'static> Loaded<T> {
    pub fn get(&self) -> Option<T> {
        self.data.read().clone()
    }

    /// The last call failed. With [`use_loaded`] a lost session (401, 403) navigates instead of
    /// setting this; with [`use_loaded_quiet`] every failure, 401 and 403 included, only sets this.
    pub fn failed(&self) -> bool {
        *self.failed.read()
    }

    pub fn reload(&self) {
        let mut resource = self.resource;
        resource.restart();
    }

    /// Fetches again and waits for the result, so what is shown is current before the caller
    /// continues (a [`Self::reload`] only starts fetching). Use it after a save when the next
    /// step may open the saved item: an editor filled from the old list would show, and could
    /// save back, the values from before. A failed fetch falls back to a reload.
    pub async fn refresh<Fut>(&self, fetch: Fut)
    where
        Fut: Future<Output = Result<T, ServerFnError>>,
    {
        match fetch.await {
            Ok(value) => {
                let mut data = self.data;
                let mut failed = self.failed;
                data.set(Some(value));
                failed.set(false);
            }
            Err(_) => self.reload(),
        }
    }
}

/// Runs `fetch` on mount and again whenever a signal it reads changes or [`Loaded::reload`] is
/// called. A lost session (401, 403) sends the person to sign-in.
pub fn use_loaded<T, F, Fut>(fetch: F) -> Loaded<T>
where
    T: 'static,
    F: FnMut() -> Fut + 'static,
    Fut: Future<Output = Result<T, ServerFnError>> + 'static,
{
    use_loaded_with(fetch, true)
}

/// Like [`use_loaded`], but a failure never navigates away: the previous value stays and
/// [`Loaded::failed`] is set. For decoration such as a badge, where the page itself decides
/// what a lost session means.
pub fn use_loaded_quiet<T, F, Fut>(fetch: F) -> Loaded<T>
where
    T: 'static,
    F: FnMut() -> Fut + 'static,
    Fut: Future<Output = Result<T, ServerFnError>> + 'static,
{
    use_loaded_with(fetch, false)
}

fn use_loaded_with<T, F, Fut>(mut fetch: F, leave_on_auth_error: bool) -> Loaded<T>
where
    T: 'static,
    F: FnMut() -> Fut + 'static,
    Fut: Future<Output = Result<T, ServerFnError>> + 'static,
{
    let mut data = use_signal(|| None);
    let mut failed = use_signal(|| false);
    let resource = use_resource(move || {
        let request = fetch();
        async move {
            match request.await {
                Ok(value) => {
                    data.set(Some(value));
                    failed.set(false);
                }
                Err(e) if leave_on_auth_error && is_auth_error(&e) => {
                    navigator().replace(SIGN_IN);
                }
                Err(_) => failed.set(true),
            }
        }
    });
    Loaded {
        data,
        failed,
        resource,
    }
}

/// Grey placeholder rows, rendered only after [`SKELETON_DELAY_MS`].
#[component]
pub fn Skeleton(rows: usize) -> Element {
    let mut visible = use_signal(|| false);
    use_future(move || async move {
        sleep_ms(SKELETON_DELAY_MS).await;
        visible.set(true);
    });
    if !visible() {
        return rsx! {};
    }
    rsx! {
        div { class: "st-skeleton", aria_hidden: "true",
            for index in 0..rows {
                div { key: "{index}", class: "st-skeleton-row" }
            }
        }
    }
}

//! Keeping a page current while it is open.

use dioxus::prelude::*;

use super::env;

/// Calls `tick` every `period_ms` while the page is on screen; a hidden page skips the beat. Runs
/// for as long as the component lives.
pub fn use_visible_interval(period_ms: u32, mut tick: impl FnMut() + Copy + 'static) {
    use_effect(move || {
        spawn(async move {
            loop {
                env::sleep_ms(period_ms).await;
                if env::page_visible() {
                    tick();
                }
            }
        });
    });
}

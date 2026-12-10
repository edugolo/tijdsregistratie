//! Native `<dialog>` glue for the staff modals: opens it as a modal and gives the focus back to
//! whatever had it before.

use wasm_bindgen::JsCast;

use super::platform::focus;

/// The element that had the focus when a modal opened, so closing the modal can give it back.
pub struct Opener(Option<web_sys::HtmlElement>);

impl Opener {
    /// Moves the focus back to the opener, when it is still on the page.
    pub fn restore_focus(&self) {
        if let Some(element) = self.0.as_ref().filter(|element| element.is_connected()) {
            let _ = element.focus();
        }
    }
}

/// Opens the `<dialog id=dialog_id>` as a modal (top layer, inert background). The first element
/// with `autofocus` gets the focus; without one the title with `title_id` does, so a read-only
/// modal starts at its heading.
pub fn show(dialog_id: &str, title_id: &str) -> Opener {
    let Some(document) = web_sys::window().and_then(|window| window.document()) else {
        return Opener(None);
    };
    let opener = document
        .active_element()
        .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok());
    let dialog = document
        .get_element_by_id(dialog_id)
        .and_then(|element| element.dyn_into::<web_sys::HtmlDialogElement>().ok());
    if let Some(dialog) = dialog {
        if !dialog.open() {
            let _ = dialog.show_modal();
        }
        if dialog
            .query_selector("[autofocus]")
            .ok()
            .flatten()
            .is_none()
        {
            focus(&format!("#{title_id}"));
        }
    }
    Opener(opener)
}

/// Closes the dialog and gives the focus back to `opener`. Closing the dialog first lifts the
/// inert background, which the focus needs.
pub fn close(dialog_id: &str, opener: &Opener) {
    let dialog = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id(dialog_id))
        .and_then(|element| element.dyn_into::<web_sys::HtmlDialogElement>().ok());
    if let Some(dialog) = dialog {
        dialog.close();
    }
    opener.restore_focus();
}

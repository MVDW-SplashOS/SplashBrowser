//! Input methods (Chinese, Japanese, Korean, dead keys, emoji, the
//! compositor's text-input), as in Chrome on Linux: a GTK input method
//! context per page, on only while an editable element has focus (in a
//! password field with the password purpose, so input methods leave it
//! alone), its candidate window at the caret.
//!
//! Which element has focus and where its caret is come from SplashOS's
//! CEF ("text_input" messages, `render_widget_host_view_osr.cc`); a stock
//! CEF sends none, and the context then stays off.
//!
//! Every key goes to the input method first (Chromium's
//! InputMethodAuraLinux does the same): a key that only commits its own
//! character stays an ordinary key; otherwise the page sees keydown 229
//! ("Process") and the composition goes through `ime_set_composition` and
//! `ime_commit_text`.

use std::cell::{Cell, OnceCell, RefCell};

use cef::{CompositionUnderline, ImplBrowserHost, Range};
use gtk::gdk;
use gtk::prelude::*;
use gtk::subclass::prelude::ObjectSubclassIsExt;

use crate::webview::WebView;

/// Windows' VK_PROCESSKEY: a key the input method took.
const VK_PROCESSKEY: i32 = 0xe5;

/// No range (`UINT32_MAX`), for "at the composition or selection".
const NO_RANGE: Range = Range { from: u32::MAX, to: u32::MAX };

/// What the input method did during a key event, applied after it.
enum Pending {
    Commit(String),
    Preedit,
}

/// One view's input method.
#[derive(Default)]
pub(crate) struct Ime {
    context: OnceCell<gtk::IMMulticontext>,
    /// An editable element has focus (CEF says so).
    editable: Cell<bool>,
    password: Cell<bool>,
    /// The context has focus (editable, and the view has focus).
    active: Cell<bool>,
    composing: Cell<bool>,
    /// Inside `filter_keypress`: what the input method does waits.
    in_filter: Cell<bool>,
    pending: RefCell<Vec<Pending>>,
}

/// How a key event went.
pub(crate) enum Key {
    /// Not the input method's: send it as it is.
    Ordinary,
    /// The input method committed just this character: an ordinary key.
    Itself,
    /// The input method took it.
    Taken,
}

/// UTF-16 length of the first `chars` characters (CEF's ranges count UTF-16).
fn utf16_len(text: &str, chars: usize) -> u32 {
    text.chars().take(chars).map(char::len_utf16).sum::<usize>() as u32
}

/// A "text_input" message from CEF: the focused element of a page changed.
pub(crate) fn on_text_input(message: &serde_json::Value) {
    let Some(id) = message.get("browser").and_then(|v| v.as_i64()) else { return };
    let Some(view) = crate::webview::view_by_browser_id(id as i32) else { return };
    let editable = message.get("editable").and_then(|v| v.as_bool()).unwrap_or(false);
    let password = message.get("password").and_then(|v| v.as_bool()).unwrap_or(false);
    let caret = message
        .get("caret")
        .and_then(|v| v.as_array())
        .map(|a| a.iter().map(|n| n.as_i64().unwrap_or(0) as i32).collect::<Vec<_>>())
        .filter(|a| a.len() == 4);
    view.text_input_changed(editable, password, caret.map(|a| (a[0], a[1], a[2], a[3])));
}

impl WebView {
    fn ime(&self) -> &Ime {
        &self.imp().ime
    }

    /// The view's context, made on first use.
    fn ime_context(&self) -> &gtk::IMMulticontext {
        self.ime().context.get_or_init(|| {
            let context = gtk::IMMulticontext::new();
            context.set_client_widget(Some(self));
            let weak = self.downgrade();
            context.connect_commit(move |_, text| {
                if let Some(view) = weak.upgrade() {
                    view.ime_event(Pending::Commit(text.to_string()));
                }
            });
            let weak = self.downgrade();
            context.connect_preedit_changed(move |_| {
                if let Some(view) = weak.upgrade() {
                    view.ime_event(Pending::Preedit);
                }
            });
            // no surrounding text to offer (Chrome on Linux offers none either)
            context.connect_retrieve_surrounding(|_| false);
            context
        })
    }

    fn text_input_changed(&self, editable: bool, password: bool, caret: Option<(i32, i32, i32, i32)>) {
        let ime = self.ime();
        let changed = ime.editable.replace(editable) != editable || ime.password.replace(password) != password;
        if changed {
            log::debug!("text input: editable {editable}, password {password}");
            let context = self.ime_context();
            context.set_input_purpose(if password { gtk::InputPurpose::Password } else { gtk::InputPurpose::FreeForm });
            self.update_ime_focus(self.has_focus());
        }
        if let Some((x, y, w, h)) = caret.filter(|_| editable) {
            self.ime_context().set_cursor_location(&gdk::Rectangle::new(x, y, w.max(1), h.max(1)));
        }
    }

    /// The context has focus while the view has and an editable element has.
    pub(crate) fn update_ime_focus(&self, focused: bool) {
        let ime = self.ime();
        let want = ime.editable.get() && focused;
        if want == ime.active.get() {
            return;
        }
        let Some(context) = ime.context.get() else { return };
        ime.active.set(want);
        if want {
            context.focus_in();
        } else {
            // leaving: the composition so far stays, as in Chrome
            if ime.composing.replace(false)
                && let Some(host) = self.host()
            {
                host.ime_finish_composing_text(0);
            }
            context.reset();
            context.focus_out();
        }
    }

    /// Offers a key event to the input method.
    pub(crate) fn ime_key(&self, event: &gdk::Event, character: u16) -> Key {
        let ime = self.ime();
        let Some(context) = ime.context.get().filter(|_| ime.active.get()) else { return Key::Ordinary };
        let press = event.event_type() == gdk::EventType::KeyPress;
        ime.in_filter.set(true);
        let taken = context.filter_keypress(event);
        ime.in_filter.set(false);
        let pending = std::mem::take(&mut *ime.pending.borrow_mut());
        if !taken {
            self.apply_ime(pending);
            return Key::Ordinary;
        }
        if !press {
            self.apply_ime(pending);
            return Key::Taken;
        }
        let own = char::from_u32(character as u32).filter(|c| *c != '\0').map(String::from);
        if let ([Pending::Commit(text)], false) = (pending.as_slice(), ime.composing.get())
            && own.as_deref() == Some(text.as_str())
        {
            return Key::Itself;
        }
        if let Some(host) = self.host() {
            let key = cef::KeyEvent {
                type_: cef::KeyEventType::from(cef::sys::cef_key_event_type_t::KEYEVENT_RAWKEYDOWN),
                windows_key_code: VK_PROCESSKEY,
                ..Default::default()
            };
            host.send_key_event(Some(&key));
        }
        self.apply_ime(pending);
        Key::Taken
    }

    fn ime_event(&self, event: Pending) {
        if self.ime().in_filter.get() {
            self.ime().pending.borrow_mut().push(event);
        } else {
            self.apply_ime(vec![event]);
        }
    }

    fn apply_ime(&self, events: Vec<Pending>) {
        let Some(host) = self.host() else { return };
        let ime = self.ime();
        let commit_at = |from: usize| events[from..].iter().any(|e| matches!(e, Pending::Commit(_)));
        for (i, event) in events.iter().enumerate() {
            match event {
                Pending::Commit(text) => {
                    host.ime_commit_text(Some(&text.as_str().into()), Some(&NO_RANGE), 0);
                    ime.composing.set(false);
                }
                Pending::Preedit => {
                    let Some(context) = ime.context.get() else { continue };
                    let (text, _attrs, cursor) = context.preedit_string();
                    if text.is_empty() {
                        // cleared for a commit that follows: that replaces the
                        // composition (compositionend with the text, as in Chrome)
                        if commit_at(i + 1) {
                            continue;
                        }
                        if ime.composing.replace(false) {
                            host.ime_cancel_composition();
                        }
                        continue;
                    }
                    let length = utf16_len(&text, usize::MAX);
                    let at = utf16_len(&text, cursor.max(0) as usize);
                    // underlined in the text's colour (transparent: Blink's default)
                    let underline = CompositionUnderline { range: Range { from: 0, to: length }, ..Default::default() };
                    host.ime_set_composition(
                        Some(&text.as_str().into()),
                        Some(&[underline]),
                        Some(&NO_RANGE),
                        Some(&Range { from: at, to: at }),
                    );
                    ime.composing.set(true);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn utf16_lengths() {
        assert_eq!(super::utf16_len("にほん", 2), 2);
        assert_eq!(super::utf16_len("a😀b", usize::MAX), 4);
        assert_eq!(super::utf16_len("a😀b", 2), 3);
    }
}

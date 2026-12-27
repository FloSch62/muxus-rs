//! What a page's view does with WebKitGTK directly: its keys, its right-click menu, what it
//! tells of its page, its route, the question about an untrusted certificate
//! (`handleWebCertificateError`), and the windows pages open.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use gtk::gdk::ModifierType;
use gtk::gio::prelude::TlsCertificateExt;
use gtk::gio::{IOErrorEnum, ResolverError, SimpleAction, TlsCertificate, TlsCertificateFlags};
use gtk::glib::{self, Propagation};
use gtk::prelude::*;
use muxus_core::web_pages::WebPageKey;
use sha2::{Digest, Sha256};
use webkit2gtk::{
    ContextMenu, ContextMenuExt, ContextMenuItem, HitTestResult, HitTestResultExt, NetworkError,
    NetworkProxyMode, NetworkProxySettings, PolicyError, WebContextExt, WebView, WebViewExt,
    WebsiteDataManagerExt,
};
use wry::{WebViewBuilder, WebViewBuilderExtUnix, WebViewExtUnix};

use super::pages::{Shared, key_pressed};
use crate::failures::{LoadFailureKind, chromium_code};
use crate::keys::{BrowserKey, PageKeyAction, dom_code, dom_key, page_key_action};
use crate::protocol::PageEvent;
use crate::report;
use crate::request::proxy_url;

thread_local! {
    /// The views of the windows pages opened, until their windows close.
    static PAGE_WINDOWS: RefCell<HashMap<u64, wry::WebView>> = RefCell::default();
    static NEXT_PAGE_WINDOW: Cell<u64> = const { Cell::new(0) };
    /// Certificates being asked about, as `host fingerprint`.
    static ASKING: RefCell<HashSet<String>> = RefCell::default();
}

/// Whether this process draws through X11, where a view can be a part of the app's window.
pub(super) fn runs_on_x11() -> bool {
    gtk::gdk::Display::default().is_some_and(|display| display.is::<gdkx11::X11Display>())
}

/// A view inside the app's window is gone when that window is, whatever this process still
/// asks of it; GTK ends a program the display server refuses a request of, unless told that
/// such refusals are expected. They are from here on, for as long as the process runs.
pub(super) fn survive_display_errors() {
    if runs_on_x11() {
        gtk::gdk::error_trap_push();
    }
}

/// What a tab's view of a page knows of itself.
pub(super) struct PageHooks {
    pub view: u64,
    pub shared: Rc<Shared>,
    /// The app's window the view is a part of; none for a view in a window of its own.
    pub embedded: Option<u32>,
    /// The key held down, to tell a repeat from a press.
    pub held: Cell<Option<u16>>,
    /// What was last told of the page.
    pub told: RefCell<Option<PageEvent>>,
}

/// The key as a page would see it.
fn pressed_key(event: &gtk::gdk::EventKey, view: u64, repeat: bool) -> WebPageKey {
    let state = event.state();
    let keyval = event.keyval();
    let name = keyval
        .name()
        .map(|name| name.to_string())
        .unwrap_or_default();
    WebPageKey {
        view_id: view,
        key: dom_key(keyval.to_unicode(), &name),
        // X numbers its keys eight above Linux.
        code: dom_code(event.hardware_keycode().saturating_sub(8)).to_owned(),
        ctrl_key: state.contains(ModifierType::CONTROL_MASK),
        alt_key: state.contains(ModifierType::MOD1_MASK),
        shift_key: state.contains(ModifierType::SHIFT_MASK),
        meta_key: state.intersects(ModifierType::SUPER_MASK | ModifierType::META_MASK),
        repeat,
    }
}

/// Back, forward and reload, as the browser's keys and the app's buttons ask for them.
pub(super) fn run_browser_key(webview: &WebView, key: BrowserKey) {
    match key {
        BrowserKey::Back => {
            if webview.can_go_back() {
                webview.go_back();
            }
        }
        BrowserKey::Forward => {
            if webview.can_go_forward() {
                webview.go_forward();
            }
        }
        BrowserKey::Reload => webview.reload(),
        BrowserKey::ReloadIgnoringCache => webview.reload_bypass_cache(),
    }
}

/// Send every request of the page's session through the SOCKS5 proxy at `port`, name lookups
/// included, or straight from this computer without one (never through a proxy of the
/// desktop, as Electron's `mode: 'direct'`).
pub(super) fn set_proxy(webview: &WebView, port: Option<u16>) {
    let Some(manager) = webview.website_data_manager() else {
        return;
    };
    match port {
        Some(port) => {
            let mut settings = NetworkProxySettings::new(Some(proxy_url(port).as_str()), &[]);
            manager.set_network_proxy_settings(NetworkProxyMode::Custom, Some(&mut settings));
        }
        None => manager.set_network_proxy_settings(NetworkProxyMode::NoProxy, None),
    }
}

/// What went wrong with a load, by the kinds the app has words for.
fn failure_kind(error: &glib::Error) -> LoadFailureKind {
    if let Some(error) = error.kind::<ResolverError>() {
        return match error {
            ResolverError::NotFound | ResolverError::TemporaryFailure => {
                LoadFailureKind::NameNotFound
            }
            _ => LoadFailureKind::Other,
        };
    }
    if let Some(error) = error.kind::<IOErrorEnum>() {
        return match error {
            IOErrorEnum::Cancelled => LoadFailureKind::Aborted,
            IOErrorEnum::HostNotFound => LoadFailureKind::NameNotFound,
            IOErrorEnum::ConnectionRefused => LoadFailureKind::ConnectionRefused,
            IOErrorEnum::TimedOut => LoadFailureKind::TimedOut,
            IOErrorEnum::HostUnreachable | IOErrorEnum::NetworkUnreachable => {
                LoadFailureKind::Unreachable
            }
            IOErrorEnum::ProxyFailed
            | IOErrorEnum::ProxyAuthFailed
            | IOErrorEnum::ProxyNeedAuth
            | IOErrorEnum::ProxyNotAllowed => LoadFailureKind::ProxyFailed,
            _ => LoadFailureKind::Other,
        };
    }
    if let Some(error) = error.kind::<PolicyError>() {
        return match error {
            // A navigation the view's rules turned down, or one that became a download.
            PolicyError::FrameLoadInterruptedByPolicyChange => LoadFailureKind::Aborted,
            _ => LoadFailureKind::Other,
        };
    }
    if error.kind::<gtk::gio::TlsError>().is_some() {
        return LoadFailureKind::Certificate;
    }
    match error.kind::<NetworkError>() {
        Some(NetworkError::Cancelled) => LoadFailureKind::Aborted,
        _ => LoadFailureKind::Other,
    }
}

fn tell_state(webview: &WebView, hooks: &PageHooks) {
    let state = PageEvent::State {
        view: hooks.view,
        url: webview.uri().map(Into::into).unwrap_or_default(),
        title: webview.title().map(Into::into).unwrap_or_default(),
        loading: webview.is_loading(),
        can_go_back: webview.can_go_back(),
        can_go_forward: webview.can_go_forward(),
    };
    let mut told = hooks.told.borrow_mut();
    if told.as_ref() != Some(&state) {
        report(&state);
        *told = Some(state);
    }
}

/// A tab's view of a page: its keys (the app's commands come first, then the browser's own),
/// its menu, what it tells the app of the page, and the certificate question.
pub(super) fn attach_page(webview: &WebView, hooks: Rc<PageHooks>) {
    let page = hooks.clone();
    webview.connect_key_press_event(move |webview, event| {
        let code = event.hardware_keycode();
        let repeat = page.held.replace(Some(code)) == Some(code);
        let (taken, browser) = key_pressed(&page.shared, pressed_key(event, page.view, repeat));
        if let Some(browser) = browser {
            run_browser_key(webview, browser);
        }
        if taken {
            Propagation::Stop
        } else {
            Propagation::Proceed
        }
    });
    let page = hooks.clone();
    webview.connect_key_release_event(move |_, _| {
        page.held.set(None);
        Propagation::Proceed
    });
    let page = hooks.clone();
    webview.connect_button_press_event(move |webview, _| {
        // A press in the page makes its pane the active one; in the app's window the page
        // takes the keyboard with it.
        if let Some(parent) = page.embedded {
            super::x11::give_keyboard(webview, page.view, parent);
        }
        report(&PageEvent::Pressed { view: page.view });
        Propagation::Proceed
    });
    if hooks.embedded.is_some() {
        let view = hooks.view;
        super::x11::hear_keys(webview);
        webview.connect_destroy(move |webview| super::x11::forget(webview, view));
    }

    let page = hooks.clone();
    webview.connect_load_changed(move |webview, _| tell_state(webview, &page));
    let page = hooks.clone();
    webview.connect_uri_notify(move |webview| tell_state(webview, &page));
    let page = hooks.clone();
    webview.connect_title_notify(move |webview| tell_state(webview, &page));
    let page = hooks.clone();
    webview.connect_is_loading_notify(move |webview| tell_state(webview, &page));
    let page = hooks.clone();
    webview.connect_load_failed(move |webview, _, uri, error| {
        let through_proxy = page.shared.proxy.get().is_some();
        let code = chromium_code(failure_kind(error), through_proxy, error.message());
        if code != crate::failures::ABORTED {
            report(&PageEvent::Failed {
                view: page.view,
                code,
                description: error.message().to_owned(),
                url: uri.to_owned(),
            });
        }
        tell_state(webview, &page);
        // The tab says what went wrong, in place of WebKit's own page.
        true
    });
    let page = hooks.clone();
    webview.connect_web_process_terminated(move |_, _| {
        report(&PageEvent::Crashed { view: page.view });
    });
    webview.connect_context_menu(|webview, menu, _, hit| {
        context_menu(webview, menu, hit);
        // Show the menu, with our items in place of WebKit's.
        false
    });
    let page = hooks;
    webview.connect_load_failed_with_tls_errors(move |webview, uri, certificate, errors| {
        ask_about_certificate(webview, uri, certificate, errors, Some(page.clone()));
        true
    });
}

/// A window a page opened: the browser's keys, the menu and the certificate question.
fn attach_popup(webview: &WebView) {
    webview.connect_key_press_event(|webview, event| {
        let key = pressed_key(event, 0, false);
        match page_key_action(&key, &HashSet::new(), false) {
            PageKeyAction::Browser(browser) => {
                run_browser_key(webview, browser);
                Propagation::Stop
            }
            PageKeyAction::CloseTab => {
                if let Some(window) = webview
                    .toplevel()
                    .and_then(|top| top.downcast::<gtk::Window>().ok())
                {
                    window.close();
                }
                Propagation::Stop
            }
            _ => Propagation::Proceed,
        }
    });
    webview.connect_context_menu(|webview, menu, _, hit| {
        context_menu(webview, menu, hit);
        false
    });
    webview.connect_load_failed_with_tls_errors(|webview, uri, certificate, errors| {
        ask_about_certificate(webview, uri, certificate, errors, None);
        true
    });
}

/// No right-click menu at all: the topology window is the app's dialog, and the app shows
/// none there.
pub(super) fn without_context_menu(webview: &WebView) {
    webview.connect_context_menu(|_, _, _, _| true);
}

/// What the page's edit state allows, as Chromium's `editFlags` put it: cut a selection in a
/// field, copy any selection, paste into a field.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct EditFlags {
    can_cut: bool,
    can_copy: bool,
    can_paste: bool,
}

impl EditFlags {
    fn new(editable: bool, selection: bool) -> Self {
        Self {
            can_cut: editable && selection,
            can_copy: selection,
            can_paste: editable,
        }
    }
}

/// What an item of the menu does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MenuAction {
    Back,
    Forward,
    Reload,
    CopyLink,
    Edit(&'static str),
}

/// One item of the menu: its label, whether it is enabled, and what it does.
type MenuEntry = (&'static str, bool, MenuAction);

/// The items of a page's menu (`pageMenu` in `web-pages.ts`), `None` for a separator: Back
/// and Forward while there is history that way, Reload, the address of an http(s) link
/// under the pointer, then Cut, Copy and Paste as the page's edit state allows.
fn menu_entries(
    back: bool,
    forward: bool,
    on_link: bool,
    edit: EditFlags,
) -> Vec<Option<MenuEntry>> {
    let mut entries = vec![
        Some(("Back", back, MenuAction::Back)),
        Some(("Forward", forward, MenuAction::Forward)),
        Some(("Reload", true, MenuAction::Reload)),
        None,
    ];
    if on_link {
        entries.push(Some(("Copy link address", true, MenuAction::CopyLink)));
        entries.push(None);
    }
    entries.extend([
        Some(("Cut", edit.can_cut, MenuAction::Edit("Cut"))),
        Some(("Copy", edit.can_copy, MenuAction::Edit("Copy"))),
        Some(("Paste", edit.can_paste, MenuAction::Edit("Paste"))),
    ]);
    entries
}

/// Replace WebKit's own menu (with its link, image and input method items) by the items
/// the Electron app shows.
fn context_menu(webview: &WebView, menu: &ContextMenu, hit: &HitTestResult) {
    let edit = EditFlags::new(hit.context_is_editable(), hit.context_is_selection());
    let link = hit
        .link_uri()
        .map(String::from)
        .filter(|link| hit.context_is_link() && crate::request::is_window_url(link));
    menu.remove_all();
    let entries = menu_entries(
        webview.can_go_back(),
        webview.can_go_forward(),
        link.is_some(),
        edit,
    );
    for (index, entry) in entries.into_iter().enumerate() {
        let Some((label, enabled, run)) = entry else {
            menu.append(&ContextMenuItem::new_separator());
            continue;
        };
        // WebKit puts the menu's actions in a group of their own, so the names only need to
        // differ within this menu.
        let action = SimpleAction::new(&format!("muxus-menu-{index}"), None);
        action.set_enabled(enabled);
        let view = webview.downgrade();
        let link = link.clone();
        action.connect_activate(move |_, _| {
            let Some(view) = view.upgrade() else { return };
            match run {
                MenuAction::Back => view.go_back(),
                MenuAction::Forward => view.go_forward(),
                MenuAction::Reload => view.reload(),
                MenuAction::Edit(command) => view.execute_editing_command(command),
                MenuAction::CopyLink => {
                    if let Some(link) = &link {
                        gtk::Clipboard::get(&gtk::gdk::SELECTION_CLIPBOARD).set_text(link);
                    }
                }
            }
        });
        menu.append(&ContextMenuItem::from_gaction(&action, label, None));
    }
}

/// `SHA-256 AB:CD:…` of the certificate as sent.
fn fingerprint(certificate: &TlsCertificate) -> String {
    let der = certificate
        .certificate()
        .map(|bytes| bytes.to_vec())
        .unwrap_or_default();
    let hex: Vec<String> = Sha256::digest(&der)
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect();
    format!("SHA-256 {}", hex.join(":"))
}

/// Why the certificate is not trusted, one reason per line.
fn describe(errors: TlsCertificateFlags) -> String {
    let reasons = [
        (
            TlsCertificateFlags::UNKNOWN_CA,
            "It is not signed by an authority this computer trusts.",
        ),
        (
            TlsCertificateFlags::BAD_IDENTITY,
            "It was not issued for this address.",
        ),
        (TlsCertificateFlags::NOT_ACTIVATED, "It is not valid yet."),
        (TlsCertificateFlags::EXPIRED, "It has expired."),
        (TlsCertificateFlags::REVOKED, "It has been revoked."),
        (
            TlsCertificateFlags::INSECURE,
            "It uses an insecure algorithm.",
        ),
    ];
    let lines: Vec<&str> = reasons
        .iter()
        .filter(|(flag, _)| errors.contains(*flag))
        .map(|(_, reason)| *reason)
        .collect();
    if lines.is_empty() {
        "It could not be checked.".to_owned()
    } else {
        lines.join("\n")
    }
}

/// Chromium's number and name for a certificate that was not accepted.
fn certificate_failure(errors: TlsCertificateFlags) -> (i32, &'static str) {
    if errors.contains(TlsCertificateFlags::BAD_IDENTITY) {
        (-200, "ERR_CERT_COMMON_NAME_INVALID")
    } else if errors.intersects(TlsCertificateFlags::EXPIRED | TlsCertificateFlags::NOT_ACTIVATED) {
        (-201, "ERR_CERT_DATE_INVALID")
    } else if errors.contains(TlsCertificateFlags::UNKNOWN_CA) {
        (-202, "ERR_CERT_AUTHORITY_INVALID")
    } else if errors.contains(TlsCertificateFlags::REVOKED) {
        (-206, "ERR_CERT_REVOKED")
    } else if errors.contains(TlsCertificateFlags::INSECURE) {
        (-208, "ERR_CERT_WEAK_SIGNATURE_ALGORITHM")
    } else {
        (-207, "ERR_CERT_INVALID")
    }
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

/// What a window a page opened shows when the certificate was not accepted and there is no
/// page to go back to.
fn refused_page(host: &str) -> String {
    format!(
        "<!doctype html><meta charset=\"utf-8\"><meta name=\"color-scheme\" content=\"light dark\">\
         <title>Certificate not trusted</title>\
         <body style=\"font: 15px system-ui, sans-serif; margin: 4em auto; max-width: 36em\">\
         <h2>Certificate not trusted</h2>\
         <p>The certificate of {} is not trusted, so the page was not opened.</p>\
         <p>Reload (F5) to be asked again.</p></body>",
        escape_html(host)
    )
}

/// Internal web consoles often use self-signed certificates. Ask once per certificate instead
/// of refusing outright, the way a browser's "proceed anyway" does. A yes trusts the
/// certificate for its host in this page's session only, until the session ends. A no leaves
/// a tab's view saying so (the load failed), and a window a page opened where it was.
fn ask_about_certificate(
    webview: &WebView,
    uri: &str,
    certificate: &TlsCertificate,
    errors: TlsCertificateFlags,
    page: Option<Rc<PageHooks>>,
) {
    let parsed = url::Url::parse(uri).ok();
    let host_name = parsed
        .as_ref()
        .and_then(|url| url.host_str())
        .unwrap_or(uri)
        .to_owned();
    // `new URL(url).host`: the name, with a port that is not the scheme's own.
    let host = match parsed.as_ref().and_then(url::Url::port) {
        Some(port) => format!("{host_name}:{port}"),
        None => host_name.clone(),
    };
    let fingerprint = fingerprint(certificate);
    let key = format!("{host} {fingerprint}");
    // A page that fails again while the question is open asks once, not twice.
    if !ASKING.with(|asking| asking.borrow_mut().insert(key.clone())) {
        return;
    }
    // A view inside the app's window has no window of this process to hold the question.
    let parent = webview
        .toplevel()
        .and_then(|widget| widget.downcast::<gtk::Window>().ok())
        .filter(|_| page.as_ref().is_none_or(|page| page.embedded.is_none()));
    let flags = if parent.is_some() {
        gtk::DialogFlags::MODAL | gtk::DialogFlags::DESTROY_WITH_PARENT
    } else {
        gtk::DialogFlags::empty()
    };
    let dialog = gtk::MessageDialog::new(
        parent.as_ref(),
        flags,
        gtk::MessageType::Warning,
        gtk::ButtonsType::None,
        &format!("The certificate of {host} is not trusted."),
    );
    dialog.set_title("Certificate not trusted");
    dialog.set_secondary_text(Some(&format!(
        "{}\n\n{fingerprint}\n\nContinue only if you expect this certificate, such as a device's self-signed one.",
        describe(errors)
    )));
    dialog.add_button("Go back", gtk::ResponseType::Cancel);
    dialog.add_button("Continue anyway", gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    let (webview, certificate, uri) = (webview.clone(), certificate.clone(), uri.to_owned());
    let answered = Cell::new(false);
    dialog.connect_response(move |dialog, response| {
        // Closing the dialog answers it once more (`DeleteEvent`); the first answer counts.
        if answered.replace(true) {
            return;
        }
        dialog.close();
        ASKING.with(|asking| asking.borrow_mut().remove(&key));
        if response == gtk::ResponseType::Accept {
            if let Some(context) = webview.context() {
                context.allow_tls_certificate_for_host(&certificate, &host_name);
            }
            webview.load_uri(&uri);
        } else if let Some(page) = &page {
            let (code, description) = certificate_failure(errors);
            report(&PageEvent::Failed {
                view: page.view,
                code,
                description: description.to_owned(),
                url: uri.clone(),
            });
        } else if webview.can_go_back() {
            webview.go_back();
        } else {
            webview.load_alternate_html(&refused_page(&host), &uri, None);
        }
    });
    dialog.set_keep_above(true);
    dialog.show_all();
    dialog.present();
}

/// A window for a page a page opened: related to its opener, so it shares the page's session
/// and route, with the same rules. It belongs to the page's process and goes with it.
pub(super) fn open_page_window(url: &str, opener: &WebView) -> Option<WebView> {
    let window = gtk::Window::new(gtk::WindowType::Toplevel);
    window.set_title(url);
    window.set_default_size(1000, 700);
    window.set_icon_name(Some("muxus"));
    let container = gtk::Box::new(gtk::Orientation::Vertical, 0);
    window.add(&container);
    window.show_all();
    let titled = window.clone();
    let built = super::guarded(WebViewBuilder::new())
        .with_related_view(opener.clone())
        .with_focused(true)
        .with_document_title_changed_handler(move |title| {
            if !title.is_empty() {
                titled.set_title(&title);
            }
        })
        .build_gtk(&container);
    let page = match built {
        Ok(page) => page,
        Err(_) => {
            window.close();
            return None;
        }
    };
    let view = page.webview();
    attach_popup(&view);
    // `window.close()` from the page closes its window.
    let closing = window.clone();
    view.connect_close(move |_| closing.close());
    let id = NEXT_PAGE_WINDOW.with(|next| {
        next.set(next.get() + 1);
        next.get()
    });
    PAGE_WINDOWS.with(|windows| windows.borrow_mut().insert(id, page));
    window.connect_destroy(move |_| {
        // Drop the view once GTK is done tearing the window down.
        glib::idle_add_local_once(move || {
            PAGE_WINDOWS.with(|windows| windows.borrow_mut().remove(&id));
        });
    });
    Some(view)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn says_why_a_certificate_is_not_trusted() {
        assert_eq!(
            describe(TlsCertificateFlags::UNKNOWN_CA | TlsCertificateFlags::EXPIRED),
            "It is not signed by an authority this computer trusts.\nIt has expired."
        );
        assert_eq!(
            describe(TlsCertificateFlags::GENERIC_ERROR),
            "It could not be checked."
        );
    }

    #[test]
    fn escapes_the_host_on_the_refusal_page() {
        assert!(refused_page("<x>").contains("&lt;x&gt;"));
    }

    #[test]
    fn numbers_a_refused_certificate_as_chromium_does() {
        assert_eq!(certificate_failure(TlsCertificateFlags::UNKNOWN_CA).0, -202);
        assert_eq!(certificate_failure(TlsCertificateFlags::EXPIRED).0, -201);
        assert_eq!(
            certificate_failure(
                TlsCertificateFlags::BAD_IDENTITY | TlsCertificateFlags::UNKNOWN_CA
            ),
            (-200, "ERR_CERT_COMMON_NAME_INVALID")
        );
        assert_eq!(
            certificate_failure(TlsCertificateFlags::GENERIC_ERROR).0,
            -207
        );
    }

    #[test]
    fn the_menu_has_the_items_of_the_electron_app() {
        let shown = |back, forward, link, edit| -> Vec<Option<(&str, bool)>> {
            menu_entries(back, forward, link, edit)
                .iter()
                .map(|entry| entry.map(|(label, enabled, _)| (label, enabled)))
                .collect()
        };
        // A page with history behind it, right-clicked on its text.
        assert_eq!(
            shown(true, false, false, EditFlags::new(false, false)),
            [
                Some(("Back", true)),
                Some(("Forward", false)),
                Some(("Reload", true)),
                None,
                Some(("Cut", false)),
                Some(("Copy", false)),
                Some(("Paste", false)),
            ]
        );
        // On a link, its address can be copied.
        assert_eq!(
            shown(false, false, true, EditFlags::new(false, false))[3..6],
            [None, Some(("Copy link address", true)), None]
        );
        // Selected text in a field: everything to edit with.
        assert_eq!(
            EditFlags::new(true, true),
            EditFlags {
                can_cut: true,
                can_copy: true,
                can_paste: true
            }
        );
        // Selected page text copies; an empty field pastes.
        assert_eq!(
            EditFlags::new(false, true),
            EditFlags {
                can_cut: false,
                can_copy: true,
                can_paste: false
            }
        );
        assert_eq!(
            EditFlags::new(true, false),
            EditFlags {
                can_cut: false,
                can_copy: false,
                can_paste: true
            }
        );
    }
}

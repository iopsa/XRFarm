//! Shared chrome: header pills, footer pills, toasts, modal shell,
//! icons, and the panel effects (dot-grid spotlight, count-up,
//! magnetic buttons). Original code; design values match the
//! current panel.

use crate::model::{avatar_fallback_url, humanize_uptime};
use crate::state::{use_app, Route, ToastKind};
use leptos::prelude::*;
use wasm_bindgen::prelude::*;

/// Stroke icon set (own paths, FontAwesome stand-ins).
pub fn icon(name: &str) -> impl IntoView {
    let inner = match name {
        "console" => {
            r#"<rect x="3" y="4" width="18" height="16" rx="3"/><path d="m7 9 3 3-3 3M12.5 15H17"/>"#
        }
        "log" => {
            r#"<path d="M6 3h9l4 4v14a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1Z"/><path d="M14 3v5h5M8.5 13h7M8.5 17h5"/>"#
        }
        "bots" => {
            r#"<rect x="4" y="8" width="16" height="11" rx="3"/><path d="M12 8V4"/><circle cx="12" cy="4" r="1.4"/><circle cx="9" cy="13" r="1" fill="currentColor" stroke="none"/><circle cx="15" cy="13" r="1" fill="currentColor" stroke="none"/><path d="M9.5 16.5h5"/>"#
        }
        "config" => {
            r#"<path d="M4 7h9M17 7h3M4 17h3M11 17h9"/><circle cx="15" cy="7" r="2.2"/><circle cx="9" cy="17" r="2.2"/>"#
        }
        "mass" => {
            r#"<rect x="3" y="3" width="8" height="8" rx="2"/><rect x="13" y="3" width="8" height="8" rx="2"/><rect x="3" y="13" width="8" height="8" rx="2"/><path d="M17 13v8M13 17h8"/>"#
        }
        "wrench" => {
            r#"<path d="M14.7 6.3a4.5 4.5 0 0 0-6 6L3 18l3 3 5.7-5.7a4.5 4.5 0 0 0 6-6L14 13l-3-3 3.7-3.7Z"/>"#
        }
        "key" => {
            r#"<circle cx="8" cy="15" r="4.5"/><path d="m11.2 11.8 8.3-8.3M16 7l3 3M13.5 9.5l2.5 2.5"/>"#
        }
        "gift" => {
            r#"<rect x="3" y="8" width="18" height="4" rx="1"/><path d="M5 12v9h14v-9M12 8v13M12 8H7.5a2.5 2.5 0 1 1 2.5-2.5c1.2 0 2 1.3 2 2.5Zm0 0h4.5a2.5 2.5 0 1 0-2.5-2.5C12.8 5.5 12 6.8 12 8Z"/>"#
        }
        "pause" => r#"<path d="M9 5v14M15 5v14"/>"#,
        "play" => r#"<path d="M7 4.5v15l13-7.5Z"/>"#,
        "rocket" => {
            r#"<path d="M12 15c5-3.5 7-8.5 7-12-3.5 0-8.5 2-12 7l-2.5-.5L6 12l-1.5 2.5L7 13c1.2 1.2 3 2 5 2Z"/><circle cx="14.5" cy="9.5" r="1.8"/><path d="M7 13c-1.5 1-2.5 3-3 5 2-.5 4-1.5 5-3"/>"#
        }
        "hand" => {
            r#"<path d="M8 11V5.5a1.5 1.5 0 0 1 3 0V11m0-6.5v-1a1.5 1.5 0 0 1 3 0V11m0-6a1.5 1.5 0 0 1 3 0v7m0-4a1.5 1.5 0 0 1 3 0v5a7 7 0 0 1-7 7h-1c-2.8 0-4.5-1.2-6-3.5L4 13c-.6-1 .8-2.2 1.8-1.4L8 13"/>"#
        }
        "trash" => r#"<path d="M4 7h16M9 7V4h6v3m-8 0 1 13h8l1-13M10 11v6M14 11v6"/>"#,
        "gamepad" => {
            r#"<rect x="2.5" y="7" width="19" height="11" rx="5.5"/><path d="M7.5 10.5v4M5.5 12.5h4"/><circle cx="16" cy="11" r=".6" fill="currentColor"/><circle cx="18.5" cy="14" r=".6" fill="currentColor"/>"#
        }
        "clock" => r#"<circle cx="12" cy="12" r="9"/><path d="M12 7v5l3.5 2"/>"#,
        "clone" => {
            r#"<rect x="8" y="8" width="12" height="12" rx="2"/><path d="M16 8V6a2 2 0 0 0-2-2H6a2 2 0 0 0-2 2v8a2 2 0 0 0 2 2h2"/>"#
        }
        "copy" => {
            r#"<rect x="9" y="9" width="11" height="11" rx="2"/><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"/>"#
        }
        "sun" => {
            r#"<circle cx="12" cy="12" r="4"/><path d="M12 2v2m0 16v2M4.9 4.9l1.4 1.4m11.4 11.4 1.4 1.4M2 12h2m16 0h2M4.9 19.1l1.4-1.4M17.7 6.3l1.4-1.4"/>"#
        }
        "moon" => r#"<path d="M20 13.5A8.5 8.5 0 1 1 10.5 4a7 7 0 0 0 9.5 9.5Z"/>"#,
        "angle-down" => r#"<path d="m5 9 7 7 7-7"/>"#,
        "spinner" => r#"<path d="M12 3a9 9 0 1 0 9 9"/>"#,
        "check" => r#"<path d="m4 12.5 5 5L20 6.5"/>"#,
        "eye" => {
            r#"<path d="M2.5 12S6 5 12 5s9.5 7 9.5 7-3.5 7-9.5 7S2.5 12 2.5 12Z"/><circle cx="12" cy="12" r="3"/>"#
        }
        "eye-off" => {
            r#"<path d="M4 4l16 16M9.9 6.2A9.6 9.6 0 0 1 12 6c6 0 9.5 6 9.5 6a17 17 0 0 1-3 3.7M6.6 7.6A16.4 16.4 0 0 0 2.5 12S6 18 12 18c1.5 0 2.9-.4 4.1-1"/>"#
        }
        "download" => r#"<path d="M12 3v12m0 0 4.5-4.5M12 15 7.5 10.5M4 19h16"/>"#,
        "ban" => r#"<circle cx="12" cy="12" r="9"/><path d="M5.5 5.5l13 13"/>"#,
        "info" => r#"<circle cx="12" cy="12" r="9"/><path d="M12 11v6M12 7.5v.5"/>"#,
        "restart" => r#"<path d="M20 12a8 8 0 1 1-2.3-5.6M20 3v4h-4"/>"#,
        "power" => r#"<path d="M12 3v8"/><path d="M6.3 6.5a8 8 0 1 0 11.4 0"/>"#,
        _ => r#"<path d="M5 5l14 14M19 5L5 19"/>"#,
    };
    let class = if name == "spinner" {
        "fa fa--spin"
    } else {
        "fa"
    };
    view! {
        <svg class=class viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2"
            stroke-linecap="round" stroke-linejoin="round" inner_html=inner></svg>
    }
}

/// Transparent panel logo (user choice B 2026-12-22): no tile,
/// orange X stroke + theme stroke (white in dark, dark in light
/// via --logo-stroke) + green leaf. Accent picker never recolors
/// it. Favicon/PWA/README keep the boxed /logo.png variant.
pub fn logo(class: &'static str) -> impl IntoView {
    view! {
        <svg class=class viewBox="0 0 100 100" role="img" aria-label="XinuRustyFarm logo">
            <path d="M64 36 L28 72" stroke="var(--logo-stroke)" stroke-width="13" stroke-linecap="round" fill="none"/>
            <path d="M28 36 L64 72" stroke="#e86a2c" stroke-width="13" stroke-linecap="round" fill="none"/>
            <path d="M68 32 C68 21 75 14 86 14 C86 25 79 32 68 32Z" fill="#22c55e"/>
        </svg>
    }
}

/// `on:error` handler for avatar `<img>`s: swap in the fallback
/// asset exactly once (guarded, so a missing fallback cannot loop).
/// Pages rendering `bot.avatar_url()` should attach this — or render
/// `bot.avatar_initial()` — so a broken Steam CDN image never shows.
pub fn avatar_fallback_on_error(ev: &web_sys::Event) {
    let Some(target) = ev.current_target() else {
        return;
    };
    let Ok(img) = target.dyn_into::<web_sys::HtmlElement>() else {
        return;
    };
    let fallback = avatar_fallback_url();
    if img.get_attribute("src").as_deref() != Some(fallback) {
        let _ = img.set_attribute("src", fallback);
    }
}

/// Cursor spotlight dot-grid: CSS vars on <html>, smoothed with lerp
/// in requestAnimationFrame (locked 0.30 strength / 140px in CSS).
/// Always-on by design (user-locked): lit from first paint at the
/// CSS default position (50%/40%) and never fades out on pointer
/// leave / window blur. Registered once. Deliberately NOT gated
/// by hover, pointer type, or viewport width (user order
/// 2026-12-21: the glow must always be lit, including on
/// coarse-pointer / narrow setups; it follows touch drags via
/// pointermove and otherwise stays lit at the last position).
pub fn use_dot_tracking() {
    let started = StoredValue::new(false);
    Effect::new(move |_| {
        if started.get_value() {
            return;
        }
        started.set_value(true);
        let Some(window) = web_sys::window() else {
            return;
        };
        // Start lit at the CSS default spot (50% / 40% of the
        // viewport) so the glow is visible before any pointer move
        // and the first move glides from there instead of jumping
        // in from the corner.
        let start = (
            window
                .inner_width()
                .ok()
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
                * 0.5,
            window
                .inner_height()
                .ok()
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
                * 0.4,
        );
        let target = std::rc::Rc::new(std::cell::Cell::new(start));
        let current = std::rc::Rc::new(std::cell::Cell::new(start));
        if let Some(root) = window.document().and_then(|d| d.document_element()) {
            let style = root.unchecked_ref::<web_sys::HtmlElement>().style();
            let _ = style.set_property("--dot-x", &format!("{}px", start.0));
            let _ = style.set_property("--dot-y", &format!("{}px", start.1));
            let _ = style.set_property("--dot-alpha", "1");
        }
        let running = std::rc::Rc::new(std::cell::Cell::new(false));

        let target_move = target.clone();
        let current_move = current.clone();
        let running_move = running.clone();
        let on_move = Closure::wrap(Box::new(move |ev: web_sys::PointerEvent| {
            target_move.set((ev.client_x() as f64, ev.client_y() as f64));
            // Card edge highlight: store the cursor position LOCAL to
            // the hovered card (--edge-x/--edge-y). The vars stay on
            // the element after the pointer leaves, so the outline
            // gradient is frozen at the exit point and the opacity
            // fade-out is actually visible. With the old global
            // --dot-x/--dot-y + background-attachment:fixed the
            // gradient centre followed the cursor away, so the edge
            // vanished instantly and the fade never showed.
            if let Some(target) = ev.target() {
                if let Ok(el) = target.dyn_into::<web_sys::Element>() {
                    if let Ok(Some(card)) = el.closest(
                        ".bot,.info-cards,.card,.mass-bot,.setup__card,.modal__main,.tabs button",
                    ) {
                        let rect = card.get_bounding_client_rect();
                        if let Ok(html) = card.dyn_into::<web_sys::HtmlElement>() {
                            let style = html.style();
                            let _ = style.set_property(
                                "--edge-x",
                                &format!("{}px", ev.client_x() as f64 - rect.left()),
                            );
                            let _ = style.set_property(
                                "--edge-y",
                                &format!("{}px", ev.client_y() as f64 - rect.top()),
                            );
                        }
                    }
                }
            }
            if running_move.get() {
                return;
            }
            running_move.set(true);
            // Animation loop via recursive rAF closure.
            let target_loop = target_move.clone();
            let current_loop = current_move.clone();
            let running_loop = running_move.clone();
            let frame: std::rc::Rc<std::cell::RefCell<Option<Closure<dyn FnMut()>>>> =
                std::rc::Rc::new(std::cell::RefCell::new(None));
            let frame_inner = frame.clone();
            *frame.borrow_mut() = Some(Closure::wrap(Box::new(move || {
                let (tx, ty) = target_loop.get();
                let (cx, cy) = current_loop.get();
                let nx = cx + (tx - cx) * 0.22;
                let ny = cy + (ty - cy) * 0.22;
                current_loop.set((nx, ny));
                if let Some(root) = web_sys::window()
                    .and_then(|w| w.document())
                    .and_then(|d| d.document_element())
                {
                    let style = root.unchecked_ref::<web_sys::HtmlElement>().style();
                    let _ = style.set_property("--dot-x", &format!("{nx}px"));
                    let _ = style.set_property("--dot-y", &format!("{ny}px"));
                }
                if (tx - nx).abs() > 0.5 || (ty - ny).abs() > 0.5 {
                    if let (Some(window), Some(cb)) =
                        (web_sys::window(), frame_inner.borrow().as_ref())
                    {
                        let _ = window.request_animation_frame(cb.as_ref().unchecked_ref());
                    }
                } else {
                    running_loop.set(false);
                }
            }) as Box<dyn FnMut()>));
            if let (Some(window), Some(cb)) = (web_sys::window(), frame.borrow().as_ref()) {
                let _ = window.request_animation_frame(cb.as_ref().unchecked_ref());
            }
            std::mem::forget(frame);
        }) as Box<dyn FnMut(web_sys::PointerEvent)>);
        let _ = window
            .add_event_listener_with_callback("pointermove", on_move.as_ref().unchecked_ref());
        on_move.forget();
    });
}

/// Live favicon: green dot on the tab icon while any bot is
/// connected, plain logo otherwise (restored from the old panel).
/// The dotted icon is drawn once on a canvas and cached; the DOM
/// link only changes when the connected state flips, so the bot
/// poll does not churn the favicon.
pub fn use_live_favicon() {
    let app = use_app();
    let dotted = StoredValue::new_local(None::<String>);
    let shown = StoredValue::new_local(None::<bool>);
    Effect::new(move |_| {
        let any_connected = app.authenticated() && app.bots.get().iter().any(|bot| bot.connected);
        if shown.get_value() == Some(any_connected) {
            return;
        }
        shown.set_value(Some(any_connected));
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        let Ok(Some(link)) = document.query_selector("link[rel='icon']") else {
            return;
        };
        if !any_connected {
            let _ = link.set_attribute("href", "/logo.png");
            return;
        }
        if let Some(url) = dotted.get_value() {
            let _ = link.set_attribute("href", &url);
            return;
        }
        // First time: draw logo + green dot, cache the data URL.
        // The logo is same-origin, so the canvas stays untainted.
        let Ok(image) = web_sys::HtmlImageElement::new() else {
            return;
        };
        let image_load = image.clone();
        let on_load = Closure::wrap(Box::new(move || {
            let Some(document) = web_sys::window().and_then(|w| w.document()) else {
                return;
            };
            let Ok(canvas) = document.create_element("canvas") else {
                return;
            };
            let Ok(canvas) = canvas.dyn_into::<web_sys::HtmlCanvasElement>() else {
                return;
            };
            canvas.set_width(64);
            canvas.set_height(64);
            let Ok(Some(ctx)) = canvas.get_context("2d") else {
                return;
            };
            let Ok(ctx) = ctx.dyn_into::<web_sys::CanvasRenderingContext2d>() else {
                return;
            };
            if ctx
                .draw_image_with_html_image_element_and_dw_and_dh(&image_load, 0.0, 0.0, 64.0, 64.0)
                .is_err()
            {
                return;
            }
            // Green dot bottom-right with a white ring, matching
            // the Online status color.
            ctx.set_fill_style_str("#ffffff");
            ctx.begin_path();
            let _ = ctx.arc(50.0, 50.0, 13.0, 0.0, std::f64::consts::TAU);
            ctx.fill();
            ctx.set_fill_style_str("#22c55e");
            ctx.begin_path();
            let _ = ctx.arc(50.0, 50.0, 10.0, 0.0, std::f64::consts::TAU);
            ctx.fill();
            let Ok(url) = canvas.to_data_url() else {
                return;
            };
            dotted.set_value(Some(url.clone()));
            // Only apply if a bot is still connected by now.
            if shown.get_value() == Some(true) {
                if let Ok(Some(link)) = document.query_selector("link[rel='icon']") {
                    let _ = link.set_attribute("href", &url);
                }
            }
        }) as Box<dyn FnMut()>);
        image.set_onload(Some(on_load.as_ref().unchecked_ref()));
        on_load.forget();
        image.set_src("/logo.png");
    });
}

/// Browser-autofill guard for every non-login text field.
///
/// `autocomplete="off"` alone does not stop Chrome from filling a
/// saved username into a panel search box (observed live
/// 2026-12-22: "admin" in the Mass Editor property search, white
/// autofill background, every field filtered out). Three layers:
/// 1. Fields mount `readonly` — Chrome never autofills a readonly
///    field — and become editable on focus/pointerdown, so keyboard
///    tabbing, clicking, paste and autofocus all still work.
/// 2. A `:-webkit-autofill` animation (style.css) plus non-user
///    `input` events detect a fill that still lands; the value is
///    restored to the pre-fill snapshot and an `input` event is
///    dispatched so Leptos signals resync. Genuine typing/paste
///    (beforeinput/paste/drop/cut) marks the field user-edited and
///    is never touched.
/// 3. Search boxes always start empty, so a value present before
///    any interaction is autofill and is cleared on guard install.
/// The login page (`.setup`, `current-password`) is excluded:
/// password managers keep working there. Fields that are readonly
/// in markup (crypto result) are left alone entirely.
pub fn use_autofill_guard() {
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    #[derive(Default)]
    struct GuardState {
        snapshot: String,
        user_edited: bool,
        restoring: bool,
    }

    fn field_value(el: &web_sys::Element) -> Option<String> {
        if let Some(input) = el.dyn_ref::<web_sys::HtmlInputElement>() {
            Some(input.value())
        } else {
            el.dyn_ref::<web_sys::HtmlTextAreaElement>()
                .map(|area| area.value())
        }
    }

    fn set_field_value(el: &web_sys::Element, value: &str) {
        if let Some(input) = el.dyn_ref::<web_sys::HtmlInputElement>() {
            input.set_value(value);
        } else if let Some(area) = el.dyn_ref::<web_sys::HtmlTextAreaElement>() {
            area.set_value(value);
        }
    }

    fn set_field_read_only(el: &web_sys::Element, read_only: bool) {
        if let Some(input) = el.dyn_ref::<web_sys::HtmlInputElement>() {
            input.set_read_only(read_only);
        } else if let Some(area) = el.dyn_ref::<web_sys::HtmlTextAreaElement>() {
            area.set_read_only(read_only);
        }
    }

    fn field_read_only(el: &web_sys::Element) -> bool {
        if let Some(input) = el.dyn_ref::<web_sys::HtmlInputElement>() {
            input.read_only()
        } else if let Some(area) = el.dyn_ref::<web_sys::HtmlTextAreaElement>() {
            area.read_only()
        } else {
            false
        }
    }

    fn is_autofilled(el: &web_sys::Element) -> bool {
        el.matches(":-webkit-autofill").unwrap_or(false)
    }

    fn restore(el: &web_sys::Element, state: &Rc<RefCell<GuardState>>) {
        let snapshot = {
            let guard = state.borrow();
            if guard.user_edited || guard.restoring {
                return;
            }
            guard.snapshot.clone()
        };
        if field_value(el).as_deref() == Some(snapshot.as_str()) {
            return;
        }
        state.borrow_mut().restoring = true;
        set_field_value(el, &snapshot);
        if let Ok(event) = web_sys::Event::new("input") {
            let _ = el.dispatch_event(&event);
        }
        state.borrow_mut().restoring = false;
    }

    fn guard_element(el: web_sys::Element) {
        if el.get_attribute("data-xrf-autofill-guard").is_some() {
            return;
        }
        let tag = el.tag_name();
        if tag != "INPUT" && tag != "TEXTAREA" {
            return;
        }
        if let Some(input) = el.dyn_ref::<web_sys::HtmlInputElement>() {
            if !matches!(
                input.type_().as_str(),
                "" | "text" | "search" | "password" | "email" | "url" | "tel" | "number"
            ) {
                return;
            }
        }
        // Login page stays autofillable; markup-readonly fields
        // (crypto result) must stay readonly and untouched.
        let autocomplete = el.get_attribute("autocomplete").unwrap_or_default();
        if autocomplete.contains("current-password")
            || autocomplete.contains("username")
            || el.closest(".setup").ok().flatten().is_some()
            || field_read_only(&el)
        {
            return;
        }
        let _ = el.set_attribute("data-xrf-autofill-guard", "1");
        let _ = el.set_attribute("autocomplete", "off");
        let _ = el.set_attribute("data-form-type", "other");
        let _ = el.set_attribute("data-lpignore", "true");
        let _ = el.set_attribute("data-1p-ignore", "true");
        if el.get_attribute("name").is_none() {
            thread_local! {
                static COUNTER: Cell<u32> = const { Cell::new(0) };
            }
            let n = COUNTER.with(|c| {
                c.set(c.get() + 1);
                c.get()
            });
            let _ = el.set_attribute("name", &format!("xrf-field-{n}"));
        }

        let is_search = el
            .get_attribute("class")
            .is_some_and(|class| class.split_whitespace().any(|c| c == "search"));
        let state = Rc::new(RefCell::new(GuardState {
            snapshot: if is_search {
                String::new()
            } else {
                field_value(&el).unwrap_or_default()
            },
            ..GuardState::default()
        }));
        // A search box holding a value before any interaction was
        // autofilled before the guard saw it: clear + resync.
        if is_search {
            restore(&el, &state);
        }
        let focused = web_sys::window()
            .and_then(|w| w.document())
            .and_then(|d| d.active_element())
            .is_some_and(|active| active == el);
        if !focused {
            set_field_read_only(&el, true);
        }

        fn listen<F>(el: &web_sys::Element, event: &str, handler: F)
        where
            F: FnMut(web_sys::Event) + 'static,
        {
            let closure = Closure::wrap(Box::new(handler) as Box<dyn FnMut(web_sys::Event)>);
            let _ = el.add_event_listener_with_callback(event, closure.as_ref().unchecked_ref());
            closure.forget();
        }

        {
            let el = el.clone();
            let state = state.clone();
            listen(&el.clone(), "focus", move |_| {
                set_field_read_only(&el, false);
                if is_autofilled(&el) {
                    restore(&el, &state);
                } else if !state.borrow().user_edited {
                    // Sync programmatic value changes (async config
                    // load, history recall) into the snapshot.
                    state.borrow_mut().snapshot = field_value(&el).unwrap_or_default();
                }
            });
        }
        {
            let el = el.clone();
            listen(&el.clone(), "pointerdown", move |_| set_field_read_only(&el, false));
        }
        for event in ["beforeinput", "paste", "drop", "cut"] {
            let el = el.clone();
            let state = state.clone();
            listen(&el.clone(), event, move |_| {
                state.borrow_mut().user_edited = true;
                set_field_read_only(&el, false);
            });
        }
        {
            let el = el.clone();
            let state = state.clone();
            listen(&el.clone(), "input", move |_| {
                let (user_edited, restoring) = {
                    let guard = state.borrow();
                    (guard.user_edited, guard.restoring)
                };
                if restoring {
                    return;
                }
                if user_edited {
                    state.borrow_mut().snapshot = field_value(&el).unwrap_or_default();
                } else {
                    // An input event with no preceding user edit is
                    // autofill (Chrome/extension), never app code:
                    // the panel sets values via properties, which
                    // fire no input event.
                    restore(&el, &state);
                }
            });
        }
        {
            let el = el.clone();
            let state = state.clone();
            listen(&el.clone(), "animationstart", move |ev| {
                let name = js_sys::Reflect::get(&ev, &"animationName".into())
                    .ok()
                    .and_then(|v| v.as_string())
                    .unwrap_or_default();
                if name == "xrf-autofill-start" {
                    restore(&el, &state);
                }
            });
        }
        {
            let el = el.clone();
            let state = state.clone();
            listen(&el.clone(), "blur", move |_| {
                if is_autofilled(&el) {
                    restore(&el, &state);
                }
                let mut guard = state.borrow_mut();
                guard.snapshot = field_value(&el).unwrap_or_default();
                guard.user_edited = false;
                drop(guard);
                set_field_read_only(&el, true);
            });
        }
    }

    fn guard_tree(root: &web_sys::Element) {
        guard_element(root.clone());
        if let Ok(list) = root.query_selector_all("input, textarea") {
            for i in 0..list.length() {
                if let Some(node) = list.item(i) {
                    if let Ok(el) = node.dyn_into::<web_sys::Element>() {
                        guard_element(el);
                    }
                }
            }
        }
    }

    let started = StoredValue::new(false);
    Effect::new(move |_| {
        if started.get_value() {
            return;
        }
        started.set_value(true);
        let Some(document) = web_sys::window().and_then(|w| w.document()) else {
            return;
        };
        let Some(body) = document.body() else {
            return;
        };
        guard_tree(body.unchecked_ref::<web_sys::Element>());
        let callback = Closure::wrap(Box::new(
            move |records: js_sys::Array, _observer: web_sys::MutationObserver| {
                for record in records.iter() {
                    let Ok(added) = js_sys::Reflect::get(&record, &"addedNodes".into()) else {
                        continue;
                    };
                    for node in js_sys::Array::from(&added).iter() {
                        if let Ok(el) = node.dyn_into::<web_sys::Element>() {
                            guard_tree(&el);
                        }
                    }
                }
            },
        )
            as Box<dyn FnMut(js_sys::Array, web_sys::MutationObserver)>);
        if let Ok(observer) = web_sys::MutationObserver::new(callback.as_ref().unchecked_ref()) {
            let init = web_sys::MutationObserverInit::new();
            init.set_child_list(true);
            init.set_subtree(true);
            let _ = observer.observe_with_options(&body, &init);
            // App-lifetime observer; intentionally leaked.
            std::mem::forget(observer);
        }
        callback.forget();
    });
}

/// Count-up ease-out cubic over 1.1s toward a reactive target.
///
/// Cleanup/correctness: retargeting mid-animation cancels the
/// previous interval (generation guard + handle clear) and animates
/// from the currently shown value, unmounting clears the interval
/// via on_cleanup, ticks use try_set so racing disposal cannot
/// panic, and a non-finite target sets the value instantly with
/// no interval at all.
pub fn count_up(target: impl Fn() -> f64 + 'static) -> ReadSignal<f64> {
    let (shown, set_shown) = signal(0.0);
    let primed = StoredValue::new(false);
    let handle = StoredValue::new(None::<IntervalHandle>);
    let generation = StoredValue::new(0u64);
    on_cleanup(move || {
        generation.update_value(|g| *g = g.wrapping_add(1));
        if let Some(interval) = handle.get_value() {
            interval.clear();
        }
        handle.set_value(None);
    });
    Effect::new(move |_| {
        let goal = target();
        // Cancel any in-flight animation before deciding the next.
        generation.update_value(|g| *g = g.wrapping_add(1));
        let gen = generation.get_value();
        if let Some(interval) = handle.get_value() {
            interval.clear();
            handle.set_value(None);
        }
        if !goal.is_finite() {
            set_shown.set(0.0);
            return;
        }
        let start_value = shown.get_untracked();
        if !primed.get_value() {
            // First mount shows the real value at once: counting
            // up from 0 on every return to the Bots page flashed
            // wrong totals (and replayed after modal remounts).
            primed.set_value(true);
            set_shown.set(goal);
            return;
        }
        if (goal - start_value).abs() < 0.5 {
            set_shown.set(goal);
            return;
        }
        let start = js_sys::Date::now();
        let tick = move || {
            if generation.try_get_value() != Some(gen) {
                return; // superseded or unmounted; interval cleared
            }
            let p = ((js_sys::Date::now() - start) / 1100.0).min(1.0);
            let eased = 1.0 - (1.0 - p).powi(3);
            if set_shown
                .try_set(start_value + (goal - start_value) * eased)
                .is_some()
            {
                // try_set returns Some(value) only when disposed:
                // stop ticking instead of leaking the interval.
                if let Some(Some(interval)) = handle.try_get_value() {
                    interval.clear();
                }
                let _ = handle.try_set_value(None);
                return;
            }
            if p >= 1.0 {
                if let Some(Some(interval)) = handle.try_get_value() {
                    interval.clear();
                }
                let _ = handle.try_set_value(None);
            }
        };
        if let Ok(interval) = set_interval_with_handle(tick, std::time::Duration::from_millis(16)) {
            handle.set_value(Some(interval));
        } else {
            set_shown.set(goal);
        }
    });
    shown
}

/// Magnetic pull toward the cursor for primary buttons (desktop).
pub fn magnetic(ev: &web_sys::PointerEvent) {
    // Mouse only, like the other hover effects: a touch drag
    // would leave the transform stuck (no pointerleave follows).
    if ev.pointer_type() != "mouse" {
        return;
    }
    let Some(target) = ev.current_target() else {
        return;
    };
    let Ok(element) = target.dyn_into::<web_sys::HtmlElement>() else {
        return;
    };
    let rect = element.get_bounding_client_rect();
    let dx = (ev.client_x() as f64 - (rect.left() + rect.width() / 2.0)) * 0.18;
    let dy = (ev.client_y() as f64 - (rect.top() + rect.height() / 2.0)) * 0.28;
    let base = element
        .get_attribute("data-magnetic-base")
        .unwrap_or_default();
    let _ = element
        .style()
        .set_property("transform", &format!("{base} translate({dx}px,{dy}px)"));
}

pub fn magnetic_reset(ev: &web_sys::PointerEvent) {
    let Some(target) = ev.current_target() else {
        return;
    };
    if let Ok(element) = target.dyn_into::<web_sys::HtmlElement>() {
        let base = element
            .get_attribute("data-magnetic-base")
            .unwrap_or_default();
        let _ = element.style().set_property("transform", &base);
    }
}

/// Roving focus for menu/dropdown item lists: Arrow keys move,
/// Home/End jump. Returns true when the key was handled.
pub fn roving_keydown(
    ev: &web_sys::KeyboardEvent,
    root: &web_sys::Element,
    selector: &str,
) -> bool {
    if !matches!(ev.key().as_str(), "ArrowDown" | "ArrowUp" | "Home" | "End") {
        return false;
    }
    let Ok(list) = root.query_selector_all(selector) else {
        return false;
    };
    let count = list.length();
    if count == 0 {
        return false;
    }
    ev.prevent_default();
    let active = web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.active_element());
    let current = (0..count).find(|index| {
        list.item(*index)
            .map(|node| JsValue::from(node) == JsValue::from(active.clone()))
            == Some(true)
    });
    let next = match (ev.key().as_str(), current) {
        ("Home", _) => 0,
        ("End", _) => count - 1,
        ("ArrowDown", Some(i)) => (i + 1) % count,
        ("ArrowDown", None) => 0,
        ("ArrowUp", Some(i)) => (i + count - 1) % count,
        _ => count - 1,
    };
    if let Some(node) = list.item(next) {
        if let Ok(element) = node.dyn_into::<web_sys::HtmlElement>() {
            let _ = element.focus();
        }
    }
    true
}

/// Focus the first element matching `selector` under `root`
/// after the current render settles (menu just opened).
pub fn focus_first_later(root: web_sys::Element, selector: &'static str) {
    set_timeout(
        move || {
            if let Ok(Some(element)) = root.query_selector(selector) {
                if let Ok(element) = element.dyn_into::<web_sys::HtmlElement>() {
                    let _ = element.focus();
                }
            }
        },
        std::time::Duration::from_millis(0),
    );
}

#[component]
pub fn Header() -> impl IntoView {
    let app = use_app();
    let (menu_open, set_menu_open) = signal(false);
    let (confirm, set_confirm) = signal::<Option<&'static str>>(None);
    // Restart/shutdown in flight: menu items disable and repeat
    // confirms are ignored until the request settles.
    let (action_busy, set_action_busy) = signal(false);
    let brand_ref = NodeRef::<leptos::html::Button>::new();
    let brand_wrap_ref = NodeRef::<leptos::html::Div>::new();

    let nav_items: [(&str, &str, Route); 5] = [
        ("Console", "console", Route::Console),
        ("Log", "log", Route::Log),
        ("Bots", "bots", Route::Bots),
        ("Config", "config", Route::Config),
        ("Mass Editor", "mass", Route::MassEditor),
    ];

    let do_action = move |action: &'static str| {
        if action_busy.get_untracked() {
            return; // double-click: one request already in flight
        }
        if app.unsaved.get_untracked() {
            // Restart/shutdown would discard the edits silently;
            // same rule as logout.
            set_confirm.set(None);
            app.err(
                "You have unsaved changes — save or discard them before restarting or shutting down.",
            );
            return;
        }
        set_confirm.set(None);
        set_menu_open.set(false);
        if crate::api::mock_mode() {
            // Mock mode: restart/shutdown are no-ops (the api layer
            // would refuse them anyway; say so plainly here).
            app.err("Mock mode — no action was sent.");
            return;
        }
        set_action_busy.set(true);
        leptos::task::spawn_local(async move {
            let outcome = crate::api::post_with_timeout(
                &format!("xrf/{action}"),
                serde_json::json!({}),
                crate::api::ACTION_TIMEOUT_MS,
            )
            .await;
            let _ = set_action_busy.try_set(false);
            match outcome {
                Ok(_) => app.ok(if action == "restart" {
                    "Restarting XRFarm…"
                } else {
                    "Shutting down XRFarm…"
                }),
                Err(err) => app.err(err.message),
            }
        });
    };

    view! {
        <header class="upper-navigation">
            <div class="brand-wrap" node_ref=brand_wrap_ref
                on:focusout=move |ev: web_sys::FocusEvent| {
                    // Tabbing/clicking away closes the menu.
                    let inside = match (brand_wrap_ref.get(), ev.related_target()) {
                        (Some(wrap), Some(target)) => target
                            .dyn_into::<web_sys::Element>()
                            .map(|element| {
                                let wrap: &web_sys::Element = wrap.as_ref();
                                wrap.contains(Some(&element))
                            })
                            .unwrap_or(false),
                        _ => false,
                    };
                    if !inside {
                        set_menu_open.set(false);
                    }
                }
                on:keydown=move |ev: web_sys::KeyboardEvent| {
                    match ev.key().as_str() {
                        "Escape" if menu_open.get_untracked() => {
                            ev.prevent_default();
                            ev.stop_propagation();
                            set_menu_open.set(false);
                            if let Some(button) = brand_ref.get() {
                                let _ = button.focus();
                            }
                        }
                        "Tab" if menu_open.get_untracked() => {
                            set_menu_open.set(false);
                        }
                        "ArrowDown" | "ArrowUp" => {
                            if let Some(wrap) = brand_wrap_ref.get() {
                                let wrap: &web_sys::Element = wrap.as_ref();
                                if !menu_open.get_untracked() {
                                    ev.prevent_default();
                                    set_menu_open.set(true);
                                    focus_first_later(
                                        wrap.clone(),
                                        "[role=\"menuitem\"]",
                                    );
                                } else {
                                    roving_keydown(&ev, wrap, "[role=\"menuitem\"]");
                                }
                            }
                        }
                        "Home" | "End" if menu_open.get_untracked() => {
                            if let Some(wrap) = brand_wrap_ref.get() {
                                let wrap: &web_sys::Element = wrap.as_ref();
                                roving_keydown(&ev, wrap, "[role=\"menuitem\"]");
                            }
                        }
                        _ => {}
                    }
                }>
                <button type="button" class="brand" aria-haspopup="menu"
                    node_ref=brand_ref
                    aria-expanded=move || menu_open.get().to_string()
                    on:click=move |_| set_menu_open.update(|o| *o = !*o)>
                    {logo("brand__logo")}
                    <span class="brand__name"><b>"Xinu"</b>"RustyFarm"</span>
                    <span class="brand__icon">{icon("angle-down")}</span>
                </button>
                {move || menu_open.get().then(|| view! {
                    <div style="position:fixed;inset:0;z-index:1002" aria-hidden="true"
                        on:click=move |_| set_menu_open.set(false)></div>
                    <div class="brand-menu" role="menu" aria-label="XRFarm actions">
                        <button type="button" role="menuitem" class="brand-menu__item"
                            disabled=move || action_busy.get()
                            on:click=move |_| {
                                set_menu_open.set(false);
                                if app.unsaved.get_untracked() {
                                    app.err("You have unsaved changes — save or discard them before restarting or shutting down.");
                                } else {
                                    set_confirm.set(Some("restart"));
                                }
                            }>
                            <span class="brand-menu__icon">{icon("restart")}</span>
                            <span class="brand-menu__text">
                                <span class="brand-menu__label">{move || if action_busy.get() { "Working…" } else { "Restart" }}</span>
                                <span class="brand-menu__hint">"Start XRFarm again"</span>
                            </span>
                        </button>
                        <button type="button" role="menuitem" class="brand-menu__item brand-menu__danger"
                            disabled=move || action_busy.get()
                            on:click=move |_| {
                                set_menu_open.set(false);
                                if app.unsaved.get_untracked() {
                                    app.err("You have unsaved changes — save or discard them before restarting or shutting down.");
                                } else {
                                    set_confirm.set(Some("exit"));
                                }
                            }>
                            <span class="brand-menu__icon">{icon("power")}</span>
                            <span class="brand-menu__text">
                                <span class="brand-menu__label">"Shutdown"</span>
                                <span class="brand-menu__hint">"Stop until started manually"</span>
                            </span>
                        </button>
                        <div class="brand-menu__footer">
                            {format!("XinuRustyFarm · XRF v{}", env!("CARGO_PKG_VERSION"))}
                        </div>
                    </div>
                })}
            </div>

            <nav class="header-nav">
                {nav_items.into_iter().map(|(name, icon_name, route)| {
                    let route_click = route.clone();
                    view! {
                        <a class=move || if app.route.get().nav() == name {
                                "header-nav__link router-link-active"
                            } else { "header-nav__link" }
                            href=crate::state::with_preserved_query(&route.path()) data-name=name aria-label=name
                            aria-current=move || {
                                (app.route.get().nav() == name).then_some("page")
                            }
                            on:click=move |ev: web_sys::MouseEvent| {
                                // Keep Ctrl/Cmd/Shift/Alt/middle-click
                                // "open in new tab/window" native.
                                if ev.button() != 0
                                    || ev.ctrl_key()
                                    || ev.meta_key()
                                    || ev.shift_key()
                                    || ev.alt_key()
                                {
                                    return;
                                }
                                ev.prevent_default();
                                app.navigate(route_click.clone());
                            }>
                            {icon(icon_name)}
                        </a>
                    }
                }).collect_view()}
            </nav>

            <div class="header-actions">
                <button type="button" class="side-menu__switch" role="switch"
                    aria-checked=move || app.dark.get().to_string()
                    aria-label="Dark mode"
                    on:click=move |_| app.set_dark(!app.dark.get_untracked())>
                    <span class=move || if app.dark.get() { "switch-track switch-track--on" } else { "switch-track" }>
                        <span class="switch-track__icon switch-track__icon--left">{icon("sun")}</span>
                        <span class="switch-track__icon switch-track__icon--right">{icon("moon")}</span>
                        <span class="switch-knob"></span>
                    </span>
                </button>
                {move || (!app.ipc_password_known_absent() || crate::api::mock_mode()).then(|| view! {
                    <button type="button" class="header-logout"
                        disabled=move || app.logging_out.get()
                        aria-busy=move || app.logging_out.get().to_string()
                        on:click=move |_| app.logout()>
                        {move || if app.logging_out.get() { "Logging out…" } else { "Logout" }}
                    </button>
                })}
            </div>
        </header>

        {move || confirm.get().map(|action| view! {
            <Modal wide=false label=if action == "restart" {
                    "Restart XRFarm?"
                } else {
                    "Shutdown XRFarm?"
                }
                on_close=Callback::new(move |_| set_confirm.set(None))>
                <div class="confirm">
                    <span class=if action == "restart" { "confirm__icon" } else { "confirm__icon confirm__icon--danger" }>
                        {icon(if action == "restart" { "restart" } else { "power" })}
                    </span>
                    <h3>{if action == "restart" { "Restart XRFarm?" } else { "Shutdown XRFarm?" }}</h3>
                    <p>{if action == "restart" {
                        "Bots will reconnect automatically."
                    } else {
                        "All bots will go offline until XRFarm is started again on the server."
                    }}</p>
                    <div class="confirm__actions">
                        <button type="button" class="button button--ghost" autofocus=true
                            on:click=move |_| set_confirm.set(None)>"Cancel"</button>
                        <button type="button"
                            class=if action == "restart" { "button" } else { "button button--danger" }
                            disabled=move || action_busy.get()
                            on:click=move |_| do_action(action)>
                            {if action == "restart" { "Restart" } else { "Shutdown" }}
                        </button>
                    </div>
                </div>
            </Modal>
        })}
    }
}

#[component]
pub fn Footer() -> impl IntoView {
    let app = use_app();
    view! {
        <footer class="footer footer--stats">
            <span class="footer__statistic-name">"RAM"</span>
            {move || format!(" {:.1} MB", app.xrf.get().memory_kb as f64 / 1024.0)}
            <span class="footer__separator">"·"</span>
            <span class="footer__statistic-name">"Uptime"</span>
            {move || {
                let start = app.xrf.get().start_ms;
                if start > 0.0 {
                    format!(" {}", humanize_uptime(app.now_ms.get() - start))
                } else {
                    " -".to_string()
                }
            }}
            {move || (app.bots_stale.get() || app.xrf_stale.get()).then(|| view! {
                <span title="Connection problem — showing the last good data">
                    <span class="footer__separator">"·"</span>" stale"
                </span>
            })}
        </footer>
        <footer class="footer footer--version">
            <span class="footer__statistic-name">"XRF"</span>
            {move || {
                let info = app.xrf.get();
                if info.version.is_empty() {
                    String::new()
                } else {
                    format!(" {} - {}", info.version, info.build_variant)
                }
            }}
        </footer>
    }
}

#[component]
pub fn Toasts() -> impl IntoView {
    let app = use_app();
    // notificationPosition setting: left/right/center x top/bottom.
    let position_class = move || {
        let value = app
            .setting("notificationPosition", serde_json::json!("rightBottom"))
            .as_str()
            .unwrap_or("rightBottom")
            .to_string();
        match value.as_str() {
            "leftTop" => "toasts toasts--left-top",
            "leftBottom" => "toasts toasts--left-bottom",
            "rightTop" => "toasts toasts--right-top",
            "centerTop" => "toasts toasts--center-top",
            "centerBottom" => "toasts toasts--center-bottom",
            _ => "toasts toasts--right-bottom",
        }
    };
    view! {
        <div class=position_class aria-live="polite">
            <For each=move || app.toasts.get() key=|toast| toast.id children=move |toast| {
                let id = toast.id;
                let (class, glyph) = match toast.kind {
                    ToastKind::Success => ("toast toast--success", "✓"),
                    ToastKind::Info => ("toast toast--info", "i"),
                    ToastKind::Error => ("toast toast--error", "!"),
                };
                view! {
                    <div class=class>
                        <span class="toast__icon" aria-hidden="true">{glyph}</span>
                        <span class="toast__text">{toast.text}</span>
                        <button type="button" class="toast__dismiss"
                            aria-label="Dismiss notification"
                            on:click=move |_| app.dismiss_toast(id)>
                            {icon("times")}
                        </button>
                    </div>
                }
            }/>
        </div>
    }
}

/// Unsaved-changes confirmation for guarded navigation (header
/// nav / browser back while a page has unsaved edits).
#[component]
pub fn UnsavedGuard() -> impl IntoView {
    let app = use_app();
    view! {
        {move || app.pending_route.get().map(|_| view! {
            <Modal wide=false label="Unsaved changes"
                on_close=Callback::new(move |_| app.cancel_pending_route())>
                <div class="confirm" role="alertdialog" aria-label="Unsaved changes">
                    <h3>"Unsaved changes"</h3>
                    <p>"You have unsaved changes on this page. Leave and discard them?"</p>
                    <div class="confirm__actions">
                        <button type="button" class="button button--ghost" autofocus=true
                            on:click=move |_| app.cancel_pending_route()>"Stay"</button>
                        <button type="button" class="button button--danger"
                            on:click=move |_| app.confirm_pending_route()>"Discard"</button>
                    </div>
                </div>
            </Modal>
        })}
    }
}

pub(crate) fn focusable_elements(root: &web_sys::Element) -> Vec<web_sys::HtmlElement> {
    let Ok(list) = root.query_selector_all(
        "a[href], button:not([disabled]), input:not([disabled]),          select:not([disabled]), textarea:not([disabled]),          [tabindex]:not([tabindex=\"-1\"])",
    ) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for index in 0..list.length() {
        if let Some(node) = list.item(index) {
            if let Ok(element) = node.dyn_into::<web_sys::HtmlElement>() {
                // Rendered (has a box) and not a hidden input.
                // offset_parent is null for position:fixed
                // controls (floating Save), so it cannot be the
                // visibility test here.
                if element.get_client_rects().length() > 0
                    && element.get_attribute("type").as_deref() != Some("hidden")
                {
                    out.push(element);
                }
            }
        }
    }
    out
}

thread_local! {
    /// Open modals, innermost last. Only the topmost traps Tab,
    /// answers Escape and pulls focus back; an outer modal must
    /// not steal focus from a confirm dialog opened over it.
    static MODAL_STACK: std::cell::RefCell<Vec<u64>> =
        const { std::cell::RefCell::new(Vec::new()) };
    static NEXT_MODAL_ID: std::cell::Cell<u64> = const { std::cell::Cell::new(1) };
}

fn modal_is_top(id: u64) -> bool {
    MODAL_STACK.with(|stack| stack.borrow().last() == Some(&id))
}

/// Make everything outside `root` inert (not focusable, not
/// clickable, hidden from assistive tech) and return the
/// elements changed with their previous inert state, so cleanup
/// restores exactly what this modal changed — nested modals
/// compose because an already-inert sibling is recorded as such.
pub(crate) fn inert_outside(root: &web_sys::Element) -> Vec<(web_sys::HtmlElement, bool)> {
    let mut changed = Vec::new();
    let mut node: web_sys::Element = root.clone();
    loop {
        let Some(parent) = node.parent_element() else {
            break;
        };
        let children = parent.children();
        for index in 0..children.length() {
            let Some(child) = children.item(index) else {
                continue;
            };
            if JsValue::from(child.clone()) == JsValue::from(node.clone()) {
                continue;
            }
            // Toasts stay live over a modal: their dismiss button
            // must remain clickable/focusable and the live region
            // must keep announcing while a dialog is open.
            if child.class_list().contains("toasts") {
                continue;
            }
            if let Ok(element) = child.dyn_into::<web_sys::HtmlElement>() {
                let was = element.inert();
                if !was {
                    element.set_inert(true);
                }
                changed.push((element, was));
            }
        }
        if parent.tag_name() == "BODY" {
            break;
        }
        node = parent;
    }
    changed
}

/// Toasts are exempt from the modal inert/focus trap (see
/// `inert_outside`): focus landing on a toast dismiss button is
/// legitimate and must not be pulled back into the dialog.
fn in_toasts(element: &web_sys::Element) -> bool {
    element.closest(".toasts").ok().flatten().is_some()
}

fn focus_dialog(root: &web_sys::Element) {
    let initial = root
        .query_selector("[autofocus]")
        .ok()
        .flatten()
        .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok());
    match initial {
        Some(element) => {
            let _ = element.focus();
        }
        None => {
            if let Ok(element) = root.clone().dyn_into::<web_sys::HtmlElement>() {
                let _ = element.focus();
            }
        }
    }
}

/// Modal shell: backdrop click + close button + Escape, initial
/// focus (autofocus element, else the dialog), Tab focus trap,
/// background inert, focus pulled back if a subtree remount
/// drops it to <body>, focus restored to the opener on close,
/// and a labelled `role="dialog"`.
#[component]
pub fn Modal(
    #[prop(into)] wide: Signal<bool>,
    #[prop(optional, into)] label: String,
    on_close: Callback<()>,
    children: Children,
) -> impl IntoView {
    let root_ref = NodeRef::<leptos::html::Div>::new();
    let label = if label.is_empty() {
        "Dialog".to_string()
    } else {
        label
    };
    let modal_id = NEXT_MODAL_ID.with(|next| {
        let id = next.get();
        next.set(id + 1);
        id
    });
    MODAL_STACK.with(|stack| stack.borrow_mut().push(modal_id));
    // Remember the opener so focus returns there on close.
    let opener = StoredValue::new_local(
        web_sys::window()
            .and_then(|window| window.document())
            .and_then(|document| document.active_element())
            .and_then(|element| element.dyn_into::<web_sys::HtmlElement>().ok()),
    );
    let inerted = StoredValue::new_local(Vec::<(web_sys::HtmlElement, bool)>::new());
    let observer = StoredValue::new_local(None::<web_sys::MutationObserver>);
    let observer_closure = StoredValue::new_local(
        None::<Closure<dyn FnMut(js_sys::Array, web_sys::MutationObserver)>>,
    );
    let key_closure = StoredValue::new_local(None::<Closure<dyn FnMut(web_sys::KeyboardEvent)>>);
    let focus_closure = StoredValue::new_local(None::<Closure<dyn FnMut(web_sys::Event)>>);

    on_cleanup(move || {
        MODAL_STACK.with(|stack| stack.borrow_mut().retain(|id| *id != modal_id));
        if let Some(Some(observer)) = observer.try_update_value(|slot| slot.take()) {
            observer.disconnect();
        }
        let _ = observer_closure.try_update_value(|slot| slot.take());
        if let Some(document) = web_sys::window().and_then(|w| w.document()) {
            if let Some(Some(closure)) = key_closure.try_update_value(|slot| slot.take()) {
                let _ = document.remove_event_listener_with_callback(
                    "keydown",
                    closure.as_ref().unchecked_ref(),
                );
            }
            if let Some(Some(closure)) = focus_closure.try_update_value(|slot| slot.take()) {
                let _ = document.remove_event_listener_with_callback(
                    "focusin",
                    closure.as_ref().unchecked_ref(),
                );
            }
        }
        if let Some(changed) = inerted.try_update_value(|list| std::mem::take(list)) {
            for (element, was_inert) in changed {
                element.set_inert(was_inert);
            }
        }
        let _ = opener.try_with_value(|opener| {
            if let Some(element) = opener {
                if element.is_connected() {
                    let _ = element.focus();
                }
            }
        });
    });

    Effect::new(move |_| {
        let Some(root) = root_ref.get() else {
            return;
        };
        let root_element: web_sys::Element = root.clone().into();
        inerted.set_value(inert_outside(&root_element));

        // Document-level keys: Escape/Tab must work even if a
        // remount dropped focus outside the dialog.
        if key_closure.with_value(|slot| slot.is_none()) {
            let root_key = root_element.clone();
            let closure = Closure::wrap(Box::new(move |ev: web_sys::KeyboardEvent| {
                if !modal_is_top(modal_id) {
                    return;
                }
                match ev.key().as_str() {
                    "Escape" => {
                        ev.prevent_default();
                        ev.stop_propagation();
                        on_close.run(());
                    }
                    "Tab" => {
                        let focusable = focusable_elements(&root_key);
                        if focusable.is_empty() {
                            ev.prevent_default();
                            focus_dialog(&root_key);
                            return;
                        }
                        let active = web_sys::window()
                            .and_then(|window| window.document())
                            .and_then(|document| document.active_element());
                        let index = active.as_ref().and_then(|active| {
                            focusable.iter().position(|element| {
                                JsValue::from(element.clone()) == JsValue::from(active.clone())
                            })
                        });
                        let next = match (index, ev.shift_key()) {
                            (Some(0), true) | (None, true) => focusable.len() - 1,
                            (Some(i), true) => i - 1,
                            (Some(i), false) if i + 1 < focusable.len() => i + 1,
                            _ => 0,
                        };
                        let at_edge = match index {
                            None => true,
                            Some(0) => ev.shift_key(),
                            Some(i) => !ev.shift_key() && i + 1 == focusable.len(),
                        };
                        if at_edge {
                            ev.prevent_default();
                            let _ = focusable[next].focus();
                        }
                    }
                    _ => {}
                }
            }) as Box<dyn FnMut(web_sys::KeyboardEvent)>);
            if let Some(document) = web_sys::window().and_then(|w| w.document()) {
                let _ = document
                    .add_event_listener_with_callback("keydown", closure.as_ref().unchecked_ref());
            }
            key_closure.set_value(Some(closure));
        }

        // Focus landing outside the topmost modal (inert should
        // prevent it; a remount can still drop it) returns here.
        if focus_closure.with_value(|slot| slot.is_none()) {
            let root_focus = root_element.clone();
            let closure = Closure::wrap(Box::new(move |ev: web_sys::Event| {
                if !modal_is_top(modal_id) {
                    return;
                }
                if let Some(target) = ev.target() {
                    if let Ok(element) = target.dyn_into::<web_sys::Element>() {
                        if !root_focus.contains(Some(&element)) && !in_toasts(&element) {
                            focus_dialog(&root_focus);
                        }
                    }
                }
            }) as Box<dyn FnMut(web_sys::Event)>);
            if let Some(document) = web_sys::window().and_then(|w| w.document()) {
                let _ = document
                    .add_event_listener_with_callback("focusin", closure.as_ref().unchecked_ref());
            }
            focus_closure.set_value(Some(closure));
        }

        // Subtree remounts (poll-driven actions, phase swaps)
        // remove the focused control and focus falls to <body>
        // without a focusin event: watch for that and recover.
        if observer.with_value(|slot| slot.is_none()) {
            let root_watch = root_element.clone();
            let closure = Closure::wrap(Box::new(
                move |_: js_sys::Array, _: web_sys::MutationObserver| {
                    if !modal_is_top(modal_id) || !root_watch.is_connected() {
                        return;
                    }
                    let active = web_sys::window()
                        .and_then(|window| window.document())
                        .and_then(|document| document.active_element());
                    let inside = active
                        .as_ref()
                        .map(|element| root_watch.contains(Some(element)) || in_toasts(element))
                        .unwrap_or(false);
                    if !inside {
                        if let Ok(element) = root_watch.clone().dyn_into::<web_sys::HtmlElement>() {
                            let _ = element.focus();
                        }
                    }
                },
            )
                as Box<dyn FnMut(js_sys::Array, web_sys::MutationObserver)>);
            if let Ok(watcher) = web_sys::MutationObserver::new(closure.as_ref().unchecked_ref()) {
                let init = web_sys::MutationObserverInit::new();
                init.set_child_list(true);
                init.set_subtree(true);
                let _ = watcher.observe_with_options(&root_element, &init);
                observer.set_value(Some(watcher));
                observer_closure.set_value(Some(closure));
            }
        }

        let root_focus = root_element.clone();
        set_timeout(
            move || {
                if modal_is_top(modal_id) && root_focus.is_connected() {
                    focus_dialog(&root_focus);
                }
            },
            std::time::Duration::from_millis(0),
        );
    });
    view! {
        <div class="modal" role="dialog" aria-modal="true" aria-label=label tabindex="-1"
            node_ref=root_ref>
            <div class="modal__background" aria-hidden="true"
                on:click=move |_| on_close.run(())></div>
            <div class="modal__body">
                <button type="button" class="modal__close" aria-label="Close"
                    on:click=move |_| on_close.run(())>{icon("times")}</button>
                <div class=move || if wide.get() { "modal__main modal__main--wide" } else { "modal__main" }>
                    {children()}
                </div>
            </div>
        </div>
    }
}

#[component]
pub fn Skeleton() -> impl IntoView {
    view! {
        <div class="skeleton-wrap" aria-hidden="true">
            <div class="skeleton skeleton--summary"></div>
            <div class="skeleton skeleton--toolbar"></div>
            <div class="skeleton-grid">
                {(0..5).map(|_| view! { <div class="skeleton skeleton--card"></div> }).collect_view()}
            </div>
        </div>
    }
}

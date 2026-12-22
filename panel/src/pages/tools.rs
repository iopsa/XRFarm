//! Password Encrypt and IPC Hash tools (the previous panel's
//! pages, restored): turn a plain password into the stored form
//! for `PasswordFormat` (bot config) or `IPCPasswordFormat`
//! (global config) via `POST xrf/encrypt` / `POST xrf/hash`.
//! The result is ONLY for editing a config file directly on the
//! server (`<bot>.json` / `XRF.json`): pasting it into a panel
//! config field would make the backend encode it again on Save
//! and break the login. In the panel, enter the actual password,
//! choose the format, and Save — the backend encodes it.
//! The typed secret is sent only to this XRFarm instance, kept in
//! memory only, and cleared on demand / page leave. Mock mode
//! sends nothing (the api transport refuses).

use crate::api;
use crate::pages::config_editor::EnumDropdown;
use crate::state::use_app;
use crate::ui;
use leptos::prelude::*;
use serde_json::{json, Value};
use wasm_bindgen::JsCast;

fn copy_text(app: crate::state::AppState, text: String) {
    let Some(window) = web_sys::window() else {
        return;
    };
    // navigator.clipboard is undefined outside secure contexts;
    // calling write_text on it would throw. Fall back to
    // selecting the result so Ctrl+C works.
    let clipboard = window.navigator().clipboard();
    if wasm_bindgen::JsValue::from(clipboard.clone()).is_undefined() {
        select_result(app);
        return;
    }
    leptos::task::spawn_local(async move {
        match wasm_bindgen_futures::JsFuture::from(clipboard.write_text(&text)).await {
            Ok(_) => app.ok("Copied to clipboard."),
            Err(_) => select_result(app),
        }
    });
}

fn select_result(app: crate::state::AppState) {
    let selected = web_sys::window()
        .and_then(|window| window.document())
        .and_then(|document| document.get_element_by_id("crypto-result"))
        .and_then(|element| element.dyn_into::<web_sys::HtmlTextAreaElement>().ok())
        .map(|textarea| {
            let _ = textarea.focus();
            textarea.select();
        })
        .is_some();
    if selected {
        app.err("Copy was blocked — the result is selected, press Ctrl+C.");
    } else {
        app.err("Copy failed — select the result and copy it manually.");
    }
}

#[component]
fn CryptoTool(
    title: &'static str,
    subtitle: &'static str,
    endpoint: &'static str,
    method_field: &'static str,
    text_field: &'static str,
    methods: Vec<(&'static str, i64)>,
    default_method: i64,
    input_label: &'static str,
    result_label: &'static str,
    help: &'static str,
) -> impl IntoView {
    let app = use_app();
    let method = RwSignal::new(json!(default_method));
    let input = RwSignal::new(String::new());
    let show_input = RwSignal::new(false);
    let result = RwSignal::new(Option::<String>::None);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(Option::<String>::None);
    // Arc atomics: on_cleanup closures must be Send, and these
    // counters are read after awaits/unmount.
    let generation = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let inflight = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let input_ref = NodeRef::<leptos::html::Input>::new();
    Effect::new(move |_| {
        if let Some(input) = input_ref.get() {
            let _ = input.focus();
        }
    });

    // Secrets do not outlive the page; bumping the generation
    // also drops any in-flight result landing after unmount.
    let generation_cleanup = generation.clone();
    on_cleanup(move || {
        generation_cleanup.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _ = input.try_set(String::new());
        let _ = result.try_set(None);
    });

    let options: Vec<(String, Value)> = methods
        .into_iter()
        .map(|(name, value)| (name.to_string(), json!(value)))
        .collect();

    let generation_submit = generation.clone();
    let inflight_submit = inflight.clone();
    let submit = move || {
        if busy.get_untracked() {
            return;
        }
        let text = input.get_untracked();
        if text.is_empty() {
            error.set(Some(format!("Enter a {input_label} first.")));
            return;
        }
        if api::mock_mode() {
            error.set(Some("Mock mode — nothing was sent to XRFarm.".to_string()));
            return;
        }
        busy.set(true);
        error.set(None);
        result.set(None);
        let run = generation_submit.load(std::sync::atomic::Ordering::SeqCst) + 1;
        generation_submit.store(run, std::sync::atomic::Ordering::SeqCst);
        inflight_submit.store(run, std::sync::atomic::Ordering::SeqCst);
        let body = json!({
            method_field: method.get_untracked(),
            text_field: text,
        });
        let generation_async = generation_submit.clone();
        let inflight_async = inflight_submit.clone();
        leptos::task::spawn_local(async move {
            // Hashing (SCrypt/PBKDF2) is deliberately expensive.
            let outcome = api::post_with_timeout(endpoint, body, api::ACTION_TIMEOUT_MS).await;
            // This flight owns busy until it settles, even when
            // Clear/input invalidated its result meanwhile.
            if inflight_async.load(std::sync::atomic::Ordering::SeqCst) == run {
                inflight_async.store(0, std::sync::atomic::Ordering::SeqCst);
                let _ = busy.try_set(false);
            }
            if generation_async.load(std::sync::atomic::Ordering::SeqCst) != run {
                return;
            }
            match outcome {
                Ok(Value::String(text)) if !text.is_empty() => result.set(Some(text)),
                Ok(_) => error.set(Some(
                    "XRFarm returned an empty result for that method.".to_string(),
                )),
                Err(err) => error.set(Some(err.message)),
            }
        });
    };

    view! {
        <div class="content">
            <main class="main-container">
                <div class="page">
                    <h1 class="page__title">{title}</h1>
                    <p class="page__subtitle">{subtitle}</p>
                    <section class="card">
                        <form on:submit=move |ev| {
                            ev.prevent_default();
                            submit();
                        }>
                            <div class="field">
                                <label class="field__label" for="crypto-method">"Method"</label>
                                <EnumDropdown
                                    id="crypto-method".to_string()
                                    options=Signal::derive(move || options.clone())
                                    value=Signal::derive(move || method.get())
                                    label="Method".to_string()
                                    placeholder=Signal::derive(|| "Select method".to_string())
                                    disabled=Signal::derive(move || busy.get())
                                    on_select=Callback::new({
                                        let generation = generation.clone();
                                        move |value: Value| {
                                            // A result for the old method
                                            // must never land as current.
                                            generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                            method.set(value);
                                            result.set(None);
                                            error.set(None);
                                        }
                                    })
                                />
                            </div>
                            <div class="field">
                                <label class="field__label" for="crypto-input">{input_label}</label>
                                <div class="input-wrap">
                                    <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true" id="crypto-input" class="input" node_ref=input_ref
                                        aria-describedby="crypto-help"
                                        type=move || if show_input.get() { "text" } else { "password" }
                                       
                                        prop:value=move || input.get()
                                        on:input={
                                            let generation = generation.clone();
                                            move |ev| {
                                                generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                                input.set(event_target_value(&ev));
                                                result.set(None);
                                                error.set(None);
                                            }
                                        }/>
                                    <button type="button" class="input-eye"
                                        aria-label=move || if show_input.get() {
                                            "Hide value"
                                        } else {
                                            "Show value"
                                        }
                                        on:click=move |_| {
                                            show_input.update(|shown| *shown = !*shown)
                                        }>
                                        {move || ui::icon(if show_input.get() {
                                            "eye-off"
                                        } else {
                                            "eye"
                                        })}
                                    </button>
                                </div>
                                <p class="field__help" id="crypto-help">{help}</p>
                            </div>
                            {move || error.get().map(|message| view! {
                                <p class="field__error" role="alert">{message}</p>
                            })}
                            <div class="modal-form__actions">
                                <button type="button" class="button button--ghost"
                                    on:click={
                                        let generation = generation.clone();
                                        move |_| {
                                            generation.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                            input.set(String::new());
                                            result.set(None);
                                            error.set(None);
                                            // busy stays until the in-flight
                                            // request settles: Clear must not
                                            // enable a parallel hash.
                                        }
                                    }>
                                    "Clear"
                                </button>
                                <button type="submit" class="button"
                                    disabled=move || busy.get() || input.get().is_empty()>
                                    {move || if busy.get() {
                                        view! { {ui::icon("spinner")} " Working…" }.into_any()
                                    } else {
                                        view! { "Generate" }.into_any()
                                    }}
                                </button>
                            </div>
                        </form>
                        {move || result.get().map(|text| {
                            let copy = text.clone();
                            view! {
                                <div class="field" style="margin-top:1.4em" role="status">
                                    <label class="field__label" for="crypto-result">
                                        {result_label}
                                    </label>
                                    <textarea autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true" id="crypto-result" class="textarea"
                                        readonly=true spellcheck="false"
                                        prop:value=text.clone()></textarea>
                                    <div class="modal-form__actions">
                                        <button type="button" class="button button--ghost"
                                            on:click=move |_| copy_text(app, copy.clone())>
                                            {ui::icon("copy")} "Copy"
                                        </button>
                                    </div>
                                </div>
                            }
                        })}
                    </section>
                </div>
            </main>
        </div>
    }
}

#[component]
pub fn PasswordEncryptPage() -> impl IntoView {
    view! {
        <CryptoTool
            title="Password Encrypt"
            subtitle="Encrypt a Steam password into its stored form. The result is only \
                      for editing a bot's config file (<bot>.json) directly on the server: \
                      paste it there as SteamPassword, set PasswordFormat to the same \
                      method, and restart XRFarm. Do not paste the result into the panel — \
                      in the panel's bot config, enter the actual Steam password, choose \
                      PasswordFormat, and Save; the backend encrypts it for you."
            endpoint="xrf/encrypt"
            method_field="CryptoMethod"
            text_field="StringToEncrypt"
            methods=vec![
                ("PlainText", 0),
                ("AES", 1),
                ("ProtectedDataForCurrentUser", 2),
                ("EnvironmentVariable", 3),
                ("File", 4),
            ]
            default_method=1
            input_label="Password"
            result_label="Encrypted password — for <bot>.json on the server only"
            help="AES is the usual choice. ProtectedDataForCurrentUser only works on \
                  the Windows account that encrypted it. EnvironmentVariable and File \
                  store a reference instead of the password itself: enter the variable \
                  name or file path here, and likewise in the panel the SteamPassword \
                  field holds only that name or path (choose the matching \
                  PasswordFormat and Save) — never the password or this result."
        />
    }
}

#[component]
pub fn IpcHashPage() -> impl IntoView {
    view! {
        <CryptoTool
            title="IPC Hash"
            subtitle="Hash a panel password into its stored form. The result is only \
                      for editing the global config file (XRF.json) directly on the \
                      server: paste it there as IPCPassword, set IPCPasswordFormat to \
                      the same method, and restart XRFarm. Do not paste the result into \
                      the panel — in the panel's global config, enter the actual panel \
                      password, choose IPCPasswordFormat, and Save; the backend hashes \
                      it for you."
            endpoint="xrf/hash"
            method_field="HashingMethod"
            text_field="StringToHash"
            methods=vec![("PlainText", 0), ("SCrypt", 1), ("Pbkdf2", 2)]
            default_method=1
            input_label="IPC password"
            result_label="Hashed password — for XRF.json on the server only"
            help="A hash cannot be read back: the panel checks logins against it, and \
                  pasting a hash into the panel would hash the hash, so the real \
                  password would stop working. Keep the plain password somewhere \
                  safe — losing it means editing XRF.json on the server."
        />
    }
}

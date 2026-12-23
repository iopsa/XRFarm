//! Console page: terminal (history, tab completion, sensitive
//! command masking) with a Help drawer listing every command
//! XRFarm understands, searchable and grouped by category
//! (user preview choice C, 2026-12-22 — the old Commands grid
//! below the terminal is gone; /commands redirects here).
//! The command list is the factual name/access/description
//! table from the previous panel; the UI commands
//! (commands/help/clear/clearhistory) are handled client-side
//! exactly as there.

use crate::api;
use crate::state::{storage_remove, use_app};
use crate::ui;
use leptos::prelude::*;
use serde_json::{json, Value};
use wasm_bindgen::JsCast;

pub const COMMANDS: &[(&str, &str, &str)] = &[
    ("2fa <Bots>", "Master", "Shows the current Steam Guard code for the bot's account, if a mobile authenticator file (.maFile) is set up for it."),
    ("2fano [<Bots>]", "Master", "Rejects all pending mobile confirmations (trades and market listings) for the bot."),
    ("2faok [<Bots>]", "Master", "Accepts all pending mobile confirmations (trades and market listings) for the bot."),
    ("addlicense <Bots> <AppIDs>", "Operator", "Adds a free game or package to the bot's account by AppID, for example: addlicense Friday 730. Separate several AppIDs with commas. This is how free Steam promotions are claimed."),
    ("addlicence <Bots> <AppIDs>", "Operator", "Same as addlicense (British spelling)."),
    ("al <Bots> <AppIDs>", "Operator", "Short for addlicense."),
    ("ala <AppIDs>", "Operator", "Adds a free game or package to every bot's account by AppID. Short for addlicense XRF."),
    ("balance [<Bots>]", "Master", "Shows the Steam wallet balance of the bot's account."),
    ("bgr [<Bots>]", "Master", "Shows game keys that are waiting to be redeemed in the background."),
    ("bgrclear [<Bots>]", "Master", "Clears the list of game keys waiting to be redeemed in the background."),
    ("encrypt <Method> <Text>", "Owner", "Encrypts a Steam password for <bot>.json on the server only. Never paste the result into the panel; there, enter the real password and Save."),
    ("hash <Method> <Text>", "Owner", "Hashes a panel password for XRF.json on the server only. Never paste the result into the panel; there, enter the real password and Save."),
    ("exit", "Owner", "Shuts XRFarm down. Only works from the server console, not from this panel or Steam chat."),
    ("help", "FamilySharing", "Shows the list of available commands."),
    ("farm [<Bots>]", "Master", "Shows which games the bot still has to farm for trading cards, and how many card drops are left."),
    ("fb [<Bots>]", "Master", "Shows the bot's farming blacklist: games that are never farmed."),
    ("fbadd <Bots> <AppIDs>", "Master", "Adds games, by AppID, to the bot's farming blacklist so they are never farmed."),
    ("fbrm <Bots> <AppIDs>", "Master", "Removes games, by AppID, from the bot's farming blacklist."),
    ("fq [<Bots>]", "Master", "Shows the bot's farming queue: games that are farmed before all others."),
    ("fqadd <Bots> <AppIDs>", "Master", "Adds games, by AppID, to the bot's farming queue so they are farmed first."),
    ("fqrm <Bots> <AppIDs>", "Master", "Removes games, by AppID, from the bot's farming queue."),
    ("input <Bots> <Type> <Value>", "Master", "Answers a question the bot is waiting on, for example a Steam Guard code: input Friday SteamGuard 12345. Types: Login, Password, SteamGuard, SteamParentalCode, TwoFactorAuthentication, DeviceID."),
    ("inventory [<Bots>]", "Operator", "Counts the items in the bot's Steam inventory."),
    ("level [<Bots>]", "Master", "Shows the Steam level of the bot's account."),
    ("loot <Bots>", "Master", "Sends the bot's farmed items (trading cards, booster packs and the like) to the master account in a trade offer. Which item types are sent is set by LootableTypes in the bot config."),
    ("loot^ <Bots> <AppIDs>", "Master", "Like loot, but only sends items belonging to the given games, by AppID. Separate several AppIDs with commas."),
    ("loot& <Bots>", "Master", "Rarity-based loot is not supported by XRFarm. This command only replies that it is not supported and sends nothing; use loot, loot^ or loot% instead."),
    ("loot@ <Bots> <AppIDs>", "Master", "Like loot, but only sends items belonging to the given games, by AppID. Same as loot^. Separate several AppIDs with commas."),
    ("loot% <Bots> <AppIDs>", "Master", "Like loot, but excludes items belonging to the given games, by AppID, and sends everything else. Separate several AppIDs with commas."),
    ("mab [<Bots>]", "Master", "Shows the bot's SteamTradeMatcher blacklist: accounts it will not match trades with."),
    ("mabadd <Bots> <SteamIDs>", "Master", "Adds accounts, by SteamID, to the bot's SteamTradeMatcher blacklist."),
    ("mabrm <Bots> <SteamIDs>", "Master", "Removes accounts, by SteamID, from the bot's SteamTradeMatcher blacklist."),
    ("nickname <Bots> [<Nickname>]", "Master", "Changes the bot's Steam profile name. Without a nickname it resets to the account name."),
    ("owns <Bots> [<Game>]", "Operator", "Checks whether the bot owns a game, by name or AppID. Without a game it lists everything the bot owns."),
    ("oa [<Game>]", "Operator", "Checks whether every bot owns a game, by name or AppID. Short for owns XRF."),
    ("pause <Bots>", "FamilySharing", "Pauses farming. The bot stays online and plays its idle games instead, and resumes by itself after a while. See also pause~ and pause&."),
    ("pause& <Bots> [<Seconds>]", "FamilySharing", "Pauses farming and resumes automatically after the given number of seconds."),
    ("pause~ <Bots>", "Operator", "Pauses farming until you resume it yourself with the resume command. No automatic resume."),
    ("play <Bots> <AppIDs>", "Master", "Makes the bot play the given games, by AppID, until farming takes over again. Separate several AppIDs with commas."),
    ("privacy <Bots> <Settings>", "Master", "Changes the bot's Steam profile privacy: Private, FriendsOnly or Public."),
    ("r <Bots> <Keys>", "Operator", "Short for redeem."),
    ("r^ <Bots> <Modes> <Keys>", "Operator", "Short for redeem^."),
    ("redeem <Bots> <Keys>", "Operator", "Redeems one or more Steam keys on the bot's account. Separate keys with commas."),
    ("redeem^ <Bots> <Modes> <Keys>", "Operator", "Redeems Steam keys with extra options (modes), for example distributing keys to other bots. Most people can use plain redeem instead."),
    ("reset [<Bots>]", "Master", "Makes the bot re-check its badges right away instead of waiting for the next farming check."),
    ("restart [<Bots>]", "Owner", "Restarts the bot: it logs out of Steam and back in."),
    ("resume <Bots>", "FamilySharing", "Resumes farming after a pause."),
    ("start <Bots>", "Master", "Starts the bot: it logs in to Steam and begins farming. A bot you stopped stays stopped across restarts until you start it again."),
    ("sa", "FamilySharing", "Shows the status of all bots at once."),
    ("stats [<Bots>]", "Owner", "Shows farming statistics for the bot."),
    ("status [<Bots>]", "FamilySharing", "Shows what a bot is doing right now: online, farming (and which game), paused or offline. Use XRF as the bot name to see all bots at once."),
    ("stop <Bots>", "Master", "Stops the bot and logs it out of Steam. It stays stopped across restarts until you start it again."),
    ("tb [<Bots>]", "Master", "Shows the bot's trading blacklist: accounts whose trade offers are always declined."),
    ("tbadd <Bots> <SteamIDs>", "Master", "Adds accounts, by SteamID, to the bot's trading blacklist."),
    ("tbrm <Bots> <SteamIDs>", "Master", "Removes accounts, by SteamID, from the bot's trading blacklist."),
    ("transfer <Bots> <DestinationBot>", "Master", "Moves the bot's items to another bot's account, for example: transfer Friday Main. Which item types are moved is set by TransferableTypes in the bot config."),
    ("transfer^ <Bots> <DestinationBot> [<AppIDs>]", "Master", "Like transfer, but only moves items belonging to the given games, by AppID."),
    ("transfer& <Bots> <DestinationBot>", "Master", "Rarity-based transfer is not supported by XRFarm. This command only replies that it is not supported and moves nothing; use transfer, transfer^, transfer@ or transfer% instead."),
    ("transfer@ <Bots> <DestinationBot> <AppIDs>", "Master", "Like transfer, but only moves items belonging to the given games, by AppID. Separate several AppIDs with commas."),
    ("transfer% <Bots> <DestinationBot> <AppIDs>", "Master", "Like transfer, but excludes items belonging to the given games, by AppID, and moves everything else. Separate several AppIDs with commas."),
    ("unpack [<Bots>]", "Master", "Opens all booster packs in the bot's inventory."),
    ("update", "Owner", "XRFarm does not update itself, so this command only explains that."),
    ("version", "FamilySharing", "Shows the XRFarm version."),
];

/// Help-drawer categories, in display order (preview C).
pub const COMMAND_CATEGORIES: &[&str] = &[
    "Bots & status",
    "Farming",
    "Trading & items",
    "Account, games & keys",
    "System & security",
];

/// Category of a command by name, for the Help drawer grouping.
fn command_category(name: &str) -> &'static str {
    match name {
        "balance" | "level" | "nickname" | "pause" | "pause&" | "pause~" | "play"
        | "privacy" | "restart" | "resume" | "start" | "sa" | "status" | "stop"
        | "version" => "Bots & status",
        "farm" | "fb" | "fbadd" | "fbrm" | "fq" | "fqadd" | "fqrm" | "reset"
        | "stats" => "Farming",
        "inventory" | "loot" | "loot^" | "loot&" | "loot@" | "loot%" | "mab"
        | "mabadd" | "mabrm" | "tb" | "tbadd" | "tbrm" | "transfer" | "transfer^"
        | "transfer&" | "transfer@" | "transfer%" | "unpack" => "Trading & items",
        "encrypt" | "hash" | "exit" | "help" | "update" => "System & security",
        // 2fa family, addlicense family, bgr, input, owns/oa,
        // redeem family.
        _ => "Account, games & keys",
    }
}

/// Client-side commands, not sent to the server.
const UI_COMMANDS: &[(&str, &str)] = &[
    ("commands", "Prints available commands."),
    ("help <Command>", "Prints help."),
    ("clear", "Clears the entire terminal output"),
    ("clearhistory", "Clears the entire terminal history"),
];

/// Commands whose arguments are secrets (Guard codes, passwords,
/// game keys): never kept in terminal history, masked in the echo.
const SENSITIVE: &[&str] = &["input", "redeem", "redeem^", "r", "r^", "encrypt", "hash"];

fn command_name(command: &str) -> String {
    command
        .trim()
        .trim_start_matches('!')
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_lowercase()
}

fn is_sensitive(command: &str) -> bool {
    SENSITIVE.contains(&command_name(command).as_str())
}

fn mask_command(command: &str) -> String {
    if !is_sensitive(command) {
        return command.to_string();
    }
    let first = command.trim().split_whitespace().next().unwrap_or_default();
    format!("{first} ••••••")
}

/// UTF-16 code-unit length (what DOM selection APIs count).
fn utf16_len(text: &str) -> u32 {
    text.chars().map(|c| c.len_utf16() as u32).sum()
}

/// Byte index for a UTF-16 code-unit offset. Treating the DOM
/// offset as a char index breaks Ctrl+U/K after non-BMP text
/// (emoji are 2 UTF-16 units but 1 char).
fn utf16_offset_to_byte(text: &str, offset: usize) -> usize {
    let mut units = 0usize;
    for (byte, ch) in text.char_indices() {
        if units >= offset {
            return byte;
        }
        units += ch.len_utf16();
    }
    text.len()
}

fn all_names() -> Vec<&'static str> {
    let mut names: Vec<&'static str> = COMMANDS
        .iter()
        .map(|(command, _, _)| command.split_whitespace().next().unwrap_or_default())
        .chain(
            UI_COMMANDS
                .iter()
                .map(|(command, _)| command.split_whitespace().next().unwrap_or_default()),
        )
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

fn template_for(name: &str) -> Option<&'static str> {
    COMMANDS
        .iter()
        .find(|(command, _, _)| command.split_whitespace().next() == Some(name))
        .map(|(command, _, _)| *command)
        .or_else(|| {
            UI_COMMANDS
                .iter()
                .find(|(command, _)| command.split_whitespace().next() == Some(name))
                .map(|(command, _)| *command)
        })
}

fn now_time() -> String {
    let date = js_sys::Date::new_0();
    format!(
        "{:02}:{:02}:{:02}",
        date.get_hours(),
        date.get_minutes(),
        date.get_seconds()
    )
}

/// Tab completes; Shift+Tab (and modified Tab) passes through
/// so keyboard focus navigation keeps working.
fn tab_completes(shift: bool, ctrl: bool, alt: bool, meta: bool) -> bool {
    !shift && !ctrl && !alt && !meta
}

#[derive(Debug, Clone, PartialEq)]
enum CompletionKind {
    Command,
    Param { command: String, param: String },
}

#[derive(Debug, Clone, PartialEq)]
struct CompletionContext {
    fragment: String,
    replace_start: usize,
    replace_end: usize,
    kind: CompletionKind,
}

/// Work out what Tab would complete at the caret/selection.
/// Caret-aware: text after the completed token is preserved,
/// and the whole token segment around the caret is replaced.
/// An empty fragment (right after a space or comma) is a valid
/// completion point. Returns None past the command template's
/// parameters — there is nothing honest to complete there.
fn completion_context(input: &str, sel_start: usize, sel_end: usize) -> Option<CompletionContext> {
    let clamp_boundary = |mut pos: usize| {
        pos = pos.min(input.len());
        while pos > 0 && !input.is_char_boundary(pos) {
            pos -= 1;
        }
        pos
    };
    let sel_start = clamp_boundary(sel_start);
    let sel_end = clamp_boundary(sel_end.max(sel_start));
    let head = &input[..sel_start];
    let selected = &input[sel_start..sel_end];
    if selected.contains([' ', '\t', ',']) {
        return None;
    }
    let fragment_start = head.rfind([' ', '\t', ',']).map(|pos| pos + 1).unwrap_or(0);
    let typed = &head[fragment_start..];
    // A selected placeholder (<Bots>, [<Nickname>], …) completes
    // as an empty fragment; a selected word completes as itself.
    let selected_is_placeholder = selected.starts_with('<') || selected.starts_with('[');
    let (fragment, mut replace_start) = if !typed.is_empty() {
        (typed.to_string(), fragment_start)
    } else if selected_is_placeholder {
        (String::new(), sel_start)
    } else {
        (selected.to_string(), sel_start)
    };
    let replace_end = input[sel_end..]
        .find([' ', '\t', ','])
        .map(|pos| sel_end + pos)
        .unwrap_or(input.len());

    let tokens: Vec<&str> = head.split_whitespace().collect();
    let token_index = if head.ends_with(',') {
        tokens.len().saturating_sub(1)
    } else if head.is_empty() || head.ends_with([' ', '\t']) {
        tokens.len()
    } else {
        tokens.len().saturating_sub(1)
    };
    let kind = if token_index == 0 {
        CompletionKind::Command
    } else {
        let command = tokens.first()?.trim_start_matches('!').to_lowercase();
        let template = template_for(&command)?;
        let params: Vec<&str> = template.split_whitespace().skip(1).collect();
        let param = params.get(token_index - 1)?;
        CompletionKind::Param {
            command,
            param: param.trim_matches(['[', ']', '<', '>']).to_lowercase(),
        }
    };
    // Preserve a leading ! (command position, or a help topic):
    // match without it and replace only after it.
    let fragment = if fragment.starts_with('!') && matches!(&kind, CompletionKind::Command)
        || (fragment.starts_with('!')
            && matches!(&kind, CompletionKind::Param { param, .. } if param == "command"))
    {
        replace_start += 1;
        fragment[1..].to_string()
    } else {
        fragment
    };
    Some(CompletionContext {
        fragment,
        replace_start,
        replace_end,
        kind,
    })
}

fn completion_candidates(context: &CompletionContext, bot_names: &[String]) -> Vec<String> {
    let all: Vec<String> = match &context.kind {
        CompletionKind::Command => all_names().into_iter().map(str::to_string).collect(),
        CompletionKind::Param { command, param } => match param.as_str() {
            "bots" | "destinationbot" => bot_names
                .iter()
                .cloned()
                .chain(
                    ["XRF", "@ALL", "@FARMING", "@IDLE", "@OFFLINE", "@ONLINE"]
                        .into_iter()
                        .map(str::to_string),
                )
                .collect(),
            "command" => all_names().into_iter().map(str::to_string).collect(),
            "modes" => ["FD", "FF", "FKMD", "SD", "SF", "SI", "SKMG", "V"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            "type" => [
                "DeviceID",
                "Login",
                "Password",
                "SteamGuard",
                "SteamParentalCode",
                "TwoFactorAuthentication",
            ]
            .into_iter()
            .map(str::to_string)
            .collect(),
            "settings" => ["Private", "FriendsOnly", "Public"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            "method" => match command.as_str() {
                "encrypt" => [
                    "PlainText",
                    "AES",
                    "ProtectedDataForCurrentUser",
                    "EnvironmentVariable",
                    "File",
                ]
                .into_iter()
                .map(str::to_string)
                .collect(),
                "hash" => ["PlainText", "SCrypt", "Pbkdf2"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                _ => Vec::new(),
            },
            _ => Vec::new(),
        },
    };
    let fragment = context.fragment.to_lowercase();
    let mut seen: Vec<String> = Vec::new();
    all.into_iter()
        .filter(|candidate| candidate.to_lowercase().starts_with(&fragment))
        .filter(|candidate| {
            let key = candidate.to_lowercase();
            if seen.contains(&key) {
                false
            } else {
                seen.push(key);
                true
            }
        })
        .collect()
}

/// Longest common prefix, compared case-insensitively and
/// rendered in the first candidate's casing.
fn common_prefix(candidates: &[String]) -> String {
    let Some(first) = candidates.first() else {
        return String::new();
    };
    let mut prefix = String::new();
    for (index, ch) in first.chars().enumerate() {
        let matches_all = candidates.iter().all(|candidate| {
            candidate
                .chars()
                .nth(index)
                .is_some_and(|other| other.to_lowercase().eq(ch.to_lowercase()))
        });
        if !matches_all {
            break;
        }
        prefix.push(ch);
    }
    prefix
}

/// State between Tabs: first Tab inserts the common prefix,
/// further Tabs (with the input untouched) cycle candidates.
#[derive(Debug, Clone, PartialEq)]
struct CompletionCycle {
    result: String,
    prefix: String,
    suffix: String,
    candidates: Vec<String>,
    index: Option<usize>,
}

/// One Tab press. Returns (new input, caret byte offset, cycle
/// state to keep for the next Tab).
fn next_completion(
    cycle: Option<&CompletionCycle>,
    input: &str,
    sel_start: usize,
    sel_end: usize,
    bot_names: &[String],
) -> Option<(String, usize, CompletionCycle)> {
    if let Some(cycle) = cycle {
        if cycle.result == input && !cycle.candidates.is_empty() {
            let index = cycle
                .index
                .map_or(0, |index| (index + 1) % cycle.candidates.len());
            let inserted = &cycle.candidates[index];
            let result = format!("{}{}{}", cycle.prefix, inserted, cycle.suffix);
            let caret = cycle.prefix.len() + inserted.len();
            return Some((
                result.clone(),
                caret,
                CompletionCycle {
                    result,
                    index: Some(index),
                    ..cycle.clone()
                },
            ));
        }
    }
    let context = completion_context(input, sel_start, sel_end)?;
    let candidates = completion_candidates(&context, bot_names);
    if candidates.is_empty() {
        return None;
    }
    let inserted = common_prefix(&candidates);
    let prefix = input[..context.replace_start].to_string();
    let suffix = input[context.replace_end..].to_string();
    let result = format!("{prefix}{inserted}{suffix}");
    let caret = prefix.len() + inserted.len();
    Some((
        result.clone(),
        caret,
        CompletionCycle {
            result,
            prefix,
            suffix,
            candidates,
            index: None,
        },
    ))
}

/// Commands whose response may itself be a secret (an encrypted
/// password, a hash, a Guard-code answer): Ctrl+L during one
/// discards the response instead of printing it into the
/// just-cleared terminal.
fn discards_on_clear(name: &str) -> bool {
    matches!(name, "encrypt" | "hash" | "input")
}

const DISCARDED_NOTICE: &str = "Response discarded — the terminal was cleared while it ran.";

fn response_after_clear(discard: bool, cleared: bool, text: String) -> String {
    if discard && cleared {
        DISCARDED_NOTICE.to_string()
    } else {
        text
    }
}

#[derive(Debug, Clone, PartialEq)]
struct TermLine {
    id: u64,
    command: bool,
    time: String,
    text: String,
}

/// The command currently executing (queued commands have no
/// lines yet, so Ctrl+L cannot touch them).
#[derive(Debug, Clone, PartialEq)]
struct InFlight {
    echo_id: u64,
    response_id: u64,
    discard_on_clear: bool,
    cleared: bool,
}

/// Ctrl+L: drop completed lines but keep the in-flight
/// command echo and its response placeholder, so the response
/// still lands somewhere visible. For a discard-on-clear
/// command the placeholder says the response will be dropped.
fn clear_terminal_lines(lines: &[TermLine], in_flight: Option<&InFlight>) -> Vec<TermLine> {
    let Some(in_flight) = in_flight else {
        return Vec::new();
    };
    lines
        .iter()
        .filter(|line| line.id == in_flight.echo_id || line.id == in_flight.response_id)
        .map(|line| {
            let mut line = line.clone();
            if in_flight.discard_on_clear && line.id == in_flight.response_id {
                line.text = "… (response will be discarded — terminal cleared)".to_string();
            }
            line
        })
        .collect()
}

#[component]
pub fn ConsolePage() -> impl IntoView {
    let app = use_app();
    // History is memory-only; clear the legacy persisted copy,
    // which may hold codes and keys.
    storage_remove("command-history");

    let next_id = StoredValue::new(1u64);
    let make_line = move |command: bool, text: String| {
        // try_*: a queued command may run after unmount.
        let id = next_id.try_get_value().unwrap_or(0);
        let _ = next_id.try_set_value(id + 1);
        TermLine {
            id,
            command,
            time: now_time(),
            text,
        }
    };

    let lines = RwSignal::new(vec![make_line(
        false,
        "For a list of available commands type: commands\n\
         For a short description of a command type: help <command>"
            .to_string(),
    )]);
    let input = RwSignal::new(String::new());
    let history = RwSignal::new(Vec::<String>::new());
    let history_index = RwSignal::new(-1i32);
    let draft = RwSignal::new(String::new());
    let search = RwSignal::new(String::new());
    let help_open = RwSignal::new(false);
    let help_search_ref = NodeRef::<leptos::html::Input>::new();
    let help_root_ref = NodeRef::<leptos::html::Div>::new();
    let help_inerted =
        StoredValue::new_local(Vec::<(web_sys::HtmlElement, bool)>::new());
    let busy_count = RwSignal::new(0usize);
    let queue: std::rc::Rc<std::cell::RefCell<std::collections::VecDeque<String>>> =
        std::rc::Rc::new(std::cell::RefCell::new(std::collections::VecDeque::new()));
    let queue_running = std::rc::Rc::new(std::cell::Cell::new(false));
    let in_flight: std::rc::Rc<std::cell::RefCell<Option<InFlight>>> =
        std::rc::Rc::new(std::cell::RefCell::new(None));
    let last_tab_ms = StoredValue::new(0.0f64);
    let completion_cycle = StoredValue::new(Option::<CompletionCycle>::None);
    let input_ref = NodeRef::<leptos::html::Input>::new();
    let output_ref = NodeRef::<leptos::html::Div>::new();

    let timestamps = move || {
        app.setting("timestamps", json!(false))
            .as_bool()
            .unwrap_or(false)
    };

    Effect::new(move |_| {
        if let Some(element) = input_ref.get() {
            let _ = element.focus();
        }
    });

    // Keep the tail in view as lines arrive — unless the user
    // scrolled up to read, in which case do not yank them down.
    Effect::new(move |_| {
        lines.with(|_| {});
        let near_bottom = output_ref
            .get()
            .map(|element| {
                element.scroll_top() + element.client_height() >= element.scroll_height() - 40
            })
            .unwrap_or(true);
        if !near_bottom {
            return;
        }
        // Capture the element: the NodeRef may be disposed by
        // the time the timer fires (navigated away).
        let element = output_ref.get();
        set_timeout(
            move || {
                if let Some(element) = &element {
                    if element.is_connected() {
                        element.set_scroll_top(element.scroll_height());
                    }
                }
            },
            std::time::Duration::from_millis(0),
        );
    });

    let push_line = move |command: bool, text: String| -> u64 {
        let line = make_line(command, text);
        let id = line.id;
        let _ = lines.try_update(|list| {
            list.push(line);
            if list.len() > 500 {
                let excess = list.len() - 500;
                list.drain(0..excess);
            }
        });
        id
    };

    let in_flight_execute = in_flight.clone();
    let execute: std::rc::Rc<dyn Fn(String)> = std::rc::Rc::new(move |raw: String| {
        let command = raw.trim().to_string();
        if command.is_empty() {
            return;
        }
        // Sequential queue: commands run one at a time in the
        // order typed, so responses never interleave or land
        // out of order, and busy state is visible.
        queue.borrow_mut().push_back(command);
        let _ = busy_count.try_update(|count| *count += 1);
        if queue_running.get() {
            return;
        }
        queue_running.set(true);
        let queue = queue.clone();
        let queue_running = queue_running.clone();
        let in_flight = in_flight_execute.clone();
        wasm_bindgen_futures::spawn_local(async move {
            loop {
                let Some(command) = queue.borrow_mut().pop_front() else {
                    break;
                };
                // History/echo at run time, so terminal order
                // matches execution order.
                let _ = history_index.try_set(-1);
                if !is_sensitive(&command) {
                    let _ = history.try_update(|list| {
                        if list.first() != Some(&command) {
                            list.insert(0, command.clone());
                            list.truncate(20);
                        }
                    });
                }
                let mut parts = command.split_whitespace();
                let name = parts
                    .next()
                    .unwrap_or_default()
                    .trim_start_matches('!')
                    .to_lowercase();
                let echo_id = push_line(true, mask_command(&command));
                let response_id = push_line(false, "…".to_string());
                let discard_on_clear = discards_on_clear(&name);
                *in_flight.borrow_mut() = Some(InFlight {
                    echo_id,
                    response_id,
                    discard_on_clear,
                    cleared: false,
                });
                let in_flight_finish = in_flight.clone();
                let finish = move |text: String| {
                    // Ctrl+L during encrypt/hash/input discards
                    // the (secret-bearing) response with a notice
                    // instead of printing it after the clear.
                    let cleared = in_flight_finish
                        .borrow()
                        .as_ref()
                        .is_some_and(|flight| flight.response_id == response_id && flight.cleared);
                    let text =
                        response_after_clear(discard_on_clear, cleared, text.trim().to_string());
                    let _ = lines.try_update(|list| {
                        if let Some(line) = list.iter_mut().find(|line| line.id == response_id) {
                            line.text = text;
                            line.time = now_time();
                        }
                    });
                };
                match name.as_str() {
                    "commands" => {
                        let server: Vec<&str> = COMMANDS
                            .iter()
                            .map(|(command, _, _)| {
                                command.split_whitespace().next().unwrap_or_default()
                            })
                            .collect();
                        let ui: Vec<&str> = UI_COMMANDS
                            .iter()
                            .map(|(command, _)| {
                                command.split_whitespace().next().unwrap_or_default()
                            })
                            .collect();
                        finish(format!(
                            "Available XRF commands: {}\n\nAvailable UI commands: {}",
                            server.join(", "),
                            ui.join(", ")
                        ));
                    }
                    "help" => match parts.next() {
                        Some(topic) => {
                            let topic = topic.trim_start_matches('!').to_lowercase();
                            let topic = topic.as_str();
                            let found = COMMANDS
                                .iter()
                                .find(|(command, _, _)| {
                                    command.split_whitespace().next() == Some(topic)
                                })
                                .map(|(_, _, description)| description.to_string())
                                .or_else(|| {
                                    UI_COMMANDS
                                        .iter()
                                        .find(|(command, _)| {
                                            command.split_whitespace().next() == Some(topic)
                                        })
                                        .map(|(_, description)| description.to_string())
                                });
                            finish(found.unwrap_or_else(|| {
                        format!("No help available for '{topic}'. Type 'commands' for the list.")
                    }));
                        }
                        None => finish(
                            "Type 'commands' for the list of available commands, \
                     or 'help <command>' for a short description of one command. \
                     <Bots> is a bot name, or XRF for all bots at once."
                                .to_string(),
                        ),
                    },
                    "clear" => {
                        let _ = lines.try_set(Vec::new());
                    }
                    "clearhistory" => {
                        let _ = history.try_set(Vec::new());
                        finish("Terminal history has been cleared.".to_string());
                    }
                    _ => match api::command(&command).await {
                        Ok(Value::String(text)) => finish(text),
                        Ok(Value::Null) => finish(String::new()),
                        Ok(other) => finish(
                            serde_json::to_string_pretty(&other)
                                .unwrap_or_else(|_| other.to_string()),
                        ),
                        Err(err) => finish(format!("Error: {}", err.message)),
                    },
                }
                {
                    let mut flight = in_flight.borrow_mut();
                    if flight
                        .as_ref()
                        .is_some_and(|flight| flight.response_id == response_id)
                    {
                        *flight = None;
                    }
                }
                let _ = busy_count.try_update(|count| *count = count.saturating_sub(1));
            }
            queue_running.set(false);
        });
    });

    let submit: std::rc::Rc<dyn Fn()> = std::rc::Rc::new({
        let execute = execute.clone();
        move || {
            let command = input.get_untracked();
            input.set(String::new());
            let _ = completion_cycle.try_set_value(None);
            execute(command);
        }
    });
    let submit_click = submit.clone();
    let submit_key = submit.clone();

    // Tab completion: first Tab inserts the candidates' common
    // prefix, further Tabs cycle them. Command names first,
    // then parameter values (bot names/groups, help topics,
    // modes, input types, privacy settings, encrypt/hash
    // methods) based on the command template — never beyond
    // the template's parameters.
    let autocomplete = move || {
        let current = input.get_untracked();
        let cycle = completion_cycle.get_value();
        let cycling = cycle.as_ref().is_some_and(|cycle| cycle.result == current);
        if current.trim().is_empty() {
            // Double-tab on an empty line lists the commands.
            let now = js_sys::Date::now();
            if now - last_tab_ms.get_value() <= 500.0 {
                let leading = &current[..current.len() - current.trim_start().len()];
                input.set(format!("{leading}commands"));
                let _ = completion_cycle.try_set_value(None);
            }
            last_tab_ms.set_value(now);
            return;
        }
        // Alias expansion, as in the previous terminal (but not
        // while cycling candidates through the alias text).
        if !cycling {
            let trimmed = current.trim();
            let expansion = match trimmed.trim_start_matches('!') {
                "oa" => Some("owns XRF"),
                "sa" => Some("status XRF"),
                "r" => Some("redeem"),
                "r^" => Some("redeem^"),
                _ => None,
            };
            if let Some(expansion) = expansion {
                let bang = if trimmed.starts_with('!') { "!" } else { "" };
                input.set(format!("{bang}{expansion}"));
                let _ = completion_cycle.try_set_value(None);
                return;
            }
        }
        let element = input_ref.get();
        let (sel_start, sel_end) = element
            .as_ref()
            .map(|element| {
                let start = element
                    .selection_start()
                    .ok()
                    .flatten()
                    .unwrap_or_else(|| utf16_len(&current)) as usize;
                let end = element
                    .selection_end()
                    .ok()
                    .flatten()
                    .unwrap_or(start as u32) as usize;
                (
                    utf16_offset_to_byte(&current, start),
                    utf16_offset_to_byte(&current, end),
                )
            })
            .unwrap_or((current.len(), current.len()));
        let bot_names: Vec<String> = app
            .bots
            .with_untracked(|bots| bots.iter().map(|bot| bot.name.clone()).collect());
        let Some((next, caret, next_cycle)) =
            next_completion(cycle.as_ref(), &current, sel_start, sel_end, &bot_names)
        else {
            return;
        };
        let _ = completion_cycle.try_set_value(Some(next_cycle));
        let caret_utf16 = utf16_len(&next[..caret]);
        input.set(next);
        // The value prop update can move the caret; put it back
        // right after the inserted completion.
        if let Some(element) = element {
            set_timeout(
                move || {
                    if element.is_connected() {
                        let _ = element.set_selection_range(caret_utf16, caret_utf16);
                    }
                },
                std::time::Duration::from_millis(0),
            );
        }
    };

    // Ctrl+L: clear completed lines, keep the in-flight command
    // and its placeholder (queued commands have no lines yet
    // and are unaffected).
    let clear_terminal = {
        let in_flight = in_flight.clone();
        move || {
            let mut flight = in_flight.borrow_mut();
            if let Some(flight) = flight.as_mut() {
                flight.cleared = true;
            }
            let retained = clear_terminal_lines(&lines.get_untracked(), flight.as_ref());
            drop(flight);
            lines.set(retained);
        }
    };

    let history_move = move |delta: i32| {
        let _ = completion_cycle.try_set_value(None);
        let list = history.get_untracked();
        if list.is_empty() {
            return;
        }
        let index = history_index.get_untracked();
        if delta > 0 {
            // Up: older.
            if index == -1 {
                draft.set(input.get_untracked());
            }
            let next = (index + 1).min(list.len() as i32 - 1);
            history_index.set(next);
            input.set(list[next as usize].clone());
        } else if index > 0 {
            let next = index - 1;
            history_index.set(next);
            input.set(list[next as usize].clone());
        } else if index == 0 {
            history_index.set(-1);
            input.set(draft.get_untracked());
        }
        if let Some(element) = input_ref.get() {
            let len = utf16_len(&input.get_untracked());
            let _ = element.set_selection_range(len, len);
        }
    };

    let fill_input = move |template: &'static str| {
        let _ = completion_cycle.try_set_value(None);
        input.set(template.to_string());
        if let Some(element) = input_ref.get() {
            let _ = element.focus();
            // Select the first placeholder so typing replaces it.
            if let Some(start) = template.find(['<', '[']) {
                let end = template[start..]
                    .find(['>', ']'])
                    .map(|pos| start + pos + 1)
                    .unwrap_or(template.len());
                let _ = element.set_selection_range(
                    utf16_len(&template[..start]),
                    utf16_len(&template[..end]),
                );
            } else {
                let len = utf16_len(template);
                let _ = element.set_selection_range(len, len);
            }
        }
        if let Some(element) = output_ref.get() {
            element.scroll_into_view();
        }
    };

    // Keyed grid: searching re-diffs indices instead of
    // remounting every command card per keystroke.
    let filtered = Memo::new(move |_| {
        let query = search.get().to_lowercase();
        COMMANDS
            .iter()
            .enumerate()
            .filter(|(_, (command, access, description))| {
                let name = command.split_whitespace().next().unwrap_or_default();
                query.is_empty()
                    || command.to_lowercase().contains(&query)
                    || access.to_lowercase().contains(&query)
                    || description.to_lowercase().contains(&query)
                    || command_category(name).to_lowercase().contains(&query)
            })
            .map(|(index, _)| index)
            .collect::<Vec<_>>()
    });

    // Opening Help focuses its search box and makes the rest of
    // the page inert (it declares aria-modal, so background
    // focus/clicks must actually be blocked); closing restores.
    Effect::new(move |_| {
        if help_open.get() {
            if let Some(root) = help_root_ref.get() {
                help_inerted.set_value(ui::inert_outside(&root));
            }
            if let Some(element) = help_search_ref.get() {
                let _ = element.focus();
            }
        } else if let Some(changed) =
            help_inerted.try_update_value(|list| std::mem::take(list))
        {
            for (element, was_inert) in changed {
                element.set_inert(was_inert);
            }
        }
    });
    on_cleanup(move || {
        if let Some(changed) = help_inerted.try_update_value(|list| std::mem::take(list)) {
            for (element, was_inert) in changed {
                element.set_inert(was_inert);
            }
        }
    });

    view! {
        <div class="content">
            <main class="main-container">
                <div class="page page--fit">
                    <h1 class="page__title">"Console"</h1>
                    <p class="page__subtitle">
                        "Run XRFarm commands. Tab completes; Help lists every command."
                    </p>
                    <div class="terminal" on:click=move |_| {
                        let selecting = web_sys::window()
                            .and_then(|window| window.get_selection().ok().flatten())
                            .map(|selection| !selection.is_collapsed())
                            .unwrap_or(false);
                        if !selecting {
                            if let Some(element) = input_ref.get() {
                                let _ = element.focus();
                            }
                        }
                    }>
                        <div class="terminal__output" node_ref=output_ref role="log"
                            aria-label="Command output">
                            <For each=move || lines.get() key=|line| (line.id, line.text.clone())
                                children=move |line| {
                                    let sign = if line.command { ">" } else { "<" };
                                    view! {
                                        <div class=if line.command {
                                            "terminal__line--cmd"
                                        } else {
                                            ""
                                        }>
                                            {move || timestamps().then(|| {
                                                format!("[{}] ", line.time)
                                            })}
                                            {format!("{sign} {}", line.text)}
                                        </div>
                                    }
                                }/>
                        </div>
                        <div class="terminal__input">
                            {move || (busy_count.get() > 0).then(|| view! {
                                <span role="status" style="font-size:.85em">
                                    {format!("Running… ({} queued)", busy_count.get())}
                                </span>
                            })}
                            <button type="button" title="Send command"
                                aria-label="Send command"
                                style="background:none;border:0;color:inherit;cursor:pointer;font:inherit;padding:.2em .4em"
                                on:click=move |ev| {
                                    ev.stop_propagation();
                                    submit_click();
                                }>{">"}</button>
                            <input autocomplete="off" data-form-type="other" data-lpignore="true" data-1p-ignore="true" node_ref=input_ref type="text" spellcheck="false"
                                enterkeyhint="enter" aria-label="Console"
                               
                                prop:value=move || input.get()
                                on:input=move |ev| {
                                    if let Some(target) = ev.target() {
                                        if let Ok(element) =
                                            target.dyn_into::<web_sys::HtmlInputElement>()
                                        {
                                            input.set(element.value());
                                        }
                                    }
                                }
                                on:keydown=move |ev: web_sys::KeyboardEvent| {
                                    match ev.key().as_str() {
                                        "Enter" => submit_key(),
                                        "Tab" => {
                                            // Shift+Tab (and modified
                                            // Tab) passes through for
                                            // focus navigation.
                                            if tab_completes(
                                                ev.shift_key(),
                                                ev.ctrl_key(),
                                                ev.alt_key(),
                                                ev.meta_key(),
                                            ) {
                                                ev.prevent_default();
                                                autocomplete();
                                            }
                                        }
                                        "ArrowUp" => {
                                            ev.prevent_default();
                                            history_move(1);
                                        }
                                        "ArrowDown" => {
                                            ev.prevent_default();
                                            history_move(-1);
                                        }
                                        "l" | "L" if ev.ctrl_key() => {
                                            ev.prevent_default();
                                            clear_terminal();
                                        }
                                        "a" | "A" if ev.ctrl_key() => {
                                            ev.prevent_default();
                                            if let Some(element) = input_ref.get() {
                                                let _ = element.set_selection_range(0, 0);
                                            }
                                        }
                                        "e" | "E" if ev.ctrl_key() => {
                                            ev.prevent_default();
                                            if let Some(element) = input_ref.get() {
                                                let len =
                                                    utf16_len(&input.get_untracked());
                                                let _ = element
                                                    .set_selection_range(len, len);
                                            }
                                        }
                                        "w" | "W" if ev.ctrl_key() => {
                                            ev.prevent_default();
                                            if let Some(element) = input_ref.get() {
                                                let pos = element
                                                    .selection_start()
                                                    .ok()
                                                    .flatten()
                                                    .unwrap_or(0)
                                                    as usize;
                                                let value = input.get_untracked();
                                                let cut =
                                                    utf16_offset_to_byte(&value, pos);
                                                let head = value[..cut]
                                                    .trim_end_matches(' ');
                                                let word_start = head
                                                    .rfind(' ')
                                                    .map(|i| i + 1)
                                                    .unwrap_or(0);
                                                let next = format!(
                                                    "{}{}",
                                                    &value[..word_start],
                                                    &value[cut..]
                                                );
                                                input.set(next);
                                                let caret = utf16_len(
                                                    &value[..word_start],
                                                );
                                                let _ = element
                                                    .set_selection_range(caret, caret);
                                            }
                                        }
                                        "u" | "U" if ev.ctrl_key() => {
                                            ev.prevent_default();
                                            if let Some(element) = input_ref.get() {
                                                let pos = element
                                                    .selection_start()
                                                    .ok()
                                                    .flatten()
                                                    .unwrap_or(0)
                                                    as usize;
                                                let value = input.get_untracked();
                                                let cut =
                                                    utf16_offset_to_byte(&value, pos);
                                                input.set(value[cut..].to_string());
                                                let _ = element.set_selection_range(0, 0);
                                            }
                                        }
                                        "k" | "K" if ev.ctrl_key() => {
                                            ev.prevent_default();
                                            if let Some(element) = input_ref.get() {
                                                let pos = element
                                                    .selection_start()
                                                    .ok()
                                                    .flatten()
                                                    .unwrap_or(0)
                                                    as usize;
                                                let value = input.get_untracked();
                                                let cut =
                                                    utf16_offset_to_byte(&value, pos);
                                                input.set(value[..cut].to_string());
                                            }
                                        }
                                        _ => {}
                                    }
                                }/>
                            <button type="button" class="terminal__help"
                                aria-label="Command help" title="Command help"
                                aria-haspopup="dialog"
                                on:click=move |ev| {
                                    ev.stop_propagation();
                                    search.set(String::new());
                                    help_open.set(true);
                                }>"? Help"</button>
                        </div>
                    </div>

                    {move || help_open.get().then(|| view! {
                        <div class="cmd-help__backdrop" node_ref=help_root_ref
                            on:click=move |_| {
                                help_open.set(false);
                                if let Some(element) = input_ref.get() {
                                    let _ = element.focus();
                                }
                            }>
                            <aside class="cmd-help" role="dialog" aria-modal="true"
                                aria-label="Command help"
                                on:click=move |ev| ev.stop_propagation()
                                on:keydown=move |ev: web_sys::KeyboardEvent| {
                                    if ev.key() == "Tab" {
                                        // Focus trap: wrap inside
                                        // the drawer.
                                        if let Some(root) = help_root_ref.get() {
                                            let focusable =
                                                ui::focusable_elements(&root);
                                            if !focusable.is_empty() {
                                                let active = web_sys::window()
                                                    .and_then(|w| w.document())
                                                    .and_then(|d| d.active_element());
                                                let pos = active.and_then(|active| {
                                                    focusable.iter().position(|el| {
                                                        web_sys::Element::from(
                                                            el.clone(),
                                                        ) == active
                                                    })
                                                });
                                                let next = match (pos, ev.shift_key()) {
                                                    (Some(0), true) | (None, true) => {
                                                        focusable.len() - 1
                                                    }
                                                    (Some(i), false)
                                                        if i + 1 < focusable.len() =>
                                                    {
                                                        i + 1
                                                    }
                                                    (Some(_), false) => 0,
                                                    (Some(i), true) => i - 1,
                                                    (None, false) => 0,
                                                };
                                                ev.prevent_default();
                                                let _ = focusable[next].focus();
                                            }
                                        }
                                    } else if ev.key() == "Escape" {
                                        ev.prevent_default();
                                        help_open.set(false);
                                        if let Some(element) = input_ref.get() {
                                            let _ = element.focus();
                                        }
                                    }
                                }>
                                <div class="cmd-help__head">
                                    <div>
                                        <h2 class="cmd-help__title">"Commands"</h2>
                                        <p class="cmd-help__sub">
                                            "Click a command to fill it in — \
                                             it is not run until you press Enter. "
                                            <span>{move || format!(
                                                "{} of {}", filtered.get().len(), COMMANDS.len()
                                            )}</span>
                                        </p>
                                    </div>
                                    <button type="button" class="cmd-help__close"
                                        aria-label="Close command help"
                                        on:click=move |_| {
                                            help_open.set(false);
                                            if let Some(element) = input_ref.get() {
                                                let _ = element.focus();
                                            }
                                        }>"✕"</button>
                                </div>
                                <input class="search cmd-help__search" type="search"
                                    name="xrf-search-commands" autocomplete="off"
                                    data-form-type="other" data-lpignore="true"
                                    data-1p-ignore="true" placeholder="Search commands…"
                                    aria-label="Search commands" node_ref=help_search_ref
                                    prop:value=move || search.get()
                                    on:input=move |ev| {
                                        if let Some(target) = ev.target() {
                                            if let Ok(element) =
                                                target.dyn_into::<web_sys::HtmlInputElement>()
                                            {
                                                search.set(element.value());
                                            }
                                        }
                                    }/>
                                <div class="cmd-help__list">
                                    {COMMAND_CATEGORIES.iter().map(|category| {
                                        let category = *category;
                                        view! {
                                            {move || {
                                                let rows: Vec<usize> = filtered.get()
                                                    .into_iter()
                                                    .filter(|index| {
                                                        let name = COMMANDS[*index].0
                                                            .split_whitespace()
                                                            .next()
                                                            .unwrap_or_default();
                                                        command_category(name) == category
                                                    })
                                                    .collect();
                                                (!rows.is_empty()).then(|| view! {
                                                    <h3 class="cmd-help__cat">{category}</h3>
                                                    {rows.into_iter().map(|index| {
                                                        let (command, access, description) =
                                                            COMMANDS[index];
                                                        view! {
                                                            <button type="button"
                                                                class="cmd-help__row"
                                                                on:click=move |_| {
                                                                    help_open.set(false);
                                                                    fill_input(command);
                                                                }>
                                                                <span class="cmd-help__row-top">
                                                                    <span class="cmd-help__name">
                                                                        {command}
                                                                    </span>
                                                                    <span class="cmd-help__access">
                                                                        {access}
                                                                    </span>
                                                                </span>
                                                                <span class="cmd-help__desc">
                                                                    {description}
                                                                </span>
                                                            </button>
                                                        }
                                                    }).collect_view()}
                                                })
                                            }}
                                        }
                                    }).collect_view()}
                                    {move || filtered.get().is_empty().then(|| view! {
                                        <p class="empty-note">
                                            "No command matches your search."
                                        </p>
                                    })}
                                </div>
                            </aside>
                        </div>
                    })}
                </div>
            </main>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn help_categories_cover_all_commands() {
        assert_eq!(COMMANDS.len(), 63);
        let counts: Vec<usize> = COMMAND_CATEGORIES
            .iter()
            .map(|category| {
                COMMANDS
                    .iter()
                    .filter(|(command, _, _)| {
                        command_category(
                            command.split_whitespace().next().unwrap_or_default(),
                        ) == *category
                    })
                    .count()
            })
            .collect();
        // Preview C grouping: 15 / 9 / 18 / 16 / 5.
        assert_eq!(counts, vec![15, 9, 18, 16, 5]);
    }

    #[test]
    fn sensitive_masking() {
        assert_eq!(
            mask_command("input Friday SteamGuard 12345"),
            "input ••••••"
        );
        assert_eq!(mask_command("!redeem Friday AAAAA-BBBBB"), "!redeem ••••••");
        assert_eq!(mask_command("encrypt AES secret"), "encrypt ••••••");
        assert_eq!(mask_command("status Friday"), "status Friday");
        assert!(COMMANDS.iter().any(|(c, _, _)| c.starts_with("encrypt ")));
        assert!(COMMANDS.iter().any(|(c, _, _)| c.starts_with("hash ")));
    }

    fn bots() -> Vec<String> {
        vec![
            "Friday".to_string(),
            "Frank".to_string(),
            "Main".to_string(),
        ]
    }

    fn tab(
        cycle: Option<&CompletionCycle>,
        input: &str,
    ) -> Option<(String, usize, CompletionCycle)> {
        next_completion(cycle, input, input.len(), input.len(), &bots())
    }

    #[test]
    fn completion_common_prefix_then_cycle() {
        // First Tab: common prefix of Friday/Frank.
        let (first, caret, cycle) = tab(None, "status F").unwrap();
        assert_eq!(first, "status Fr");
        assert_eq!(caret, first.len());
        // Further Tabs cycle the candidates, then wrap.
        let (second, _, cycle) = tab(Some(&cycle), &first).unwrap();
        assert_eq!(second, "status Friday");
        let (third, _, cycle) = tab(Some(&cycle), &second).unwrap();
        assert_eq!(third, "status Frank");
        let (fourth, _, _) = tab(Some(&cycle), &third).unwrap();
        assert_eq!(fourth, "status Friday");
    }

    #[test]
    fn completion_empty_fragment_after_space_and_comma() {
        // After a space: common prefix is empty, cycling starts
        // at the first candidate.
        let (first, _, cycle) = tab(None, "status ").unwrap();
        assert_eq!(first, "status ");
        let (second, _, cycle) = tab(Some(&cycle), &first).unwrap();
        assert_eq!(second, "status Friday");
        let (third, _, _) = tab(Some(&cycle), &second).unwrap();
        assert_eq!(third, "status Frank");
        // After a comma inside the bot list.
        let (first, _, cycle) = tab(None, "status Main,").unwrap();
        assert_eq!(first, "status Main,");
        let (second, _, _) = tab(Some(&cycle), &first).unwrap();
        assert_eq!(second, "status Main,Friday");
        // Partial fragment after a comma.
        let (only, _, _) = tab(None, "status Main,Fr").unwrap();
        assert_eq!(only, "status Main,Fr");
    }

    #[test]
    fn completion_preserves_bang_and_caret() {
        let (first, _, cycle) = tab(None, "!st").unwrap();
        assert_eq!(first, "!st");
        let (second, _, _) = tab(Some(&cycle), &first).unwrap();
        assert!(second.starts_with('!'), "{second}");
        assert_ne!(second, "!st");
        let (first, _, _) = tab(None, "!status F").unwrap();
        assert_eq!(first, "!status Fr");
        // Caret mid-line: suffix after the token is preserved
        // and the caret lands after the insertion.
        let input = "transfer F Main";
        let caret = "transfer F".len();
        let (next, new_caret, _) = next_completion(None, input, caret, caret, &bots()).unwrap();
        assert_eq!(next, "transfer Fr Main");
        assert_eq!(new_caret, "transfer Fr".len());
        // Selected placeholder completes as an empty fragment.
        let input = "status <Bots>";
        let start = "status ".len();
        let (next, _, cycle) = next_completion(None, input, start, input.len(), &bots()).unwrap();
        assert_eq!(next, "status ");
        let (next, _, _) = tab(Some(&cycle), &next).unwrap();
        assert_eq!(next, "status Friday");
    }

    #[test]
    fn completion_never_beyond_template_params() {
        assert!(tab(None, "status Friday ").is_none());
        assert!(tab(None, "version x").is_none());
        assert!(tab(None, "help status extra").is_none());
        assert!(tab(None, "encrypt AES secret ").is_none());
        assert!(tab(None, "nosuchcommand ").is_none());
        // The last real parameter still completes.
        assert!(tab(None, "transfer Friday M").is_some());
    }

    #[test]
    fn completion_encrypt_hash_methods() {
        let (next, _, _) = tab(None, "encrypt A").unwrap();
        assert_eq!(next, "encrypt AES");
        let (next, _, _) = tab(None, "hash S").unwrap();
        assert_eq!(next, "hash SCrypt");
        // P matches PlainText + ProtectedData… / Pbkdf2: common
        // prefix first, then cycle only that command's methods.
        let (first, _, cycle) = tab(None, "encrypt P").unwrap();
        assert_eq!(first, "encrypt P");
        let (second, _, cycle) = tab(Some(&cycle), &first).unwrap();
        assert_eq!(second, "encrypt PlainText");
        let (third, _, _) = tab(Some(&cycle), &second).unwrap();
        assert_eq!(third, "encrypt ProtectedDataForCurrentUser");
        let (first, _, cycle) = tab(None, "hash ").unwrap();
        assert_eq!(first, "hash ");
        let (second, _, _) = tab(Some(&cycle), &first).unwrap();
        assert_eq!(second, "hash PlainText");
    }

    #[test]
    fn shift_tab_passes_through() {
        assert!(tab_completes(false, false, false, false));
        assert!(!tab_completes(true, false, false, false));
        assert!(!tab_completes(false, true, false, false));
    }

    #[test]
    fn clear_keeps_in_flight_and_discards_sensitive_response() {
        let line = |id: u64, command: bool, text: &str| TermLine {
            id,
            command,
            time: String::new(),
            text: text.to_string(),
        };
        let lines = vec![
            line(1, true, "status Friday"),
            line(2, false, "online"),
            line(3, true, "encrypt ••••••"),
            line(4, false, "…"),
        ];
        // No in-flight command: everything goes.
        assert!(clear_terminal_lines(&lines, None).is_empty());
        // In-flight: echo + placeholder survive.
        let flight = InFlight {
            echo_id: 3,
            response_id: 4,
            discard_on_clear: false,
            cleared: true,
        };
        let kept = clear_terminal_lines(&lines, Some(&flight));
        assert_eq!(
            kept.iter().map(|line| line.id).collect::<Vec<_>>(),
            vec![3, 4]
        );
        assert_eq!(kept[1].text, "…");
        // Sensitive: placeholder warns, response is discarded.
        let flight = InFlight {
            discard_on_clear: true,
            ..flight
        };
        let kept = clear_terminal_lines(&lines, Some(&flight));
        assert!(kept[1].text.contains("discarded"), "{}", kept[1].text);
        assert_eq!(
            response_after_clear(true, true, "secret".to_string()),
            DISCARDED_NOTICE
        );
        assert_eq!(
            response_after_clear(true, false, "secret".to_string()),
            "secret"
        );
        assert_eq!(
            response_after_clear(false, true, "online".to_string()),
            "online"
        );
        assert!(discards_on_clear("encrypt"));
        assert!(discards_on_clear("hash"));
        assert!(discards_on_clear("input"));
        assert!(!discards_on_clear("status"));
    }

    #[test]
    fn utf16_offsets_non_bmp() {
        let text = "a\u{1F600}b";
        assert_eq!(utf16_len(text), 4);
        assert_eq!(utf16_offset_to_byte(text, 3), 5);
        assert_eq!(&text[utf16_offset_to_byte(text, 3)..], "b");
    }
}

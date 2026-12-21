//! Commands page: terminal (history, tab completion, sensitive
//! command masking) over a searchable grid of every command
//! XRFarm understands. The command list is the factual
//! name/access/description table from the previous panel; the UI
//! commands (commands/help/clear/clearhistory) are handled
//! client-side exactly as there.

use crate::api;
use crate::state::{storage_remove, use_app};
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
    ("encrypt <Method> <Text>", "Owner", "Encrypts text with a PasswordFormat method (PlainText, AES, ProtectedDataForCurrentUser, EnvironmentVariable or File), for a bot config's SteamPassword. See also the Password Encrypt page."),
    ("hash <Method> <Text>", "Owner", "Hashes text with an IPCPasswordFormat method (PlainText, SCrypt or Pbkdf2), for the global config's IPCPassword. See also the IPC Hash page."),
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

#[derive(Debug, Clone, PartialEq)]
struct TermLine {
    id: u64,
    command: bool,
    time: String,
    text: String,
}

#[component]
pub fn CommandsPage() -> impl IntoView {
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
    let busy_count = RwSignal::new(0usize);
    let queue: std::rc::Rc<std::cell::RefCell<std::collections::VecDeque<String>>> =
        std::rc::Rc::new(std::cell::RefCell::new(std::collections::VecDeque::new()));
    let queue_running = std::rc::Rc::new(std::cell::Cell::new(false));
    let last_tab_ms = StoredValue::new(0.0f64);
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
                push_line(true, mask_command(&command));
                let response_id = push_line(false, "…".to_string());
                let finish = move |text: String| {
                    let _ = lines.try_update(|list| {
                        if let Some(line) = list.iter_mut().find(|line| line.id == response_id) {
                            line.text = text.trim().to_string();
                            line.time = now_time();
                        }
                    });
                };

                let mut parts = command.split_whitespace();
                let name = parts
                    .next()
                    .unwrap_or_default()
                    .trim_start_matches('!')
                    .to_lowercase();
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
            execute(command);
        }
    });
    let submit_click = submit.clone();
    let submit_key = submit.clone();

    // Tab completion: command names first, then parameter values
    // (bot names/groups, help topics, modes, input types, privacy
    // settings) based on the command template.
    let autocomplete = move || {
        let current = input.get_untracked();
        let trimmed = current.trim_start().to_string();
        if trimmed.is_empty() {
            // Double-tab on an empty line lists the commands.
            let now = js_sys::Date::now();
            if now - last_tab_ms.get_value() <= 500.0 {
                input.set("commands".to_string());
            }
            last_tab_ms.set_value(now);
            return;
        }
        // Alias expansion, as in the previous terminal.
        match trimmed.as_str() {
            "oa" => return input.set("owns XRF".to_string()),
            "sa" => return input.set("status XRF".to_string()),
            "r" => return input.set("redeem".to_string()),
            "r^" => return input.set("redeem^".to_string()),
            _ => {}
        }
        let tokens: Vec<&str> = trimmed.split(' ').collect();
        if tokens.len() == 1 {
            let prefix = tokens[0].to_lowercase();
            if let Some(found) = all_names()
                .into_iter()
                .find(|name| name.to_lowercase().starts_with(&prefix))
            {
                input.set(found.to_string());
            }
            return;
        }
        let name = tokens[0].to_lowercase();
        let Some(template) = template_for(&name) else {
            return;
        };
        let params: Vec<&str> = template.split_whitespace().skip(1).collect();
        if params.is_empty() {
            return;
        }
        let param_index = (tokens.len() - 2).min(params.len() - 1);
        let param = params[param_index].to_lowercase();
        let last = tokens[tokens.len() - 1];
        let (head, fragment) = match last.rfind(',') {
            Some(pos) => (&last[..=pos], &last[pos + 1..]),
            None => ("", last),
        };
        if fragment.is_empty() {
            return;
        }
        let candidates: Vec<String> = match param.as_str() {
            "<bots>" | "[<bots>]" | "<destinationbot>" => app
                .bots
                .with_untracked(|bots| bots.iter().map(|bot| bot.name.clone()).collect::<Vec<_>>())
                .into_iter()
                .chain(
                    ["XRF", "@ALL", "@FARMING", "@IDLE", "@OFFLINE", "@ONLINE"]
                        .into_iter()
                        .map(str::to_string),
                )
                .collect(),
            "<command>" => all_names().into_iter().map(str::to_string).collect(),
            "<modes>" => ["FD", "FF", "FKMD", "SD", "SF", "SI", "SKMG", "V"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            "<type>" => [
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
            "<settings>" => ["Private", "FriendsOnly", "Public"]
                .into_iter()
                .map(str::to_string)
                .collect(),
            _ => return,
        };
        let fragment_lower = fragment.to_lowercase();
        if let Some(found) = candidates
            .into_iter()
            .find(|candidate| candidate.to_lowercase().starts_with(&fragment_lower))
        {
            let mut next: Vec<String> = tokens[..tokens.len() - 1]
                .iter()
                .map(|t| t.to_string())
                .collect();
            next.push(format!("{head}{found}"));
            input.set(next.join(" "));
        }
    };

    let history_move = move |delta: i32| {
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
                query.is_empty()
                    || command.to_lowercase().contains(&query)
                    || access.to_lowercase().contains(&query)
                    || description.to_lowercase().contains(&query)
            })
            .map(|(index, _)| index)
            .collect::<Vec<_>>()
    });

    view! {
        <div class="content">
            <main class="main-container">
                <div class="page">
                    <h1 class="page__title">"Console"</h1>
                    <p class="page__subtitle">
                        "Run XRFarm commands. Tab completes, ↑/↓ walk the history, \
                         Ctrl+L clears. Click a command below to fill it in."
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
                            <input node_ref=input_ref type="text" spellcheck="false"
                                enterkeyhint="enter" aria-label="Console"
                                autocomplete="off"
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
                                            ev.prevent_default();
                                            autocomplete();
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
                                            lines.set(Vec::new());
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
                        </div>
                    </div>

                    <div style="display:flex;flex-wrap:wrap;gap:.6rem;align-items:center;margin-top:1.4rem">
                        <h2 style="font-size:1.15rem;margin:0">"Commands"</h2>
                        <span style="color:var(--color-text-secondary);font-size:.9em">
                            {move || format!("{} of {}", filtered.get().len(), COMMANDS.len())}
                        </span>
                        <input class="search" type="search" placeholder="Search commands…"
                            aria-label="Search commands" style="margin-left:auto"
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
                    </div>
                    <div class="commands-list">
                        <For each=move || filtered.get() key=|index| *index
                            children=move |index| {
                                let (command, access, description) = COMMANDS[index];
                                view! {
                                    <button type="button" class="command-card"
                                        on:click=move |_| fill_input(command)>
                                        <div style="display:flex;justify-content:space-between;gap:.6em;align-items:baseline">
                                            <span class="command-card__name">{command}</span>
                                            <span class="command-card__access">{access}</span>
                                        </div>
                                        <p class="command-card__desc">{description}</p>
                                    </button>
                                }
                            }/>
                    </div>
                    {move || filtered.get().is_empty().then(|| view! {
                        <p class="empty-note">"No command matches your search."</p>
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

    #[test]
    fn utf16_offsets_non_bmp() {
        let text = "a\u{1F600}b";
        assert_eq!(utf16_len(text), 4);
        assert_eq!(utf16_offset_to_byte(text, 3), 5);
        assert_eq!(&text[utf16_offset_to_byte(text, 3)..], "b");
    }
}

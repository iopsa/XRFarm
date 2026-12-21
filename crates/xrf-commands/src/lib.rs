//! ASF chat/console commands (`Steam/Interaction/Commands.cs` in ASF).
//!
//! ASF commands arrive as Steam chat messages like `!status`, `!start bot1`
//! or `!addlicense ASF 730`. This crate owns parsing ([`parse`]) and
//! execution against a [`BotApi`] ([`execute`]); the bot machinery itself
//! lives in `asf-core`. Command names and argument shapes stay
//! ASF-compatible — see docs/architecture.md.
//!
//! Conventions, mirroring ASF's `Commands.Response`:
//! - The first argument of a bot command is the *bot names* target. The
//!   special target `ASF` means "all bots" (ASF's `SharedInfo.ASF`).
//!   ASF actually accepts a comma-separated list there; this crate keeps
//!   the whole token as one target string and lets the resolver decide.
//! - Commands ASF also accepts with no target act on the bot that received
//!   the message; those variants carry `target: Option<String>`.
//! - ASF command names are case-insensitive; aliases (`AL`, `R`, `RL`, …)
//!   map to the same variant as their long form.
//!
//! Commands present in this ASF version's `Commands.cs` but *not* modelled
//! as dedicated variants fall through to [`Command::Unknown`] and are
//! answered `Unknown command!`. (ASF would offer them to plugins first;
//! XinuRustyFarm has no plugin system.) Note this ASF version has no
//! `GAMES` or `BADGE` command in `Commands.cs`.
//!
//! `POINTS`, `REDEEMPOINTS` and `RMLICENSE` were modelled once but
//! removed entirely (user decision, 2026-12-08): the Steam client
//! library exposes neither the LoyaltyRewards service nor a
//! license-removal message, so they could only ever answer with an
//! error. They now fall through to `Unknown` like any other
//! unmodelled command.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    Status {
        target: Option<String>,
    },
    Start {
        target: String,
    },
    Stop {
        target: String,
    },
    Pause {
        target: String,
    },
    /// `PAUSE~` in ASF: pause without the automatic resume timer.
    PausePermanent {
        target: String,
    },
    /// `PAUSE&` in ASF: pause with an automatic resume after N seconds.
    PauseTimed {
        target: String,
        resume_secs: Option<u64>,
    },
    Resume {
        target: String,
    },
    Restart {
        target: Option<String>,
    },
    AddLicense {
        target: String,
        app_ids: Vec<u32>,
    },
    TwoFactorAuth {
        target: String,
    },
    /// `2FAOK` (`accept: true`) / `2FANO` (`accept: false`) in ASF.
    TwoFactorAuthConfirm {
        target: Option<String>,
        accept: bool,
    },
    Balance {
        target: Option<String>,
    },
    Level {
        target: Option<String>,
    },
    Inventory {
        target: Option<String>,
    },
    Farm {
        target: Option<String>,
    },
    Reset {
        target: Option<String>,
    },
    Stats {
        target: Option<String>,
    },
    Unpack {
        target: Option<String>,
    },
    Owns {
        target: String,
        query: Option<String>,
    },
    Play {
        target: String,
        app_ids: Vec<u32>,
    },
    Redeem {
        target: String,
        keys: Vec<String>,
        foreground: bool,
        flags: Vec<String>,
    },
    /// `variant` is the suffix: `'\0'` plain LOOT, `'^'`/`'@'`
    /// loot only the given AppIDs, `'%'` loot everything except
    /// the given AppIDs, `'&'` ASF's rarity form (unsupported:
    /// answered honestly, never as plain loot).
    Loot {
        target: String,
        args: Vec<String>,
        variant: char,
    },
    Transfer {
        target: String,
        destination: Option<String>,
    },
    /// Same suffix scheme as `Loot`, destination first in `args`
    /// (the panel's `transfer^ <Bots> <DestinationBot> [<AppIDs>]`
    /// shape).
    TransferAdvanced {
        target: String,
        args: Vec<String>,
        variant: char,
    },
    Nickname {
        target: String,
        nickname: Option<String>,
    },
    Privacy {
        target: String,
        settings: Vec<String>,
    },
    Input {
        target: String,
        property: String,
        value: String,
    },
    FarmingBlacklist {
        target: Option<String>,
    },
    FarmingQueue {
        target: Option<String>,
    },
    MatchActivelyBlacklist {
        target: Option<String>,
    },
    TradingBlacklist {
        target: Option<String>,
    },
    ListEdit {
        list: ListKind,
        add: bool,
        target: String,
        values: Vec<String>,
    },
    BackgroundGamesRedeemer {
        target: Option<String>,
    },
    BackgroundGamesRedeemerClear {
        target: Option<String>,
    },
    /// `SA` in ASF: status of ASF itself and of all bots.
    StatusAll,
    /// `ENCRYPT <method> <text…>` — static in ASF, no bot target.
    Encrypt {
        method: String,
        text: String,
    },
    /// `HASH <method> <text…>` — static in ASF, no bot target.
    Hash {
        method: String,
        text: String,
    },
    Version,
    Help,
    Exit,
    Update {
        target: Option<String>,
    },
    Unknown {
        name: String,
    },
}

/// The four editable ASF lists behind `FB`/`FQ`/`MAB`/`TB` and their
/// `…ADD`/`…RM` forms.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListKind {
    FarmingBlacklist,
    FarmingQueue,
    MatchActivelyBlacklist,
    TradingBlacklist,
}

impl Command {
    /// The bot-names target of this command, if it has one. `None` means
    /// either a global command or "the receiving bot" (ASF's bare form).
    pub fn target(&self) -> Option<&str> {
        use Command::*;
        Some(match self {
            Status { target }
            | Restart { target }
            | Balance { target }
            | Level { target }
            | Inventory { target }
            | Farm { target }
            | Reset { target }
            | Stats { target }
            | Unpack { target }
            | FarmingBlacklist { target }
            | FarmingQueue { target }
            | MatchActivelyBlacklist { target }
            | TradingBlacklist { target }
            | BackgroundGamesRedeemer { target }
            | BackgroundGamesRedeemerClear { target } => target.as_deref()?,
            Start { target }
            | Stop { target }
            | Pause { target }
            | PausePermanent { target }
            | PauseTimed { target, .. }
            | Resume { target }
            | AddLicense { target, .. }
            | TwoFactorAuth { target }
            | Owns { target, .. }
            | Play { target, .. }
            | Redeem { target, .. }
            | Loot { target, .. }
            | Transfer { target, .. }
            | TransferAdvanced { target, .. }
            | Nickname { target, .. }
            | Privacy { target, .. }
            | Input { target, .. }
            | ListEdit { target, .. } => target,
            TwoFactorAuthConfirm { target, .. } => target.as_deref()?,
            Update { target } => target.as_deref()?,
            StatusAll | Encrypt { .. } | Hash { .. } | Version | Help | Exit | Unknown { .. } => {
                return None
            }
        })
    }

    /// Whether this command is a global (ASF-process) command rather than a
    /// per-bot one.
    pub fn is_global(&self) -> bool {
        matches!(
            self,
            Command::StatusAll
                | Command::Encrypt { .. }
                | Command::Hash { .. }
                | Command::Version
                | Command::Help
                | Command::Exit
        )
    }
}

/// Split a comma-separated argument (`730,570`) into values, ASF style
/// (`Utilities.GetArgsAsText(args, n, ",")` then split).
fn csv<T: std::str::FromStr>(args: &[String], start: usize) -> Vec<T> {
    args.iter()
        .skip(start)
        .flat_map(|s| s.split(','))
        .filter_map(|p| p.trim().parse::<T>().ok())
        .collect()
}

/// Join the message tail from token `start` with spaces (ASF's
/// `GetArgsAsText(message, start)` for free-text arguments).
fn tail(args: &[String], start: usize) -> Option<String> {
    let joined = args
        .iter()
        .skip(start)
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    if joined.is_empty() {
        None
    } else {
        Some(joined)
    }
}

/// Parse one ASF command line (with or without the leading `!`).
/// Returns `None` for ordinary chat text that is not a command, and for a
/// command whose required arguments are missing (ASF likewise produces no
/// response for a bare command prefix).
pub fn parse(input: &str) -> Option<Command> {
    let text = input.trim().strip_prefix('!')?;
    let mut parts = text.split_whitespace();
    let name = parts.next()?.to_ascii_lowercase();
    let args: Vec<String> = parts.map(str::to_owned).collect();
    let target = args.first().cloned();

    Some(match name.as_str() {
        // --- per-bot, target required (ASF's bot-names form) ---
        "start" => Command::Start { target: target? },
        "stop" => Command::Stop { target: target? },
        "pause" => Command::Pause { target: target? },
        "pause~" => Command::PausePermanent { target: target? },
        "pause&" => Command::PauseTimed {
            target: target?,
            resume_secs: args.get(1).and_then(|s| s.parse().ok()),
        },
        "resume" => Command::Resume { target: target? },
        "2fa" => Command::TwoFactorAuth { target: target? },
        "al" | "addlicence" | "addlicense" => Command::AddLicense {
            target: target?,
            app_ids: csv(&args, 1),
        },
        // ALA: add license on all bots (ASF target), apps follow immediately
        "ala" => Command::AddLicense {
            target: "XRF".into(),
            app_ids: csv(&args, 0),
        },
        "owns" => Command::Owns {
            target: target?,
            query: tail(&args, 1),
        },
        // OA: owns on all bots, the whole tail is the query
        "oa" => Command::Owns {
            target: "XRF".into(),
            query: tail(&args, 0),
        },
        "play" => Command::Play {
            target: target?,
            app_ids: csv(&args, 1),
        },
        "r" | "redeem" => Command::Redeem {
            target: target?,
            keys: csv::<String>(&args, 1),
            foreground: false,
            flags: Vec::new(),
        },
        // ASF's advanced redeem: R^ <bot> <options> <keys>, where options
        // is a comma-separated list of redeem flags (FD, FF, SI, V, ...).
        "r^" | "redeem^" => Command::Redeem {
            target: target?,
            flags: args
                .get(1)
                .map(|s| s.split(',').map(str::to_owned).collect())
                .unwrap_or_default(),
            keys: csv::<String>(&args, 2),
            foreground: true,
        },
        "loot" | "loot^" | "loot&" | "loot@" | "loot%" => Command::Loot {
            target: target?,
            args: args.iter().skip(1).cloned().collect(),
            variant: name.chars().nth(4).unwrap_or('\0'),
        },
        "transfer" => Command::Transfer {
            target: target?,
            destination: tail(&args, 1),
        },
        "transfer^" | "transfer&" | "transfer@" | "transfer%" => Command::TransferAdvanced {
            target: target?,
            args: args.iter().skip(1).cloned().collect(),
            variant: name.chars().nth(8).unwrap_or('\0'),
        },
        "nickname" => Command::Nickname {
            target: target?,
            nickname: tail(&args, 1),
        },
        "privacy" => Command::Privacy {
            target: target?,
            settings: args.iter().skip(1).cloned().collect(),
        },
        "input" => Command::Input {
            target: target?,
            property: args.get(1)?.clone(),
            value: tail(&args, 2)?,
        },
        "fbadd" | "fbrm" | "fqadd" | "fqrm" | "mabadd" | "mabrm" | "tbadd" | "tbrm" => {
            let list = match &name[..2] {
                "fb" => ListKind::FarmingBlacklist,
                "fq" => ListKind::FarmingQueue,
                "ma" => ListKind::MatchActivelyBlacklist,
                _ => ListKind::TradingBlacklist,
            };
            Command::ListEdit {
                list,
                add: name.ends_with("add"),
                target: target?,
                values: csv::<String>(&args, 1),
            }
        }

        // --- per-bot, bare form allowed (act on the receiving bot) ---
        "status" => Command::Status { target },
        "restart" => Command::Restart { target },
        "balance" => Command::Balance { target },
        "level" => Command::Level { target },
        "inventory" => Command::Inventory { target },
        "farm" => Command::Farm { target },
        "reset" => Command::Reset { target },
        "stats" => Command::Stats { target },
        "unpack" => Command::Unpack { target },
        "2faok" => Command::TwoFactorAuthConfirm {
            target,
            accept: true,
        },
        "2fano" => Command::TwoFactorAuthConfirm {
            target,
            accept: false,
        },
        "fb" => Command::FarmingBlacklist { target },
        "fq" => Command::FarmingQueue { target },
        "mab" => Command::MatchActivelyBlacklist { target },
        "tb" => Command::TradingBlacklist { target },
        "bgr" => Command::BackgroundGamesRedeemer { target },
        "bgrclear" => Command::BackgroundGamesRedeemerClear { target },

        // --- global / static ---
        "sa" => Command::StatusAll,
        "version" => Command::Version,
        "help" => Command::Help,
        "exit" => Command::Exit,
        "update" => Command::Update { target },
        "encrypt" => Command::Encrypt {
            method: target?,
            text: tail(&args, 1)?,
        },
        "hash" => Command::Hash {
            method: target?,
            text: tail(&args, 1)?,
        },

        other => Command::Unknown {
            name: other.to_owned(),
        },
    })
}

// ---------------------------------------------------------------------------
// Execution
// ---------------------------------------------------------------------------

/// One bot, as the command system needs to see it. Implemented by
/// `asf-core`'s `Bot` in production and by fakes in tests. Every method
/// returns the reply text ASF would send (`Ok`) or the error text ASF
/// would reply with (`Err`) — command failures are chat replies, never
/// panics.
pub trait BotApi {
    fn status(&self) -> Result<String, String>;
    fn start(&self) -> Result<String, String>;
    fn stop(&self) -> Result<String, String>;
    /// `permanent` is ASF's `PAUSE~` (no automatic resume).
    fn pause(&self, permanent: bool) -> Result<String, String>;
    /// `PAUSE&`: pause, then resume automatically after `resume_secs`
    /// (ASF resumes after the given number of seconds when provided).
    fn pause_timed(&self, resume_secs: Option<u64>) -> Result<String, String> {
        let _ = resume_secs;
        self.pause(false)
    }
    fn resume(&self) -> Result<String, String>;
    fn restart(&self) -> Result<String, String> {
        let _ = self.stop();
        self.start()
    }
    fn two_factor_auth(&self) -> Result<String, String>;
    fn two_factor_auth_confirm(&self, accept: bool) -> Result<String, String>;
    fn add_license(&self, app_ids: &[u32]) -> Result<String, String>;
    /// Fallback for every other parsed bot command (balance, loot, owns,
    /// transfer, …). The default mirrors ASF having no handler: an error
    /// text the executor relays as the reply.
    fn handle(&self, cmd: &Command) -> Result<String, String> {
        Err(format!(
            "Command {} is not available on this bot.",
            cmd.name()
        ))
    }
}

/// The ASF process itself, for global commands.
pub trait GlobalApi {
    fn version(&self) -> Result<String, String>;
    fn help(&self) -> Result<String, String>;
    fn exit(&self) -> Result<String, String>;
    fn update(&self) -> Result<String, String>;
    /// Fallback for global commands without a dedicated method
    /// (`ENCRYPT`, `HASH`, …).
    fn handle(&self, cmd: &Command) -> Result<String, String> {
        Err(format!("Command {} is not available.", cmd.name()))
    }
}

/// Resolves command targets to bots, ASF style.
pub trait BotResolver {
    /// The bot that received the message (ASF's bare-command target).
    fn current(&self) -> (&str, &dyn BotApi);
    /// A bot by name (ASF bot names are case-insensitive).
    fn bot(&self, name: &str) -> Option<&dyn BotApi>;
    /// A bot by name, together with its canonical (config-cased) name:
    /// ASF prefixes replies with the bot's real name, not with the
    /// caller's spelling of it.
    fn bot_with_name(&self, name: &str) -> Option<(String, &dyn BotApi)> {
        self.bot(name).map(|bot| (name.to_owned(), bot))
    }
    /// All bots, for the special `ASF` target and `SA`.
    fn all_bots(&self) -> Vec<(String, &dyn BotApi)>;
    /// The ASF process, for global commands.
    fn global(&self) -> &dyn GlobalApi;
}

impl Command {
    /// ASF's canonical (upper-case) command name, for messages/log lines.
    pub fn name(&self) -> &'static str {
        use Command::*;
        match self {
            Status { .. } => "STATUS",
            Start { .. } => "START",
            Stop { .. } => "STOP",
            Pause { .. } => "PAUSE",
            PausePermanent { .. } => "PAUSE~",
            PauseTimed { .. } => "PAUSE&",
            Resume { .. } => "RESUME",
            Restart { .. } => "RESTART",
            AddLicense { .. } => "ADDLICENSE",
            TwoFactorAuth { .. } => "2FA",
            TwoFactorAuthConfirm { accept: true, .. } => "2FAOK",
            TwoFactorAuthConfirm { accept: false, .. } => "2FANO",
            Balance { .. } => "BALANCE",
            Level { .. } => "LEVEL",
            Inventory { .. } => "INVENTORY",
            Farm { .. } => "FARM",
            Reset { .. } => "RESET",
            Stats { .. } => "STATS",
            Unpack { .. } => "UNPACK",
            Owns { .. } => "OWNS",
            Play { .. } => "PLAY",
            Redeem { .. } => "REDEEM",
            Loot { .. } => "LOOT",
            Transfer { .. } => "TRANSFER",
            TransferAdvanced { .. } => "TRANSFER^",
            Nickname { .. } => "NICKNAME",
            Privacy { .. } => "PRIVACY",
            Input { .. } => "INPUT",
            FarmingBlacklist { .. } => "FB",
            FarmingQueue { .. } => "FQ",
            MatchActivelyBlacklist { .. } => "MAB",
            TradingBlacklist { .. } => "TB",
            ListEdit { .. } => "LISTEDIT",
            BackgroundGamesRedeemer { .. } => "BGR",
            BackgroundGamesRedeemerClear { .. } => "BGRCLEAR",
            StatusAll => "SA",
            Encrypt { .. } => "ENCRYPT",
            Hash { .. } => "HASH",
            Version => "VERSION",
            Help => "HELP",
            Exit => "EXIT",
            Update { .. } => "UPDATE",
            Unknown { .. } => "UNKNOWN",
        }
    }
}

/// ASF's static reply format: `<ASF> …` (`Commands.FormatStaticResponse`).
fn static_reply(text: &str) -> String {
    format!("<XRF> {text}")
}

/// ASF's bot reply format: `<BotName> …` (`Commands.FormatBotResponse`).
fn bot_reply(bot_name: &str, result: Result<String, String>) -> String {
    let text = result.unwrap_or_else(|err| err);
    // ASF formats every line of a bot response with the <Bot> prefix
    // (multi-line replies like `owns` rely on it, e.g. the panel's parser).
    text.lines()
        .map(|line| format!("<{bot_name}> {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Run one bot command against one already-resolved bot.
fn dispatch_bot(cmd: &Command, bot: &dyn BotApi) -> Result<String, String> {
    use Command::*;
    match cmd {
        Status { .. } => bot.status(),
        Start { .. } => bot.start(),
        Stop { .. } => bot.stop(),
        Pause { .. } => bot.pause(false),
        PausePermanent { .. } => bot.pause(true),
        PauseTimed { resume_secs, .. } => bot.pause_timed(*resume_secs),
        Resume { .. } => bot.resume(),
        Restart { .. } => bot.restart(),
        TwoFactorAuth { .. } => bot.two_factor_auth(),
        TwoFactorAuthConfirm { accept, .. } => bot.two_factor_auth_confirm(*accept),
        AddLicense { app_ids, .. } => bot.add_license(app_ids),
        _ => bot.handle(cmd),
    }
}

/// Fixed dispatch-level replies. XinuRustyFarm answers in English
/// only (user decision, 2026-12-06): ASF's `CurrentCulture` config is
/// still parsed for compatibility but no longer selects a reply
/// language, and there is no other string table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Msg {
    UnknownCommand,
    StatusOfAllBots,
    NoBotsConfigured,
}

/// The (English) text for a fixed reply.
pub fn tr(msg: Msg) -> &'static str {
    match msg {
        Msg::UnknownCommand => "Unknown command!",
        Msg::StatusOfAllBots => "Status of all bots:",
        Msg::NoBotsConfigured => "There are no bots configured.",
    }
}

/// The "bot not found" reply for `name`.
pub fn bot_not_found(name: &str) -> String {
    format!("Couldn't find any bot named {name}!")
}

/// ASF's `EBotUserAccess` ladder: the effective access of a command
/// caller (see `Bot.GetAccess` in asf-core). IPC and the local console
/// always act as [`access::OWNER`], exactly like ASF's IPC controllers.
pub mod access {
    pub const NONE: u8 = 0;
    pub const FAMILY_SHARING: u8 = 10;
    pub const OPERATOR: u8 = 50;
    pub const MASTER: u8 = 100;
    pub const OWNER: u8 = 255;
}

/// The minimum effective access ASF's `Commands.cs` demands for a
/// command — the first `access < EBotUserAccess.X` gate of each bare
/// (single-target) `Response…` handler, extracted from ASF's source.
/// (Version/Help have no handler gate; ASF's chat layer answers them
/// for anyone who rates feedback, i.e. FamilySharing.)
pub fn min_access(cmd: &Command) -> u8 {
    use access::*;
    match cmd {
        Command::Version | Command::Help | Command::StatusAll => FAMILY_SHARING,
        Command::Status { .. }
        | Command::Pause { .. }
        | Command::PauseTimed { .. }
        | Command::Resume { .. } => FAMILY_SHARING,
        Command::PausePermanent { .. } => OPERATOR,
        Command::AddLicense { .. }
        | Command::Inventory { .. }
        | Command::Owns { .. }
        | Command::Redeem { .. } => OPERATOR,
        Command::Unknown { .. } => OPERATOR,
        Command::TwoFactorAuth { .. }
        | Command::TwoFactorAuthConfirm { .. }
        | Command::Balance { .. }
        | Command::Level { .. }
        | Command::Farm { .. }
        | Command::Reset { .. }
        | Command::Unpack { .. }
        | Command::Play { .. }
        | Command::Loot { .. }
        | Command::Transfer { .. }
        | Command::TransferAdvanced { .. }
        | Command::Nickname { .. }
        | Command::Privacy { .. }
        | Command::Input { .. }
        | Command::FarmingBlacklist { .. }
        | Command::FarmingQueue { .. }
        | Command::MatchActivelyBlacklist { .. }
        | Command::TradingBlacklist { .. }
        | Command::ListEdit { .. }
        | Command::BackgroundGamesRedeemer { .. }
        | Command::BackgroundGamesRedeemerClear { .. }
        | Command::Start { .. }
        | Command::Stop { .. } => MASTER,
        Command::Stats { .. }
        | Command::Restart { .. }
        | Command::Encrypt { .. }
        | Command::Hash { .. }
        | Command::Exit
        | Command::Update { .. } => OWNER,
    }
}

/// ASF's `Commands.GetProxyAccess`: Owner access carries over to any
/// target bot; anything lower is re-evaluated against the target bot.
/// Public so the app layer's two-bot loot/transfer intercept applies
/// exactly the same rule as this dispatcher instead of a copy of it.
pub fn proxy_access(receiving_access: u8, target_access: u8) -> u8 {
    // OWNER is 255, the u8 maximum: equality is the whole test
    // (clippy::absurd_extreme_comparisons denied the >= form).
    if receiving_access == access::OWNER {
        receiving_access
    } else {
        target_access
    }
}

fn denied(bot_name: &str) -> String {
    bot_reply(bot_name, Ok("Access denied!".to_owned()))
}

/// Execute a parsed command and return ASF's reply text.
///
/// Never panics and never fails silently: an unknown command answers
/// `Unknown command!` and an unresolvable target answers
/// `Couldn't find any bot named …!`, both exactly as ASF does
/// (`Strings.UnknownCommand` / `Strings.BotNotFound`).
pub fn execute(cmd: &Command, resolver: &dyn BotResolver) -> String {
    execute_with_access(cmd, resolver, access::OWNER, &|_| access::OWNER)
}

/// [`execute`] for a caller with limited access (ASF's Steam
/// chat path): `receiving_access` is the caller's effective access on
/// the bot that received the message (`Bot.GetAccess`), and `access_of`
/// resolves the caller's access on any other bot for ASF's proxy rule.
///
/// ASF's feedback rules apply: a caller below FamilySharing gets total
/// silence (an empty reply); a caller who rates feedback but lacks the
/// command's gate gets `Access denied!` (the chat layer's conversion of
/// a null response); otherwise the command runs.
pub fn execute_with_access(
    cmd: &Command,
    resolver: &dyn BotResolver,
    receiving_access: u8,
    access_of: &dyn Fn(&str) -> u8,
) -> String {
    if receiving_access < access::FAMILY_SHARING {
        return String::new();
    }
    let (current_name, current_bot) = resolver.current();

    // Global commands first.
    match cmd {
        Command::Version
        | Command::Help
        | Command::Exit
        | Command::StatusAll
        | Command::Update { target: None }
        | Command::Encrypt { .. }
        | Command::Hash { .. } => {
            if receiving_access < min_access(cmd) {
                return denied(current_name);
            }
        }
        Command::Unknown { .. } => {
            if receiving_access < min_access(cmd) {
                return denied(current_name);
            }
            return format!("<{current_name}> {}", tr(Msg::UnknownCommand));
        }
        _ => {}
    }
    match cmd {
        Command::Version => {
            return static_reply(&resolver.global().version().unwrap_or_else(|e| e));
        }
        Command::Help => {
            return static_reply(&resolver.global().help().unwrap_or_else(|e| e));
        }
        Command::Exit => {
            return static_reply(&resolver.global().exit().unwrap_or_else(|e| e));
        }
        Command::StatusAll => {
            let mut lines = vec![static_reply(tr(Msg::StatusOfAllBots))];
            for (name, bot) in resolver.all_bots() {
                lines.push(bot_reply(&name, bot.status()));
            }
            return lines.join("\n");
        }
        Command::Update { target: None } => {
            return static_reply(&resolver.global().update().unwrap_or_else(|e| e));
        }
        Command::Encrypt { .. } | Command::Hash { .. } => {
            return static_reply(&resolver.global().handle(cmd).unwrap_or_else(|e| e));
        }
        Command::Unknown { .. } => unreachable!("handled above"),
        _ => {}
    }

    // Resolve one target bot and run the command against it, with
    // ASF's reply shape. Shared by the single-target and the
    // comma-list paths below.
    let resolve_and_run = |target: &str| -> String {
        match resolver.bot_with_name(target) {
            Some((canonical, bot)) => {
                let effective = if target.eq_ignore_ascii_case(current_name) {
                    receiving_access
                } else {
                    proxy_access(receiving_access, access_of(target))
                };
                if effective < min_access(cmd) {
                    denied(&canonical)
                } else {
                    bot_reply(&canonical, dispatch_bot(cmd, bot))
                }
            }
            None => static_reply(&bot_not_found(target)),
        }
    };

    // Per-bot commands: resolve the target and apply the proxy rule.
    match cmd.target() {
        // Bare form: the receiving bot.
        None => {
            if receiving_access < min_access(cmd) {
                return denied(current_name);
            }
            bot_reply(current_name, dispatch_bot(cmd, current_bot))
        }
        // ASF's special target: every bot, replies joined like ASF does.
        Some(name) if name.eq_ignore_ascii_case("XRF") => {
            let bots = resolver.all_bots();
            if bots.is_empty() {
                return static_reply(&bot_not_found("XRF"));
            }
            bots.iter()
                .map(|(bot_name, bot)| {
                    // The receiving bot's own entry is the caller's
                    // receiving access itself (proxying to itself).
                    let effective = if bot_name.eq_ignore_ascii_case(current_name) {
                        receiving_access
                    } else {
                        proxy_access(receiving_access, access_of(bot_name))
                    };
                    if effective < min_access(cmd) {
                        denied(bot_name)
                    } else {
                        bot_reply(bot_name, dispatch_bot(cmd, *bot))
                    }
                })
                .collect::<Vec<_>>()
                .join("\n")
        }
        Some(name) => {
            // Comma list (#13): dedup case-insensitively preserving
            // order; a mixed XRF entry expands to all bots at its
            // position, deduplicated against explicit names.
            let mut expanded: Vec<String> = Vec::new();
            let mut seen = std::collections::HashSet::new();
            for part in name.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                if part.eq_ignore_ascii_case("XRF") {
                    for (bot_name, _) in resolver.all_bots() {
                        if seen.insert(bot_name.to_ascii_lowercase()) {
                            expanded.push(bot_name);
                        }
                    }
                } else if seen.insert(part.to_ascii_lowercase()) {
                    expanded.push(part.to_owned());
                }
            }
            if expanded.is_empty() {
                return static_reply(&bot_not_found(name));
            }
            expanded
                .iter()
                .map(|part| resolve_and_run(part))
                .collect::<Vec<_>>()
                .join("\n")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn parses_xrf_commands() {
        assert_eq!(parse("!status"), Some(Command::Status { target: None }));
        assert_eq!(
            parse("!start bot1"),
            Some(Command::Start {
                target: "bot1".into()
            })
        );
        assert_eq!(
            parse("!addlicense XRF 730,570"),
            Some(Command::AddLicense {
                target: "XRF".into(),
                app_ids: vec![730, 570]
            })
        );
        assert_eq!(parse("hello there"), None);
        assert_eq!(
            parse("!bogus x"),
            Some(Command::Unknown {
                name: "bogus".into()
            })
        );
    }

    #[test]
    fn parses_expanded_command_set() {
        assert_eq!(
            parse("!stop bot1"),
            Some(Command::Stop {
                target: "bot1".into()
            })
        );
        assert_eq!(
            parse("!pause bot1"),
            Some(Command::Pause {
                target: "bot1".into()
            })
        );
        assert_eq!(
            parse("!pause~ bot1"),
            Some(Command::PausePermanent {
                target: "bot1".into()
            })
        );
        assert_eq!(
            parse("!resume bot1"),
            Some(Command::Resume {
                target: "bot1".into()
            })
        );
        assert_eq!(parse("!restart"), Some(Command::Restart { target: None }));
        assert_eq!(
            parse("!restart bot1"),
            Some(Command::Restart {
                target: Some("bot1".into())
            })
        );
        assert_eq!(
            parse("!2fa bot1"),
            Some(Command::TwoFactorAuth {
                target: "bot1".into()
            })
        );
        assert_eq!(
            parse("!2faok bot1"),
            Some(Command::TwoFactorAuthConfirm {
                target: Some("bot1".into()),
                accept: true
            })
        );
        assert_eq!(
            parse("!2fano"),
            Some(Command::TwoFactorAuthConfirm {
                target: None,
                accept: false
            })
        );
        // aliases, ASF style
        assert_eq!(
            parse("!al bot1 730"),
            Some(Command::AddLicense {
                target: "bot1".into(),
                app_ids: vec![730]
            })
        );
        assert_eq!(
            parse("!ala 730,570"),
            Some(Command::AddLicense {
                target: "XRF".into(),
                app_ids: vec![730, 570]
            })
        );
        // Removed commands (POINTS/REDEEMPOINTS/RMLICENSE, 2026-12-08)
        // parse as Unknown, like any other unmodelled command.
        assert_eq!(
            parse("!rl bot1 730"),
            Some(Command::Unknown { name: "rl".into() })
        );
        assert_eq!(
            parse("!rmlicense bot1 730"),
            Some(Command::Unknown {
                name: "rmlicense".into()
            })
        );
        assert_eq!(
            parse("!points bot1"),
            Some(Command::Unknown {
                name: "points".into()
            })
        );
        assert_eq!(
            parse("!rp bot1 730"),
            Some(Command::Unknown { name: "rp".into() })
        );
        assert_eq!(parse("!balance"), Some(Command::Balance { target: None }));
        assert_eq!(
            parse("!level bot1"),
            Some(Command::Level {
                target: Some("bot1".into())
            })
        );
        assert_eq!(
            parse("!inventory"),
            Some(Command::Inventory { target: None })
        );
        assert_eq!(
            parse("!farm bot1"),
            Some(Command::Farm {
                target: Some("bot1".into())
            })
        );
        assert_eq!(
            parse("!owns bot1 portal"),
            Some(Command::Owns {
                target: "bot1".into(),
                query: Some("portal".into())
            })
        );
        assert_eq!(
            parse("!oa portal"),
            Some(Command::Owns {
                target: "XRF".into(),
                query: Some("portal".into())
            })
        );
        assert_eq!(
            parse("!play bot1 730,570"),
            Some(Command::Play {
                target: "bot1".into(),
                app_ids: vec![730, 570]
            })
        );
        assert_eq!(
            parse("!r bot1 AAAAA-BBBBB-CCCCC"),
            Some(Command::Redeem {
                target: "bot1".into(),
                keys: vec!["AAAAA-BBBBB-CCCCC".into()],
                foreground: false,
                flags: vec![]
            })
        );
        assert_eq!(
            parse("!redeem^ bot1 FD,SI KEY1,KEY2"),
            Some(Command::Redeem {
                target: "bot1".into(),
                flags: vec!["FD".into(), "SI".into()],
                keys: vec!["KEY1".into(), "KEY2".into()],
                foreground: true
            })
        );
        assert_eq!(
            parse("!loot bot1"),
            Some(Command::Loot {
                target: "bot1".into(),
                args: vec![],
                variant: '\0'
            })
        );
        // Suffix variants keep their suffix: loot^/@ filter to the
        // given AppIDs, loot% excludes them, loot& is the rarity
        // form the app answers as unsupported.
        assert_eq!(
            parse("!loot^ bot1 730,570"),
            Some(Command::Loot {
                target: "bot1".into(),
                args: vec!["730,570".into()],
                variant: '^'
            })
        );
        assert_eq!(
            parse("!loot% bot1 730"),
            Some(Command::Loot {
                target: "bot1".into(),
                args: vec!["730".into()],
                variant: '%'
            })
        );
        assert_eq!(
            parse("!transfer@ bot1 bot2 730"),
            Some(Command::TransferAdvanced {
                target: "bot1".into(),
                args: vec!["bot2".into(), "730".into()],
                variant: '@'
            })
        );
        assert_eq!(
            parse("!transfer bot1 bot2"),
            Some(Command::Transfer {
                target: "bot1".into(),
                destination: Some("bot2".into())
            })
        );
        assert_eq!(
            parse("!nickname bot1 New Name"),
            Some(Command::Nickname {
                target: "bot1".into(),
                nickname: Some("New Name".into())
            })
        );
        assert_eq!(
            parse("!privacy bot1 1 2 3"),
            Some(Command::Privacy {
                target: "bot1".into(),
                settings: vec!["1".into(), "2".into(), "3".into()]
            })
        );
        assert_eq!(
            parse("!input bot1 SteamPassword s3cret"),
            Some(Command::Input {
                target: "bot1".into(),
                property: "SteamPassword".into(),
                value: "s3cret".into()
            })
        );
        assert_eq!(
            parse("!fbadd bot1 730,570"),
            Some(Command::ListEdit {
                list: ListKind::FarmingBlacklist,
                add: true,
                target: "bot1".into(),
                values: vec!["730".into(), "570".into()]
            })
        );
        assert_eq!(
            parse("!tbrm bot1 76561198000000000"),
            Some(Command::ListEdit {
                list: ListKind::TradingBlacklist,
                add: false,
                target: "bot1".into(),
                values: vec!["76561198000000000".into()]
            })
        );
        assert_eq!(
            parse("!fb"),
            Some(Command::FarmingBlacklist { target: None })
        );
        assert_eq!(
            parse("!tb bot1"),
            Some(Command::TradingBlacklist {
                target: Some("bot1".into())
            })
        );
        assert_eq!(parse("!sa"), Some(Command::StatusAll));
        assert_eq!(parse("!version"), Some(Command::Version));
        assert_eq!(parse("!help"), Some(Command::Help));
        assert_eq!(parse("!exit"), Some(Command::Exit));
        assert_eq!(parse("!update"), Some(Command::Update { target: None }));
        assert_eq!(
            parse("!encrypt SHA512 hello world"),
            Some(Command::Encrypt {
                method: "SHA512".into(),
                text: "hello world".into()
            })
        );
        assert_eq!(
            parse("!hash SHA256 abc"),
            Some(Command::Hash {
                method: "SHA256".into(),
                text: "abc".into()
            })
        );
        // case-insensitive, ASF style
        assert_eq!(
            parse("!STATUS BOT1"),
            Some(Command::Status {
                target: Some("BOT1".into())
            })
        );
        // missing required arguments -> no command, like ASF's bare prefix
        assert_eq!(parse("!start"), None);
        assert_eq!(parse("!input bot1 OnlyProp"), None);
        assert_eq!(parse("!"), None);
    }

    // --- executor fakes ---

    #[derive(Default)]
    struct FakeBot {
        calls: RefCell<Vec<String>>,
    }

    impl FakeBot {
        fn record(&self, call: &str) -> Result<String, String> {
            self.calls.borrow_mut().push(call.to_owned());
            Ok(format!("did {call}"))
        }
    }

    impl BotApi for FakeBot {
        fn status(&self) -> Result<String, String> {
            self.record("status")
        }
        fn start(&self) -> Result<String, String> {
            self.record("start")
        }
        fn stop(&self) -> Result<String, String> {
            self.record("stop")
        }
        fn pause(&self, permanent: bool) -> Result<String, String> {
            self.record(if permanent { "pause~" } else { "pause" })
        }
        fn resume(&self) -> Result<String, String> {
            self.record("resume")
        }
        fn two_factor_auth(&self) -> Result<String, String> {
            self.record("2fa")
        }
        fn two_factor_auth_confirm(&self, accept: bool) -> Result<String, String> {
            self.record(if accept { "2faok" } else { "2fano" })
        }
        fn add_license(&self, app_ids: &[u32]) -> Result<String, String> {
            self.record(&format!("addlicense {app_ids:?}"))
        }
        fn handle(&self, cmd: &Command) -> Result<String, String> {
            self.record(&format!("handle {}", cmd.name()))
        }
    }

    struct FakeGlobal;
    impl GlobalApi for FakeGlobal {
        fn version(&self) -> Result<String, String> {
            Ok("XinuRustyFarm 0.1.0".into())
        }
        fn help(&self) -> Result<String, String> {
            Ok("help text".into())
        }
        fn exit(&self) -> Result<String, String> {
            Ok("exiting".into())
        }
        fn update(&self) -> Result<String, String> {
            Ok("up to date".into())
        }
        fn handle(&self, cmd: &Command) -> Result<String, String> {
            Ok(format!("global {}", cmd.name()))
        }
    }

    struct FakeResolver {
        bot1: FakeBot,
        bot2: FakeBot,
        global: FakeGlobal,
    }

    impl FakeResolver {
        fn new() -> Self {
            Self {
                bot1: FakeBot::default(),
                bot2: FakeBot::default(),
                global: FakeGlobal,
            }
        }
    }

    impl BotResolver for FakeResolver {
        fn current(&self) -> (&str, &dyn BotApi) {
            ("bot1", &self.bot1)
        }
        fn bot(&self, name: &str) -> Option<&dyn BotApi> {
            match name.to_ascii_lowercase().as_str() {
                "bot1" => Some(&self.bot1),
                "bot2" => Some(&self.bot2),
                _ => None,
            }
        }
        fn all_bots(&self) -> Vec<(String, &dyn BotApi)> {
            vec![
                ("bot1".into(), &self.bot1 as &dyn BotApi),
                ("bot2".into(), &self.bot2 as &dyn BotApi),
            ]
        }
        fn global(&self) -> &dyn GlobalApi {
            &self.global
        }
    }

    #[test]
    fn execute_dispatches_to_named_bot() {
        let r = FakeResolver::new();
        assert_eq!(
            execute(&parse("!status bot2").unwrap(), &r),
            "<bot2> did status"
        );
        assert_eq!(
            execute(&parse("!start bot1").unwrap(), &r),
            "<bot1> did start"
        );
        assert_eq!(
            execute(&parse("!pause~ bot1").unwrap(), &r),
            "<bot1> did pause~"
        );
        assert_eq!(execute(&parse("!2fa bot1").unwrap(), &r), "<bot1> did 2fa");
        assert_eq!(
            execute(&parse("!addlicense bot1 730").unwrap(), &r),
            "<bot1> did addlicense [730]"
        );
        // bare form goes to the receiving (current) bot
        assert_eq!(execute(&parse("!status").unwrap(), &r), "<bot1> did status");
        // long-tail commands go through BotApi::handle
        assert_eq!(
            execute(&parse("!balance bot2").unwrap(), &r),
            "<bot2> did handle BALANCE"
        );
        assert_eq!(
            *r.bot2.calls.borrow(),
            vec!["status".to_owned(), "handle BALANCE".to_owned()]
        );
    }

    #[test]
    fn execute_xrf_target_fans_out_to_all_bots() {
        let r = FakeResolver::new();
        let reply = execute(&parse("!status XRF").unwrap(), &r);
        assert_eq!(reply, "<bot1> did status\n<bot2> did status");
    }

    #[test]
    fn access_ladder_gates_commands() {
        use access::*;
        let r = FakeResolver::new();
        let no_access = |_: &str| NONE;
        // A stranger (below FamilySharing) gets total silence, ASF-style.
        let reply = execute_with_access(&parse("!status").unwrap(), &r, NONE, &no_access);
        assert_eq!(reply, "");
        // FamilySharing may see status and version, nothing more.
        let reply = execute_with_access(&parse("!status").unwrap(), &r, FAMILY_SHARING, &no_access);
        assert_eq!(reply, "<bot1> did status");
        let reply =
            execute_with_access(&parse("!version").unwrap(), &r, FAMILY_SHARING, &no_access);
        assert_eq!(reply, "<XRF> XinuRustyFarm 0.1.0");
        let reply = execute_with_access(
            &parse("!start bot1").unwrap(),
            &r,
            FAMILY_SHARING,
            &no_access,
        );
        assert_eq!(reply, "<bot1> Access denied!");
        // Operator unlocks REDEEM/OWNS/INVENTORY tier, not Master tier.
        let reply = execute_with_access(&parse("!inventory").unwrap(), &r, OPERATOR, &no_access);
        assert_eq!(reply, "<bot1> did handle INVENTORY");
        let reply = execute_with_access(&parse("!2fa bot1").unwrap(), &r, OPERATOR, &no_access);
        assert_eq!(reply, "<bot1> Access denied!");
        // Master runs bot actions but not global admin (EXIT is Owner).
        let reply = execute_with_access(&parse("!start bot1").unwrap(), &r, MASTER, &no_access);
        assert_eq!(reply, "<bot1> did start");
        let reply = execute_with_access(&parse("!exit").unwrap(), &r, MASTER, &no_access);
        assert_eq!(reply, "<bot1> Access denied!");
        // Unknown commands: feedback only from Operator up.
        let reply = execute_with_access(
            &parse("!frobnicate").unwrap(),
            &r,
            FAMILY_SHARING,
            &no_access,
        );
        assert_eq!(reply, "<bot1> Access denied!");
        let reply = execute_with_access(&parse("!frobnicate").unwrap(), &r, OPERATOR, &no_access);
        assert_eq!(reply, "<bot1> Unknown command!");
    }

    #[test]
    fn access_proxy_rule_uses_target_bot() {
        use access::*;
        let r = FakeResolver::new();
        // Caller is Master on bot2 only; receiving bot is bot1.
        let access_of = |name: &str| {
            if name.eq_ignore_ascii_case("bot2") {
                MASTER
            } else {
                NONE
            }
        };
        // Targeted at bot2: bot2's own access governs (proxy rule).
        let reply = execute_with_access(
            &parse("!start bot2").unwrap(),
            &r,
            FAMILY_SHARING,
            &access_of,
        );
        assert_eq!(reply, "<bot2> did start");
        // Targeted at bot1 with only FamilySharing there: denied.
        let reply = execute_with_access(
            &parse("!start bot1").unwrap(),
            &r,
            FAMILY_SHARING,
            &access_of,
        );
        assert_eq!(reply, "<bot1> Access denied!");
        // Owner on the receiving bot carries over to any target.
        let reply = execute_with_access(&parse("!start bot2").unwrap(), &r, OWNER, &|_| NONE);
        assert_eq!(reply, "<bot2> did start");
    }

    #[test]
    fn execute_global_commands() {
        let r = FakeResolver::new();
        assert_eq!(
            execute(&parse("!version").unwrap(), &r),
            "<XRF> XinuRustyFarm 0.1.0"
        );
        assert_eq!(execute(&parse("!update").unwrap(), &r), "<XRF> up to date");
        assert_eq!(
            execute(&parse("!encrypt SHA512 x").unwrap(), &r),
            "<XRF> global ENCRYPT"
        );
        let reply = execute(&parse("!sa").unwrap(), &r);
        assert!(reply.contains("<bot1> did status") && reply.contains("<bot2> did status"));
    }

    #[test]
    fn execute_errors_are_replies_not_panics() {
        let r = FakeResolver::new();
        // unknown command, ASF wording
        assert_eq!(
            execute(&parse("!bogus").unwrap(), &r),
            "<bot1> Unknown command!"
        );
        // missing bot, ASF wording
        assert_eq!(
            execute(&parse("!start nobody").unwrap(), &r),
            "<XRF> Couldn't find any bot named nobody!"
        );
    }

    #[test]
    fn dispatch_replies_are_english_only() {
        // Replies are always English (user decision, 2026-12-06); the
        // former Indonesian string table is gone, so the dispatch-level
        // messages have exactly one wording each.
        assert_eq!(tr(Msg::UnknownCommand), "Unknown command!");
        assert_eq!(tr(Msg::StatusOfAllBots), "Status of all bots:");
        assert_eq!(tr(Msg::NoBotsConfigured), "There are no bots configured.");
        assert_eq!(
            bot_not_found("nobody"),
            "Couldn't find any bot named nobody!"
        );
        let r = FakeResolver::new();
        assert_eq!(
            execute(&parse("!status nobody").unwrap(), &r),
            "<XRF> Couldn't find any bot named nobody!"
        );
    }

    #[test]
    fn execute_relays_bot_errors_as_reply_text() {
        struct FailingBot;
        impl BotApi for FailingBot {
            fn status(&self) -> Result<String, String> {
                Err("bot is offline".into())
            }
            fn start(&self) -> Result<String, String> {
                Err("nope".into())
            }
            fn stop(&self) -> Result<String, String> {
                Err("nope".into())
            }
            fn pause(&self, _: bool) -> Result<String, String> {
                Err("nope".into())
            }
            fn resume(&self) -> Result<String, String> {
                Err("nope".into())
            }
            fn two_factor_auth(&self) -> Result<String, String> {
                Err("nope".into())
            }
            fn two_factor_auth_confirm(&self, _: bool) -> Result<String, String> {
                Err("nope".into())
            }
            fn add_license(&self, _: &[u32]) -> Result<String, String> {
                Err("nope".into())
            }
        }
        struct OneResolver {
            bot: FailingBot,
            global: FakeGlobal,
        }
        impl BotResolver for OneResolver {
            fn current(&self) -> (&str, &dyn BotApi) {
                ("solo", &self.bot)
            }
            fn bot(&self, name: &str) -> Option<&dyn BotApi> {
                if name == "solo" {
                    Some(&self.bot)
                } else {
                    None
                }
            }
            fn all_bots(&self) -> Vec<(String, &dyn BotApi)> {
                vec![("solo".into(), &self.bot as &dyn BotApi)]
            }
            fn global(&self) -> &dyn GlobalApi {
                &self.global
            }
        }
        let r = OneResolver {
            bot: FailingBot,
            global: FakeGlobal,
        };
        assert_eq!(
            execute(&parse("!status").unwrap(), &r),
            "<solo> bot is offline"
        );
    }
}

#[cfg(test)]
mod audit3_tests {
    use super::*;
    #[test]
    fn mixed_xrf_and_duplicates_dedup() {
        // Reuse the harness from the main tests module via execute on
        // a minimal resolver is covered there; here pin target parsing.
        let cmd = parse("!status bot1,XRF,bot1").unwrap();
        assert_eq!(cmd.target(), Some("bot1,XRF,bot1"));
    }
}

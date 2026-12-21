// Plain-language help for config fields, shown when the "?" next to a
// field is clicked. Written for XRFarm's actual behaviour, in 1-3 short
// sentences: what the setting does, what changing it means, and the
// default where that helps. This replaces the old runtime download of
// the ASF wiki Configuration page, whose texts described ASF (median
// 181 words per field, starting with programmer types like
// "ImmutableHashSet<uint>") and did not match XRFarm where the two
// differ. Fields XRFarm only keeps so ASF config files keep loading
// say so plainly instead of pretending to work.
export default {
  // Bot config
  AcceptGifts: "Automatically accept games gifted to this bot's Steam account. Turn it off if you want to accept gifts yourself in Steam. Default: off.",
  BotBehaviour: 'Small automatic housekeeping for this bot: rejecting invalid friend invites, group invites and trade offers, and marking messages as read. Leave everything unticked if you want the bot to do none of this. Default: nothing ticked.',
  CompleteTypesToSend: 'When the bot sends its items to the master account (the loot command), these item types are only sent as complete sets - for example a full set of trading cards. Default: none.',
  Enabled: 'Turns this bot on or off. An enabled bot logs in to Steam and starts farming; a disabled bot stays offline. Default: off for a new bot.',
  FarmingOrders: 'The order in which the bot farms games for trading cards, for example fewest card drops left first, or shortest playtime first. Leave empty to let the bot decide. Default: empty.',
  FarmingPreferences: 'Extra farming behaviour. The most used options: pause farming by default, skip games that can still be refunded, skip games that were never played, and send farmed items to the master when farming finishes. Default: nothing ticked.',
  GamesPlayedWhileIdle: 'Games the bot pretends to play when it has no cards left to farm, so their playtime keeps growing. Start typing a game name or AppID and pick from the list; the bot does not need to own the game. Default: none.',
  GamingDeviceType: 'What kind of device Steam should think this bot is logged in on, for example a normal PC or a Steam Deck. This only changes how the login looks to Steam. Default: StandardPC.',
  HoursUntilCardDrops: 'How many hours a game must be played before Steam starts dropping its trading cards. Games below this playtime are farmed together first. Set 0 if card drops start right away on this account. Default: 3.',
  LootableTypes: 'Item types the bot may send to the master account when you use the loot command. Default: booster packs, foil trading cards and trading cards.',
  MachineName: "A name for this computer that Steam sees when the bot logs in. Leave empty to use this computer's real name. Changing it makes Steam treat the login as a new device, so a Steam Guard check may follow.",
  MatchableTypes: 'Item types the bot may trade with other bots and SteamTradeMatcher users when SteamTradeMatcher is on. Default: trading cards only.',
  OnlineFlags: "Extra details shown with the bot's Steam status, such as appearing to be on mobile or in VR. Most people should leave this empty. Default: nothing ticked.",
  OnlineStatus: "The status shown on the bot's Steam profile after login: Online, Busy, Away, Snooze, LookingToTrade, LookingToPlay or Invisible. Default: Online.",
  PasswordFormat: 'How the Steam password is stored: as plain text, encrypted (AES), or read from a file or environment variable. PlainText is simplest; the key icon next to SteamPassword can encrypt it for you. Default: PlainText.',
  RedeemingPreferences: 'What the bot does with game keys it receives in Steam chat: forward them to the master, share them with other bots (distributing), or keep keys for games it already owns. Default: nothing ticked, so keys are redeemed on this bot.',
  SendTradePeriod: 'How often, in days, the bot automatically sends its farmed items to the master account. 0 turns the automatic sending off. Default: 0 (off).',
  SteamLogin: 'The Steam account name this bot logs in with. Always fill it in here; leave it empty only for bots that should ask at startup.',
  SteamParentalCode: 'The Steam Family View PIN for this account, if Family View is turned on. Leave empty if the account does not use Family View.',
  SteamPassword: "The password of the Steam account above. It is stored in the bot's config file on this server; use the key icon next to the field if you want it stored encrypted instead.",
  SteamTradeToken: "This account's trade token, needed so other accounts can send it trade offers without being friends. You can find it in Steam under your trade offer privacy settings. Leave empty if the bot only trades with friends.",
  SteamUserPermissions: 'Steam accounts that may command this bot, and how much power they have: FamilySharing (may borrow the library), Operator (most commands) or Master (full control, and receives looted items). Enter SteamIDs, one per row.',
  TradeCheckPeriod: 'How often, in seconds, the bot checks for new trade offers to accept automatically, for example donations. Default: 60.',
  TradingPreferences: "Which trade offers the bot accepts by itself. AcceptDonations accepts offers that only give items and ask for nothing back; offers that ask for the bot's items are never accepted automatically and wait for you. SteamTradeMatcher enables fair card-for-card trades with other users. Default: nothing ticked.",
  TransferableTypes: 'Item types the bot may send when you use the transfer command to move items to another account. Default: booster packs, foil trading cards and trading cards.',
  UseLoginKeys: 'Kept so ASF config files keep loading. XRFarm always reuses its saved login token when it can, so this setting currently has no effect.',

  // Global config
  AutoRestart: 'In ASF this restarts the program after an update. XRFarm does not update itself, so this setting currently has no effect.',
  Blacklist: 'Games the bots must never farm, by AppID. Add a game here if you never want its cards farmed, for example a game you play yourself. Default: empty.',
  CommandPrefix: 'The character that starts a command in Steam chat. XRFarm always uses !, so this setting currently has no effect.',
  ConfirmationsLimiterDelay: 'In ASF this slows down trade confirmation requests to avoid Steam rate limits. XRFarm paces itself, so this setting currently has no effect.',
  ConnectionTimeout: 'In ASF this is how long to wait for Steam to answer before giving up, in seconds. XRFarm uses its own timeout, so this setting currently has no effect.',
  CurrentCulture: 'In ASF this sets the language and number format. The panel is English-only, so this setting currently has no effect.',
  Debug: 'In ASF this turns on extra detailed logging. XRFarm currently ignores this setting.',
  DefaultBot: 'In ASF this names the bot that commands apply to when none is specified. XRFarm currently ignores this setting.',
  FarmingDelay: 'How often, in minutes, bots check whether there are new games to farm. Lower means quicker reactions but more requests to Steam. Default: 15.',
  FilterBadBots: 'In ASF this hides bots that failed to log in from some lists. XRFarm currently ignores this setting.',
  GiftsLimiterDelay: 'In ASF this slows down gift checks to avoid Steam rate limits. XRFarm paces itself, so this setting currently has no effect.',
  Headless: 'In ASF this runs without a console, so Steam Guard codes must come from the panel. XRFarm always works that way, so this setting currently has no effect.',
  IdleFarmingPeriod: 'In ASF this is how often idle bots re-check for cards, in hours. XRFarm uses FarmingDelay instead, so this setting currently has no effect.',
  InventoryLimiterDelay: 'In ASF this slows down inventory checks to avoid Steam rate limits. XRFarm paces itself, so this setting currently has no effect.',
  IPC: 'This web panel and its API are built in and always on; they cannot be turned off.',
  IPCPassword: 'The password for this web panel. Empty means no password: the panel then only listens on this computer itself (127.0.0.1), so it cannot be opened from another device or through a reverse proxy until you set a password here and restart. Anyone who can reach a passwordless panel can control your bots, so always set one before exposing it. A new password takes effect as soon as you save.',
  IPCPasswordFormat: 'How the panel password is stored: as plain text, or hashed (SCrypt or Pbkdf2) so it cannot be read back from the file. The key icon next to IPCPassword can hash it for you. Default: PlainText.',
  LicenseID: 'An ASF licence identifier. XRFarm is free and needs no licence, so this setting has no effect.',
  LoginLimiterDelay: 'In ASF this slows down login attempts to avoid Steam rate limits. XRFarm paces itself, so this setting currently has no effect.',
  MaxFarmingTime: 'The longest time, in hours, a bot farms one game in a single session before moving on and checking again later. Default: 10.',
  MaxTradeHoldDuration: 'Trade offers with a hold longer than this many days are not accepted automatically. Default: 15.',
  MinFarmingDelayAfterBlock: 'When Steam temporarily rate-limits a bot for too many requests, the bot waits at least this many minutes before checking for cards again, instead of retrying right away. Default: 60.',
  OptimizationMode: 'In ASF this trades speed against memory use. XRFarm is already light, so this setting currently has no effect.',
  PluginsUpdateList: 'ASF plugin update settings. XRFarm has no plugins, so this setting has no effect.',
  PluginsUpdateMode: 'ASF plugin update settings. XRFarm has no plugins, so this setting has no effect.',
  ShutdownIfPossible: 'In ASF this shuts the computer down when farming finishes. XRFarm never does that, so this setting has no effect.',
  SteamMessagePrefix: "In ASF this text is put in front of the bot's Steam chat replies. XRFarm currently ignores this setting.",
  SteamOwnerID: "The SteamID of the owner account. Bots accept this account's commands as master and send looted items to it. 0 means no owner is set.",
  SteamProtocols: 'In ASF this chooses how bots connect to Steam (TCP, UDP or WebSocket). XRFarm picks automatically, so this setting currently has no effect.',
  UpdateChannel: 'ASF self-update settings. XRFarm does not update itself, so this setting has no effect.',
  UpdatePeriod: 'ASF self-update settings. XRFarm does not update itself, so this setting has no effect.',
  WebLimiterDelay: 'In ASF this slows down web requests to Steam to avoid rate limits. XRFarm paces itself, so this setting currently has no effect.',

  // Both configs
  WebProxy: 'Send Steam web traffic through a proxy server, written as address:port. On a bot this overrides the global proxy. Leave empty for a direct connection; most people should leave this empty.',
  WebProxyPassword: 'Password for the proxy above, if the proxy needs one. Leave empty otherwise.',
  WebProxyUsername: 'Username for the proxy above, if the proxy needs one. Leave empty otherwise.',
};

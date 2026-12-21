import Vue from 'vue';

// "Modern cards" redesign (user choice 2026-12-12): fields are grouped
// by meaning into cards with a plain-English description, instead of
// the old ASF category names. Every field that was rendered before is
// still rendered; only the grouping and card titles changed. Fields
// not listed here land in the editor's "Other" card, exactly as
// before. Only fields the panel actually shows are listed (see
// hiddenFields in fetchConfigSchema.js): categories that held nothing
// but dead ASF-compat fields - performance, updates, plugins,
// advanced - are gone with them.
const asfCategories = [
  {
    name: 'Owner & access',
    description: 'Who commands the bots, and who may open this panel.',
    fields: ['SteamOwnerID', 'IPCPassword', 'IPCPasswordFormat'],
  },
  {
    name: 'Farming rhythm',
    description: 'How often bots look for card drops, and how patiently they retry.',
    fields: ['FarmingDelay', 'MaxFarmingTime', 'MinFarmingDelayAfterBlock'],
  },
  {
    name: 'Trading',
    description: 'Limits that apply to trade offers across the farm.',
    fields: ['MaxTradeHoldDuration'],
  },
  {
    name: 'Connection',
    description: 'Optional web proxy for Steam web requests.',
    fields: ['WebProxy', 'WebProxyUsername', 'WebProxyPassword'],
  },
  {
    name: 'Customization',
    description: 'Accounts the farm should keep at arm\u2019s length.',
    fields: ['Blacklist'],
  },
];

const botCategories = [
  {
    name: 'Account',
    description: 'How this bot signs in, and how friends see it.',
    fields: ['Name', 'SteamLogin', 'SteamPassword', 'PasswordFormat', 'Enabled', 'OnlineStatus', 'BotBehaviour'],
  },
  {
    name: 'Idle games',
    description: 'Played when no card drops remain. Any playable game may be added.',
    fields: ['GamesPlayedWhileIdle'],
  },
  {
    name: 'Farming',
    description: 'How this bot hunts trading-card drops.',
    fields: ['FarmingPreferences', 'FarmingOrders', 'HoursUntilCardDrops'],
  },
  {
    name: 'Trading',
    description: 'What may leave this inventory without asking you.',
    fields: ['SteamTradeToken', 'AcceptGifts', 'TradingPreferences', 'TradeCheckPeriod', 'SendTradePeriod', 'CompleteTypesToSend', 'LootableTypes', 'TransferableTypes', 'MatchableTypes'],
  },
  {
    name: 'Access & safety',
    description: 'Who may command this bot, and Family View.',
    fields: ['SteamUserPermissions', 'SteamParentalCode'],
  },
  {
    name: 'Connection',
    description: 'Optional web proxy for this bot\u2019s Steam web requests.',
    fields: ['WebProxy', 'WebProxyUsername', 'WebProxyPassword'],
  },
  {
    name: 'Customization',
    description: 'How the login looks to Steam, and leftover preferences.',
    fields: ['GamingDeviceType', 'MachineName', 'OnlineFlags', 'RedeemingPreferences'],
  },
];

const newBotCategories = [
  {
    name: 'Account',
    description: 'How this bot signs in to Steam.',
    fields: ['Name', 'SteamLogin', 'SteamPassword'],
  },
];

const uiCategories = [
  {
    name: Vue.i18n.translate('general'),
    description: 'Panel-wide behaviour and tooltips.',
    fields: [Vue.i18n.translate('default-page'), Vue.i18n.translate('notification-position'), Vue.i18n.translate('display-categories'), Vue.i18n.translate('tooltip-delay')],
  },
  {
    name: Vue.i18n.translate('bots'),
    description: 'How bot cards are labelled and ordered.',
    fields: [Vue.i18n.translate('bot-nicknames'), Vue.i18n.translate('bot-game-name'), Vue.i18n.translate('bot-order-numeric'), Vue.i18n.translate('bot-order-disabled')],
  },
  {
    name: Vue.i18n.translate('commands'),
    description: 'The console and its replies.',
    fields: [Vue.i18n.translate('timestamps')],
  },
  {
    name: Vue.i18n.translate('log'),
    description: 'What the log page shows.',
    fields: [Vue.i18n.translate('log-previous-amount'), Vue.i18n.translate('log-information'), Vue.i18n.translate('log-timestamp')],
  },
];

// Stable DOM id fragment for a card, shared by the editor (which
// renders the card) and the pill-tabs (which scroll to it).
function categorySlug(name) {
  return String(name).toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-+|-+$/g, '');
}

export {
  asfCategories,
  botCategories,
  newBotCategories,
  uiCategories,
  categorySlug,
};

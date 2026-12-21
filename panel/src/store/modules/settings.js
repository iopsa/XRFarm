import * as storage from '../../utils/storage';

// Every UI preference in one table: state key, localStorage
// key, mutation, default. Cross-tab sync (storage event) and
// the server snapshot (storage module, cross-session) both
// walk this list, so a preference cannot silently exist in
// one sync path but not the other.
export const SETTING_DEFS = [
  {
    key: 'defaultView', storageKey: 'settings:default-view', mutation: 'setDefaultView', defaultValue: 'bots',
  },
  {
    key: 'notificationPosition', storageKey: 'settings:notification-position', mutation: 'setNotificationPosition', defaultValue: 'rightBottom',
  },
  {
    key: 'nicknames', storageKey: 'settings:nicknames', mutation: 'setNicknames', defaultValue: false,
  },
  {
    key: 'gameName', storageKey: 'settings:game-name', mutation: 'setGameName', defaultValue: false,
  },
  {
    key: 'displayCategories', storageKey: 'settings:display-categories', mutation: 'setDisplayCategories', defaultValue: true,
  },
  {
    key: 'selectedBots', storageKey: 'settings:selected-bots', mutation: 'setSelectedBots', defaultValue: [],
  },
  {
    key: 'timestamps', storageKey: 'settings:timestamps', mutation: 'setTimestamps', defaultValue: false,
  },
  {
    key: 'tooltipDelay', storageKey: 'settings:tooltip-delay', mutation: 'setTooltipDelay', defaultValue: 0,
  },
  {
    key: 'orderDisabledBotsLast', storageKey: 'settings:orderDisabledBotsLast', mutation: 'setOrderDisabledBotsLast', defaultValue: false,
  },
  {
    key: 'previousAmount', storageKey: 'settings:previousAmount', mutation: 'setPreviousAmount', defaultValue: 50,
  },
  {
    key: 'logInformation', storageKey: 'settings:logInformation', mutation: 'setLogInformation', defaultValue: 13,
  },
  {
    key: 'logTimestamp', storageKey: 'settings:logTimestamp', mutation: 'setLogTimestamp', defaultValue: 'timeOnlyEu',
  },
  {
    key: 'orderBotsNumeric', storageKey: 'settings:orderBotsNumeric', mutation: 'setOrderBotsNumeric', defaultValue: false,
  },
];

export const SETTINGS_UPDATED_AT_KEY = 'settings:updated-at';

// A stored/server value is only trusted when its type matches
// the default's (arrays stay arrays of strings): a malformed
// or older-panel value must not poison the store.
export function isValidSettingValue(def, value) {
  if (Array.isArray(def.defaultValue)) {
    return Array.isArray(value) && value.every(item => typeof item === 'string');
  }
  return typeof value === typeof def.defaultValue
    && (typeof value !== 'number' || Number.isFinite(value));
}

export function readLocalSettings() {
  const settings = {};
  let hasExplicit = false;
  SETTING_DEFS.forEach(def => {
    const value = storage.get(def.storageKey);
    if (typeof value !== 'undefined' && isValidSettingValue(def, value)) {
      settings[def.key] = value;
      hasExplicit = true;
    }
  });
  return { settings, hasExplicit };
}

export const state = {
  defaultView: 'bots',
  notificationPosition: 'rightBottom',
  nicknames: false,
  gameName: false,
  displayCategories: true,
  selectedBots: [],
  timestamps: false,
  tooltipDelay: 0,
  orderDisabledBotsLast: false,
  previousAmount: 50,
  logInformation: 13,
  logTimestamp: 'timeOnlyEu',
  orderBotsNumeric: false,
};

export const mutations = {
  setDefaultView: (state, defaultView) => (state.defaultView = defaultView),
  setNotificationPosition: (state, notificationPosition) => (state.notificationPosition = notificationPosition),
  setNicknames: (state, nicknames) => (state.nicknames = nicknames),
  setGameName: (state, gameName) => (state.gameName = gameName),
  setDisplayCategories: (state, displayCategories) => (state.displayCategories = displayCategories),
  setSelectedBots: (state, selectedBots) => (state.selectedBots = selectedBots),
  setTimestamps: (state, timestamps) => (state.timestamps = timestamps),
  setTooltipDelay: (state, delay) => (state.tooltipDelay = delay),
  setOrderDisabledBotsLast: (state, orderDisabledBotsLast) => (state.orderDisabledBotsLast = orderDisabledBotsLast),
  setPreviousAmount: (state, previousAmount) => (state.previousAmount = previousAmount),
  setLogInformation: (state, logInformation) => (state.logInformation = logInformation),
  setLogTimestamp: (state, logTimestamp) => (state.logTimestamp = logTimestamp),
  setOrderBotsNumeric: (state, orderBotsNumeric) => (state.orderBotsNumeric = orderBotsNumeric),
};

let crossTabListenerInstalled = false;

function setSetting({ commit, dispatch }, def, value) {
  // Timestamp first: a storage event for the value in another
  // tab (or a server post from it) must already see the new
  // updated-at, not the previous one.
  storage.set(SETTINGS_UPDATED_AT_KEY, Date.now());
  storage.set(def.storageKey, value);
  commit(def.mutation, value);
  // Cross-session: fold into the server snapshot (debounced
  // in the storage module, so the UI-config save applying
  // every setting at once posts once).
  dispatch('storage/syncPreferences', null, { root: true });
}

export const actions = {
  init({ commit }) {
    SETTING_DEFS.forEach(def => {
      const value = storage.get(def.storageKey, def.defaultValue);
      commit(def.mutation, isValidSettingValue(def, value) ? value : def.defaultValue);
    });

    // Cross-tab: another tab's change applies here at once
    // instead of this tab keeping (and later re-saving over)
    // its stale copy. Installed once; init also runs when the
    // server snapshot lands new settings.
    if (!crossTabListenerInstalled && typeof window !== 'undefined') {
      crossTabListenerInstalled = true;
      window.addEventListener('storage', event => {
        if (!event.key || !event.key.startsWith('xrf-ui:')) return;
        const def = SETTING_DEFS.find(
          candidate => `xrf-ui:${candidate.storageKey}` === event.key,
        );
        if (!def) return;
        if (event.newValue === null) {
          commit(def.mutation, def.defaultValue);
          return;
        }
        try {
          const value = JSON.parse(event.newValue);
          if (isValidSettingValue(def, value)) commit(def.mutation, value);
        } catch (err) { /* ignore malformed values */ }
      });
    }
  },
  setDefaultView: (context, value) => setSetting(context, SETTING_DEFS[0], value),
  setNotificationPosition: (context, value) => setSetting(context, SETTING_DEFS[1], value),
  setNicknames: (context, value) => setSetting(context, SETTING_DEFS[2], value),
  setGameName: (context, value) => setSetting(context, SETTING_DEFS[3], value),
  setDisplayCategories: (context, value) => setSetting(context, SETTING_DEFS[4], value),
  setSelectedBots: (context, value) => setSetting(context, SETTING_DEFS[5], value),
  setTimestamps: (context, value) => setSetting(context, SETTING_DEFS[6], value),
  setTooltipDelay: (context, value) => setSetting(context, SETTING_DEFS[7], value),
  setOrderDisabledBotsLast: (context, value) => setSetting(context, SETTING_DEFS[8], value),
  setPreviousAmount: (context, value) => setSetting(context, SETTING_DEFS[9], value),
  setLogInformation: (context, value) => setSetting(context, SETTING_DEFS[10], value),
  setLogTimestamp: (context, value) => setSetting(context, SETTING_DEFS[11], value),
  setOrderBotsNumeric: (context, value) => setSetting(context, SETTING_DEFS[12], value),
};

export const getters = {
  defaultView: state => state.defaultView,
  notificationPosition: state => state.notificationPosition,
  nicknames: state => state.nicknames,
  gameName: state => state.gameName,
  displayCategories: state => state.displayCategories,
  selectedBots: state => state.selectedBots,
  timestamps: state => state.timestamps,
  tooltipDelay: state => state.tooltipDelay,
  orderDisabledBotsLast: state => state.orderDisabledBotsLast,
  previousAmount: state => state.previousAmount,
  logInformation: state => state.logInformation,
  logTimestamp: state => state.logTimestamp,
  orderBotsNumeric: state => state.orderBotsNumeric,
};

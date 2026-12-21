import * as http from '../../plugins/http';
import * as storage from '../../utils/storage';
import * as settingsModule from './settings';

// Dark mode and theme accent are server-stored UI preferences.
// Each choice is timestamped locally and on the server, and the
// newer timestamp wins per field (last-writer-wins across tabs
// and devices): a stale tab cannot overwrite a newer choice from
// another device, and the server value never overwrites a newer
// explicit local choice (e.g. toggled on the login page, where
// the post 401s) on the next load.
//
// The storage endpoint replaces the whole xrfui-settings value,
// so every post carries the merged snapshot of both preferences
// with their timestamps. Posting only { darkMode } used to wipe
// the stored accent, and posting only { accent } wiped dark mode.
export const state = {
  darkMode: false,
  darkModeAt: 0,
  // Theme accent (user-approved preview 2026-12-13): recolors every
  // glow/highlight effect. Default is the brand orange.
  accent: '#e86a2c',
  accentAt: 0,
};

// Last settings set read from the server. The endpoint
// replaces the whole value, so a post carrying only this
// browser's explicit subset would wipe settings only the
// server knew about; snapshots merge the known server set
// underneath the local explicit values.
let knownServerSettings = {};
let knownServerSettingsAt = 0;

function snapshot(state) {
  // The general UI settings ride in the same snapshot (they
  // used to be localStorage-only, so a new browser/session
  // lost every preference except dark mode/accent). Read at
  // post time so the snapshot always carries the newest set.
  const { settings } = settingsModule.readLocalSettings();
  const localSettingsAt = storage.get(settingsModule.SETTINGS_UPDATED_AT_KEY, 0) || 0;
  const localWins = localSettingsAt >= knownServerSettingsAt;
  return {
    darkMode: state.darkMode,
    darkModeAt: state.darkModeAt,
    accent: state.accent,
    accentAt: state.accentAt,
    settings: localWins ? { ...knownServerSettings, ...settings } : { ...knownServerSettings },
    settingsAt: Math.max(localSettingsAt, knownServerSettingsAt),
  };
}

let postChain = Promise.resolve();
let fetchPreferencesPromise = null;

function postSnapshot(state) {
  // Serialized: concurrent posts could land out of order (a slow
  // first toggle resolving after the second), leaving the server
  // with the older snapshot even though its timestamps are older
  // - the endpoint replaces the whole value, it does not merge.
  // Each queued post snapshots the state when it actually runs,
  // so it always carries the newest choice. Best effort: on the
  // login page this 401s, local storage (with its timestamp)
  // already saved the choice, and the next load re-posts the
  // merged snapshot if local is newer.
  postChain = postChain
    .then(async () => {
      // Never post before the first server read settles: the
      // snapshot would replace server settings this browser
      // has not seen yet with its local subset/defaults.
      if (fetchPreferencesPromise) await fetchPreferencesPromise;
      return http.post('/storage/xrfui-settings', snapshot(state));
    })
    .catch(() => {});
  return postChain;
}

let accentPostTimer = null;
let syncPreferencesTimer = null;

export const mutations = {
  setDarkMode: (state, { value, at }) => {
    state.darkMode = value;
    if (at) state.darkModeAt = at;
  },
  setAccent: (state, { value, at }) => {
    state.accent = value;
    if (at) state.accentAt = at;
  },
};

export const actions = {
  init: async ({ commit, dispatch }) => {
    const localAccent = storage.get('layout:accent');
    const localAccentAt = storage.get('layout:accent-at', 0) || 0;
    if (typeof localAccent === 'string' && /^#[0-9a-f]{6}$/i.test(localAccent)) {
      commit('setAccent', { value: localAccent, at: localAccentAt });
    }

    const localDarkMode = storage.get('layout:dark-mode');
    const localAt = storage.get('layout:dark-mode-at', 0) || 0;

    if (typeof localDarkMode === 'boolean') {
      commit('setDarkMode', { value: localDarkMode, at: localAt });
    } else if (window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches) {
      commit('setDarkMode', { value: true, at: 0 });
    }

    // Keep other tabs in sync instead of letting each tab keep (and
    // later re-post) its own stale snapshot.
    window.addEventListener('storage', event => {
      try {
        if (event.key === 'xrf-ui:layout:dark-mode') {
          const value = JSON.parse(event.newValue);
          if (typeof value === 'boolean') {
            commit('setDarkMode', { value, at: storage.get('layout:dark-mode-at', 0) || 0 });
          }
        } else if (event.key === 'xrf-ui:layout:accent') {
          const value = JSON.parse(event.newValue);
          if (typeof value === 'string' && /^#[0-9a-f]{6}$/i.test(value)) {
            commit('setAccent', { value, at: storage.get('layout:accent-at', 0) || 0 });
          }
        }
      } catch (err) { /* ignore malformed values */ }
    });

    await dispatch('fetchPreferences');
  },
  // The server copy can only be read once authenticated: the
  // init fetch runs before login and 401s, so without the onAuth
  // refetch the server-stored dark mode/accent never applied on
  // a fresh browser until the next full reload while logged in.
  onAuth: async ({ dispatch }) => {
    await dispatch('fetchPreferences');
  },
  fetchPreferences: ({ commit, dispatch, state }) => {
    if (fetchPreferencesPromise) return fetchPreferencesPromise;
    fetchPreferencesPromise = (async () => {
      const localAccent = storage.get('layout:accent');
      const localDarkMode = storage.get('layout:dark-mode');
      const darkAtBeforeFetch = state.darkModeAt;
      const accentAtBeforeFetch = state.accentAt;

      try {
        const response = await http.get('/storage/xrfui-settings');
        const {
          darkMode: serverDarkMode,
          darkModeAt: serverAt = 0,
          accent: serverAccent,
          accentAt: serverAccentAt = 0,
          settings: serverSettings,
          settingsAt: serverSettingsAt = 0,
        } = response || {};
        if (serverSettings && typeof serverSettings === 'object') {
          knownServerSettings = { ...serverSettings };
          knownServerSettingsAt = serverSettingsAt || 0;
        }

        // Accent, same LWW rule as dark mode. A server accent
        // without a timestamp (stored by an older panel) applies
        // only when there is no explicit local choice.
        const accentChangedDuringFetch = state.accentAt !== accentAtBeforeFetch;
        if (!accentChangedDuringFetch && typeof serverAccent === 'string'
          && /^#[0-9a-f]{6}$/i.test(serverAccent)
          && (serverAccentAt > state.accentAt
            || (typeof localAccent !== 'string' && serverAccentAt === 0))) {
          commit('setAccent', { value: serverAccent, at: serverAccentAt });
          if (serverAccentAt) storage.set('layout:accent-at', serverAccentAt);
          storage.set('layout:accent', serverAccent);
        }

        // Apply the server value only when it is newer than the local
        // choice and the user has not toggled while the fetch was in
        // flight. A server value without a timestamp (stored by an
        // older panel) never overrides an explicit local choice.
        const toggledDuringFetch = state.darkModeAt !== darkAtBeforeFetch;
        if (!toggledDuringFetch && typeof serverDarkMode === 'boolean'
          && (serverAt > state.darkModeAt || (typeof localDarkMode !== 'boolean' && serverAt === 0))) {
          commit('setDarkMode', { value: serverDarkMode, at: serverAt });
          if (serverAt) storage.set('layout:dark-mode-at', serverAt);
          storage.set('layout:dark-mode', serverDarkMode);
        }

        // General settings, same last-writer-wins: a newer
        // server set (another browser/session) replaces the
        // local one; a browser with no explicit settings yet
        // adopts the server set even without a timestamp.
        const localSettingsAt = storage.get(settingsModule.SETTINGS_UPDATED_AT_KEY, 0) || 0;
        const { hasExplicit: hasLocalSettings } = settingsModule.readLocalSettings();
        let settingsApplied = false;
        if (serverSettings && typeof serverSettings === 'object'
          && (serverSettingsAt > localSettingsAt
            || (!hasLocalSettings && Object.keys(serverSettings).length))) {
          settingsModule.SETTING_DEFS.forEach(def => {
            const value = serverSettings[def.key];
            if (settingsModule.isValidSettingValue(def, value)) {
              storage.set(def.storageKey, value);
              settingsApplied = true;
            }
          });
          if (settingsApplied) {
            if (serverSettingsAt) storage.set(settingsModule.SETTINGS_UPDATED_AT_KEY, serverSettingsAt);
            dispatch('settings/init', null, { root: true });
          }
        }

        // Heal the server copy when local choices are newer (e.g.
        // made on the login page where the post 401'd, or stored by
        // an older panel that wiped the other field).
        const settingsAtNow = storage.get(settingsModule.SETTINGS_UPDATED_AT_KEY, 0) || 0;
        if (state.darkModeAt > serverAt || state.accentAt > serverAccentAt
          || settingsAtNow > serverSettingsAt
          // Explicit local settings the server has never seen
          // (older panel, no timestamp yet): stamp and post
          // them so other sessions can adopt them.
          || (hasLocalSettings && !serverSettings)) {
          if (hasLocalSettings && !settingsAtNow) {
            storage.set(settingsModule.SETTINGS_UPDATED_AT_KEY, Date.now());
          }
          postSnapshot(state);
        }
      } catch (err) {
        console.warn(err.message);
      }
    })().finally(() => {
      fetchPreferencesPromise = null;
    });
    return fetchPreferencesPromise;
  },
  // Settings setters ask for a server sync; debounced so a
  // save applying every setting posts one snapshot.
  syncPreferences: ({ state }) => {
    if (syncPreferencesTimer) clearTimeout(syncPreferencesTimer);
    syncPreferencesTimer = setTimeout(() => {
      syncPreferencesTimer = null;
      postSnapshot(state);
    }, 400);
  },
  toggleDarkMode: ({ commit, state }) => {
    const value = !state.darkMode;
    const at = Date.now();
    commit('setDarkMode', { value, at });
    // Timestamp first (see settings setSetting).
    storage.set('layout:dark-mode-at', at);
    storage.set('layout:dark-mode', value);
    postSnapshot(state);
  },
  setAccent: ({ commit, state }, value) => {
    if (!/^#[0-9a-f]{6}$/i.test(value)) return;
    const at = Date.now();
    commit('setAccent', { value, at });
    storage.set('layout:accent-at', at);
    storage.set('layout:accent', value);
    // The custom colour input fires continuously while picking;
    // apply locally at once but post only the settled value.
    if (accentPostTimer) clearTimeout(accentPostTimer);
    accentPostTimer = setTimeout(() => {
      accentPostTimer = null;
      postSnapshot(state);
    }, 400);
  },
};

export const getters = {
  darkMode: state => state.darkMode,
  accent: state => state.accent,
};

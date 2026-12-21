import Vue from 'vue';
import { humanizeUptime } from '../../utils/humanizeDuration';
import * as http from '../../plugins/http';

let updateInFlight = false;
let updateGeneration = null;

export const state = {
  memoryUsage: 0,
  startTime: null,
  buildVariant: null,
  version: null,
  uptime: '0s',
  steamOwnerID: '0',
  headless: false,
  service: false,
  currencyCodes: {},
};

export const mutations = {
  updateMemoryUsage: (state, memoryUsage) => (state.memoryUsage = memoryUsage),
  updateStartTime: (state, startTime) => (state.startTime = startTime),
  updateVersion: (state, version) => (state.version = version),
  updateBuildVariant: (state, buildVariant) => (state.buildVariant = buildVariant),
  calculateUptime: state => {
    if (!state.startTime) return;

    const timeDiff = Date.now() - state.startTime.getTime();
    state.uptime = (timeDiff > 0) ? humanizeUptime(timeDiff) : Vue.i18n.translate('error');
  },
  updateSteamOwnerID: (state, steamOwnerID) => (state.steamOwnerID = steamOwnerID),
  updateHeadless: (state, headless) => (state.headless = headless),
  updateService: (state, service) => (state.service = service),
  updateCurrencyCodes: (state, currencyCodes) => (state.currencyCodes = currencyCodes),
};

export const actions = {
  init: async ({ dispatch, commit }) => {
    // Uptime/version polling pauses in a hidden tab (nothing is
    // on screen to update) and refreshes on return.
    setInterval(() => {
      if (!document.hidden) commit('calculateUptime');
    }, 1000);
    setInterval(() => {
      if (!document.hidden) dispatch('update');
    }, 60000);
    document.addEventListener('visibilitychange', () => {
      if (!document.hidden) {
        commit('calculateUptime');
        dispatch('update');
      }
    });
    dispatch('setCurrencyCodes');
  },
  onAuth: async ({ dispatch, state }) => {
    await dispatch('update');
    if (!Object.keys(state.currencyCodes).length) dispatch('setCurrencyCodes');
  },
  update: async ({
    dispatch, commit, state, rootGetters,
  }) => {
    if (!rootGetters['auth/authenticated']) return;
    const generation = rootGetters['auth/generation'] || 0;
    // Same auth-generation rule as the bots poll: an in-flight
    // fetch from a previous session neither suppresses the fresh
    // onAuth fetch nor commits over it.
    if (updateInFlight && updateGeneration === generation) return;
    updateInFlight = true;
    updateGeneration = generation;

    try {
      const response = await http.get('xrf');
      if ((rootGetters['auth/generation'] || 0) !== generation
        || !rootGetters['auth/authenticated']) return;
      commit('updateMemoryUsage', response.MemoryUsage);
      // A fresh Date object every poll invalidated uptime
      // watchers even when the process had not restarted.
      const startTime = new Date(response.ProcessStartTime);
      if (!state.startTime || state.startTime.getTime() !== startTime.getTime()) {
        commit('updateStartTime', startTime);
      }
      commit('updateVersion', response.Version);
      commit('updateBuildVariant', response.BuildVariant);
      commit('calculateUptime');
      commit('updateSteamOwnerID', response.GlobalConfig.s_SteamOwnerID);
      commit('updateHeadless', response.GlobalConfig.Headless);
      commit('updateService', response.Service);
    } catch (err) {
      if ((rootGetters['auth/generation'] || 0) === generation) {
        dispatch('auth/updateStatus', '', { root: true });
      }
    } finally {
      if (updateGeneration === generation) {
        updateInFlight = false;
        updateGeneration = null;
      }
    }
  },
  setCurrencyCodes: async ({ commit }) => {
    try {
      // Currency codes are the x-definition of the WalletCurrency enum of a bot, looked up through the response of GET /Api/Bot/{botNames}
      // Loaded lazily: the swagger parser (and its lodash helpers)
      // does not belong in the main bundle for one enum lookup.
      const { getResponseBody } = await import('../../utils/swagger/parse');
      const { properties: { Result: bots } } = await getResponseBody('/Api/Bot/{botNames}');
      const codes = bots.additionalProperties.properties.WalletCurrency['x-definition'];
      commit('updateCurrencyCodes', codes);
    } catch (err) {
      // Wallet display only: a swagger hiccup here must not become
      // an unhandled rejection, and the next onAuth retries.
      console.warn(err.message);
    }
  },
};

export const getters = {
  memory: state => `${(state.memoryUsage / 1024).toFixed(2)} MB`,
  uptime: state => state.uptime,
  version: state => state.version,
  buildVariant: state => state.buildVariant,
  startTime: state => state.startTime,
  steamOwnerID: state => state.steamOwnerID,
  headless: state => state.headless,
  service: state => state.service,
  isRunningHeadless: state => state.headless || state.service,
  currencyCodes: state => state.currencyCodes,
};

import { authenticate } from '../../plugins/http';
import * as storage from '../../utils/storage';
import { STATUS, getStatus } from '../../utils/getStatus';

function createDefer() {
  const defer = {};

  defer.promise = new Promise((resolve, reject) => {
    defer.resolve = resolve;
    defer.reject = reject;
  });

  return defer;
}

const initializer = createDefer();

// Status probes can overlap (polls, login submit, logout). Only the
// newest probe may commit, so a slow stale 401 cannot overwrite a
// fresh authenticated state (or the other way round).
let statusSequence = 0;

export const state = {
  // Bumped whenever the credential/session changes (login,
  // logout, password change, auth gained/lost). Polls capture it
  // when issued and refuse to commit a response that was fetched
  // under a previous session.
  generation: 0,
  password: null,
  status: STATUS.NOT_CONNECTED,
  initialized: initializer.promise,
};

export const mutations = {
  setPassword: (state, password) => {
    state.generation += 1;
    state.password = password;
    authenticate(password);
    // The IPC password is never persisted: it used to sit in
    // localStorage in plain text for any script on the origin to
    // read. It lives in memory for this tab session only; clear
    // the legacy stored copy wherever it still exists.
    storage.remove('ipc-password');
  },
  setStatus: (state, status) => {
    const wasAuthenticated = state.status === STATUS.AUTHENTICATED;
    const isAuthenticated = status === STATUS.AUTHENTICATED;
    if (wasAuthenticated !== isAuthenticated) state.generation += 1;
    state.status = status;
  },
};

export const actions = {
  async init({ dispatch }) {
    storage.remove('ipc-password');
    storage.remove('cache:authentication-required');
    storage.remove('command-history');
    await dispatch('updateStatus');
    initializer.resolve();
  },
  async setPassword({ commit, dispatch }, password) {
    commit('setPassword', password);
    await dispatch('updateStatus');
  },
  async validate({ state, getters }) {
    await state.initialized;
    return getters.status === STATUS.AUTHENTICATED;
  },
  async updateStatus({ commit, state }) {
    statusSequence += 1;
    const sequence = statusSequence;
    const status = await getStatus();
    if (sequence !== statusSequence) return;
    // A network blip / timeout / gateway error while already
    // authenticated is not a logout: keeping AUTHENTICATED stops
    // the app from throwing the user to Setup (destroying any
    // unsaved config edits on screen) over a transient failure.
    // Polls keep retrying and a real 401 still lands here as
    // UNAUTHORIZED. Before the first login there is no session
    // to preserve, so the raw status is committed as-is.
    const transient = [
      STATUS.NETWORK_ERROR,
      STATUS.GATEWAY_TIMEOUT,
      STATUS.NOT_CONNECTED,
      STATUS.RATE_LIMITED,
    ].includes(status);
    if (transient && state.status === STATUS.AUTHENTICATED) return;
    commit('setStatus', status);
  },
};

export const getters = {
  password: state => state.password,
  authenticated: state => state.status === STATUS.AUTHENTICATED,
  generation: state => state.generation,
  status: state => state.status,
};

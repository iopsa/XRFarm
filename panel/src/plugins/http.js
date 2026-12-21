import axios from 'axios';
import { injectUint64Twins } from '../utils/uint64';

export class NotificationError extends Error {
  constructor(message, result, status) {
    super(message || 'Request failed');

    this.message = message || 'Request failed';
    this.result = result;
    this.status = status;

    Object.setPrototypeOf(this, NotificationError.prototype);
  }
}

// uint64 config fields (SteamOwnerID, SteamMasterClanID) exceed
// the JS safe-integer range: JSON.parse rounds the value, and the
// editor binds the ASF string twin (s_SteamOwnerID) so the exact
// value displays and round-trips. The server serializes only the
// numeric field, so injectUint64Twins derives the twin from the raw
// response text before parsing (string-aware: identical text inside
// a nickname must not match). Editors delete the numeric twin when
// the s_ copy exists and post the string back, which the server
// parses exactly, so a save can never corrupt the ID.

// Every request is time-bounded: a hung socket used to leave
// spinners (and the bots poll's in-flight guard) stuck forever.
// Callers with legitimately slow operations (commands, bot
// actions, creation) pass a longer per-request timeout.
export const DEFAULT_TIMEOUT_MS = 30000;
export const LONG_TIMEOUT_MS = 120000;

const http = axios.create({
  timeout: DEFAULT_TIMEOUT_MS,
  baseURL: (window.__BASE_PATH__) ? `${window.__BASE_PATH__}api` : '/api',
  transformResponse: [data => {
    if (typeof data !== 'string' || !data) return data;
    try {
      // Only responses that can carry a 64-bit config ID need the
      // string-aware twin scan; running it over every poll/log/
      // command response was quadratic-feeling work for nothing.
      // The includes() probes are native and linear, and a hit
      // inside a string value only costs one scan, never a wrong
      // twin (the scanner itself is string-aware).
      if (!data.includes('SteamOwnerID') && !data.includes('SteamMasterClanID')) {
        return JSON.parse(data);
      }
      return JSON.parse(injectUint64Twins(data));
    } catch (err) {
      return data;
    }
  }],
});

http.interceptors.request.use(config => {
  // Check what language the user is using and prepare "Accept-Language" header accordingly
  const acceptedLanguages = [];

  // eslint-disable-next-line no-restricted-syntax
  for (const language of window.navigator.languages || []) {
    // Attempt to reconstruct default Accept-Language header using navigator.languages
    // This may be useful if xrf-ui introduces new language which is not supported by ASF
    if (acceptedLanguages.includes(language)) continue;
    acceptedLanguages.push(language);
  }

  const acceptLanguageHeader = acceptedLanguages.reduce((acceptLanguageHeader, language, currentIndex) => {
    if (currentIndex === 0) {
      // We are only starting constructing the header string, the first language does not have any q-factor (weight).
      return language;
    }

    // Each following language should have descending q-factor.
    // We start with 0.9 and descend until it reaches 0.1.
    // Further languages will be used as equal.
    return `${acceptLanguageHeader},${language};q=0.${Math.max(1, 10 - currentIndex)}`;
  }, '');

  // It is possible config.headers is always declared, but I'd rather not break production if this proven to be false.
  config.headers = config.headers || {};
  config.headers['Accept-Language'] = acceptLanguageHeader;

  return config;
});

function extractResult(response) {
  return response.data.Result;
}

function checkForError(response) {
  if (response.status !== 200) {
    // Surface the server's own message (e.g. the no-IPC-password
    // loopback explanation) instead of a bare "HTTP Error 401";
    // the numeric status rides along for callers that map it.
    const message = (response.data && response.data.Message) || `HTTP Error ${response.status}`;
    throw new NotificationError(message, response.data, response.status);
  }

  if (response.data && !response.data.Success) throw new NotificationError(response.data.Message, response.data.Result, response.status);
  return response;
}

function processResponse(response) {
  return Promise.resolve(response)
    .then(checkForError)
    .then(extractResult);
}

function catchError(err) {
  if (err.response) checkForError(err.response);
  if (err instanceof NotificationError) throw err;
  const timedOut = err.code === 'ECONNABORTED' || /timeout/i.test(err.message || '');
  const error = new NotificationError(
    timedOut ? 'Request timed out' : err.message,
    undefined,
    undefined,
  );
  // Lets status probing treat a timeout like a network blip
  // instead of an auth failure.
  if (timedOut) error.code = 'ECONNABORTED';
  throw error;
}

export function authenticate(password) {
  // The header must be cleared on this instance, not on the axios
  // module defaults: requests go through `http`, so deleting from
  // `axios.defaults` left the old password attached after logout
  // or an invalid-password reset.
  if (password) http.defaults.headers.common.Authentication = password;
  else delete http.defaults.headers.common.Authentication;
}

export function get(endpoint, params = {}, options = {}) {
  return http.get(endpoint, { ...options, params }).then(processResponse).catch(catchError);
}

export function post(endpoint, data, options = {}) {
  return http.post(endpoint, data, options).then(processResponse).catch(catchError);
}

export function del(endpoint, options = {}) {
  return http.delete(endpoint, options).then(processResponse).catch(catchError);
}

export function command(...args) {
  return http.post('command', { Command: args.join(' ') }, { timeout: LONG_TIMEOUT_MS })
    .then(processResponse).catch(catchError);
}

export function botAction(bots, action, params) {
  const botsString = (Array.isArray(bots)) ? bots.map(bot => encodeURIComponent(bot)).join(',') : encodeURIComponent(bots);
  // Same error path as get/post: failures reject with a real
  // NotificationError carrying .message. Throwing the raw server
  // string here made every caller's err.message undefined, so the
  // toast showed "undefined" instead of the failure reason.
  return http.post(`bot/${botsString}/${action}`, params, { timeout: LONG_TIMEOUT_MS })
    .then(response => {
      checkForError(response);
      return response.data.Message;
    })
    .catch(catchError);
}

export default {
  install(Vue) {
    Vue.prototype.$http = {
      authenticate,
      get,
      post,
      del,
      command,
      botAction,
    };
  },
};

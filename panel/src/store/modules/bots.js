import Vue from 'vue';
import * as http from '../../plugins/http';
import { Bot } from '../../models/Bot';

// Fetch sequencing: bot data arrives from the periodic poll and from
// one-off refreshes after actions, and responses can land out of
// order. A poll issued before a Stop click but resolving after it
// used to overwrite the fresh stopped state with its stale running
// snapshot, flashing the Stop (hand) icon between the spinner and
// the Start (rocket) icon. Each fetch takes a sequence number when
// issued; per bot, only a response at least as new as the last
// committed one may replace the stored bot.
let fetchSequence = 0;
const committedSequences = {};
let updateBotsPromise = null;
let updateBotsGeneration = null;

function authGeneration(rootGetters) {
  return (rootGetters && rootGetters['auth/generation']) || 0;
}

function nextFetchSequence() {
  fetchSequence += 1;
  return fetchSequence;
}

function claimBotCommit(name, sequence) {
  if (sequence < (committedSequences[name] || 0)) return false;
  committedSequences[name] = sequence;
  return true;
}

export const state = {
  bots: {},
  // True once the first bot list has actually arrived. Bot modals
  // opened by deep link/refresh must wait for this instead of
  // bouncing to Bots because the poll has not landed yet; only a
  // loaded list that lacks the bot means it does not exist.
  loaded: false,
};

export const mutations = {
  setBots: (state, bots) => {
    state.bots = bots;
    state.loaded = true;
  },
  // Vue.set: a brand-new bot key must be reactive, plain assignment
  // on an existing object is not observed by Vue 2.
  setBot: (state, bot) => Vue.set(state.bots, bot.name, bot),
  removeBot: (state, name) => Vue.delete(state.bots, name),
  updateBot: (state, { name, ...changes }) => {
    if (!state.bots[name]) return;
    Object.keys(changes).forEach(key => {
      state.bots[name][key] = changes[key];
    });
    // Optimistic local edits diverge from the payload fingerprint:
    // the next poll must replace this object even if the server
    // payload is unchanged, or a rejected action's optimistic
    // state would stick forever.
    Object.defineProperty(state.bots[name], '_dirty', {
      value: true, configurable: true, enumerable: false,
    });
  },
};

export const actions = {
  init: async ({ dispatch, state }) => {
    let timer = null;
    let schedule;
    const poll = async () => {
      timer = null;
      await dispatch('updateBots');
      // Poll faster only while a bot is queued/starting/stopping so
      // the Start/Stop button tracks the transition closely. A
      // hidden tab polls slowly instead of waking every 2.5s for
      // a page nobody is looking at.
      const transitional = Object.values(state.bots).some(bot => bot.lifecycleTransitional);
      let delay = transitional ? 1000 : 2500;
      if (document.hidden) delay = 30000;
      schedule(delay);
    };
    schedule = delay => {
      if (timer) clearTimeout(timer);
      timer = setTimeout(poll, delay);
    };

    // Coming back to the tab refreshes immediately rather than
    // showing up-to-30s-old state until the slow poll fires.
    document.addEventListener('visibilitychange', () => {
      if (!document.hidden) schedule(0);
    });

    schedule(2500);
  },
  onAuth: async ({ dispatch }) => {
    dispatch('updateBots');
  },
  updateBots: ({
    dispatch, commit, state, rootGetters,
  }) => {
    if (!rootGetters['auth/authenticated']) return Promise.resolve(false);
    // Polls must not pile up behind a slow server: the sequence
    // guard already discards stale commits, but unbounded
    // overlapping requests still load the server and the tab.
    // Callers that need the result (detectBots on the Welcome /
    // home route) await the SAME in-flight request instead of
    // reading a still-empty store and concluding "no bots".
    const generation = authGeneration(rootGetters);
    // Share the in-flight poll only within the same auth
    // generation: after a logout/login or password change the
    // old request was issued with the old credential, and
    // returning it would both commit its (stale-session) result
    // and suppress the fresh fetch onAuth asked for.
    if (updateBotsPromise && updateBotsGeneration === generation) return updateBotsPromise;

    const sequence = nextFetchSequence();
    updateBotsGeneration = generation;
    const promise = (async () => {
      try {
        const response = await http.get('bot/xrf');
        // Session changed while fetching: this snapshot belongs
        // to the previous login and must not commit over the new
        // one (or repopulate the store after logout).
        if (authGeneration(rootGetters) !== generation
          || !rootGetters['auth/authenticated']) return false;
        const fresh = {};
        // Isolate malformed entries: one bad bot payload used to
        // throw inside forEach, fail the whole poll, and freeze
        // every bot card. Keep the previous object for that bot
        // when we have one; skip it otherwise.
        Object.values(response || {}).forEach(data => {
          let bot;
          try {
            if (!data || typeof data !== 'object' || !data.BotName) throw new Error('malformed bot payload');
            bot = new Bot(data);
          } catch (err) {
            console.warn('Skipping malformed bot payload', err.message);
            const previous = data && data.BotName && state.bots[data.BotName];
            if (previous) fresh[data.BotName] = previous;
            return;
          }
          // Reuse the previous object when the payload is identical:
          // replacing every bot every 2.5s re-rendered every card
          // (and the Mass Editor selection) even when nothing had
          // changed.
          const previous = state.bots[bot.name];
          fresh[bot.name] = (previous && !previous._dirty && previous._fingerprint === bot._fingerprint)
            ? previous
            : bot;
        });
        const merged = {};
        Object.entries(fresh).forEach(([name, bot]) => {
          if (claimBotCommit(name, sequence)) {
            merged[name] = bot;
          } else if (state.bots[name]) {
            // A newer one-off refresh already committed this bot: keep
            // that version instead of this stale poll snapshot.
            merged[name] = state.bots[name];
          }
          // Otherwise a newer commit already removed this bot (it was
          // deleted after this poll was issued): inserting the stale
          // snapshot would resurrect it, and inserting the missing
          // current entry would put undefined in the map and break
          // every getter. Leave it out.
        });
        Object.entries(state.bots).forEach(([name, bot]) => {
          // Absent from the poll but refreshed after it was issued
          // (e.g. just created): keep it. Otherwise it was deleted.
          if (!(name in merged) && (committedSequences[name] || 0) > sequence) merged[name] = bot;
        });
        // Sequence entries for absent bots are tombstones and
        // must NOT be pruned: a fetch issued before the deletion
        // can still resolve afterwards, and without the entry
        // its stale snapshot claims cleanly and resurrects the
        // deleted bot. A recreated bot's newer fetch claims
        // over the tombstone. The map holds one number per
        // distinct bot name seen this session.
        // Commit only on a real change (new/removed bot or a
        // replaced object); an identical poll must not invalidate
        // every getter and component watching the list. The first
        // load still commits so `loaded` flips for deep links.
        const unchanged = state.loaded
          && Object.keys(merged).length === Object.keys(state.bots).length
          && Object.entries(merged).every(([name, bot]) => state.bots[name] === bot);
        if (!unchanged) commit('setBots', merged);
        return true;
      } catch (err) {
        // A failure from the previous session says nothing about
        // the current one; do not probe/expire it on that basis.
        if (authGeneration(rootGetters) === generation) {
          dispatch('auth/updateStatus', '', { root: true });
        }
        return false;
      } finally {
        if (updateBotsPromise === promise) {
          updateBotsPromise = null;
          updateBotsGeneration = null;
        }
      }
    })();
    updateBotsPromise = promise;
    return updateBotsPromise;
  },
  async updateBot({ commit, rootGetters }, bot) {
    const generation = authGeneration(rootGetters);
    commit('updateBot', bot);

    const sequence = nextFetchSequence();
    try {
      const response = await http.get(`bot/${encodeURIComponent(bot.name)}`);
      if (authGeneration(rootGetters) !== generation) return;
      if (!claimBotCommit(bot.name, sequence)) return;
      const data = response && response[bot.name];
      if (data && data.BotName) {
        commit('setBot', new Bot(data));
      } else if (data) {
        // Malformed single-bot payload: keep the current bot
        // instead of replacing it with a broken object.
        console.warn('Ignoring malformed bot payload for', bot.name);
      } else {
        // The bot no longer exists server-side (deleted): drop it
        // locally instead of constructing a Bot from undefined.
        commit('removeBot', bot.name);
        // Keep committedSequences[bot.name] as a tombstone (see
        // updateBots): deleting it let an older in-flight poll
        // resurrect this bot.
      }
    } catch (err) {
      console.warn(err.message);
    }
  },
  // Local removal after a confirmed server delete: claims a
  // fresh sequence so any older in-flight fetch carrying the
  // bot is rejected as stale instead of resurrecting it.
  removeBot({ commit }, name) {
    claimBotCommit(name, nextFetchSequence());
    commit('removeBot', name);
  },
  // true: bots exist, false: a loaded list proves none do,
  // null: unknown (not authenticated yet, or the fetch failed).
  // The home/Welcome routing must not treat "unknown" as "none"
  // and bounce a farm with bots into Welcome/Create.
  async detectBots({ dispatch, getters, state }) {
    await dispatch('updateBots');
    if (!state.loaded) return null;
    return getters.bots.length !== 0;
  },
};

export const getters = {
  loaded: state => state.loaded,
  bots: state => Object.values(state.bots).filter(Boolean).sort((a, b) => (a.name > b.name ? 1 : -1)),
  bot: state => name => state.bots[name],
  status: (state, getters) => status => getters.bots.filter(bot => bot.status === status),
  count: (state, getters) => status => getters.status(status).length,
  // Farming totals count farming bots only: paused/offline/
  // disabled bots' queues used to inflate the summary while
  // another bot was farming.
  gamesRemaining: (state, getters) => getters.bots
    .filter(bot => bot.status === 'farming')
    .reduce((gamesRemaining, bot) => gamesRemaining + bot.gamesToFarm.length, 0),
  timeRemaining: (state, getters) => {
    const farming = getters.bots.filter(bot => bot.status === 'farming');
    return farming.length ? Math.max(...farming.map(bot => bot.timeRemainingSeconds)) : 0;
  },
  cardsRemaining: (state, getters) => getters.bots
    .filter(bot => bot.status === 'farming')
    .reduce((cardsRemaining, bot) => cardsRemaining + bot.cardsRemaining, 0),
  botsFarmingCount: (state, getters) => getters.bots.filter(bot => bot.status === 'farming').length,
};

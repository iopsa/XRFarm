// Regression checks for the audit-7 panel batch:
// - MassEditor empty-filter select/deselect, edit-during-save
//   dirty, load recovery when the first bot is deleted;
// - config draft conflict base across the hash/encrypt/auth
//   detour (bot + global) - server changes are not overwritten;
// - log Live only after WS auth is proven, reconnect backoff not
//   reset by a short-lived socket, history dedupe against pending
//   lines and identical texts at different times;
// - lows: dark/accent POST sequencing, entity cleaning, focus
//   indicator contrast, bot card link semantics, reactive compact
//   time on resize, detail games key/limit/queue, cancel-create
//   failure handling, polling auth generation, skeleton timer,
//   mobile safe-area/dvh, spotlight/magnetic remount, strict
//   TimeSpan parsing.
const fs = require('fs');
const path = require('path');
const Vue = require('vue');

Vue.config.productionTip = false;
Vue.config.devtools = false;

let failures = 0;
function check(label, condition) {
  if (condition) console.log(`PASS ${label}`);
  else {
    failures += 1;
    console.error(`FAIL ${label}`);
  }
}

function readSource(relativePath) {
  return fs.readFileSync(path.join(__dirname, '..', relativePath), 'utf8');
}

function loadComponent(relativePath, stubs) {
  const source = readSource(relativePath);
  const script = source.match(/<script>([\s\S]*?)<\/script>/)[1]
    .replace(/^.*import .*$/gm, '')
    .replace('export default', 'module.exports =');
  const moduleShim = { exports: {} };
  // eslint-disable-next-line no-new-func
  new Function('module', 'Vue', `${stubs || ''}\n${script}`)(moduleShim, Vue);
  const component = moduleShim.exports;
  component.render = h => h('div');
  return component;
}

function loadModule(relativePath, stubs, exportNames) {
  const source = readSource(relativePath)
    .replace(/^.*import .*$/gm, '')
    .replace(/export const /g, 'const ')
    .replace(/export function /g, 'function ')
    .replace(/export class /g, 'class ')
    .replace(/export default /g, 'const __default = ');
  const moduleShim = { exports: {} };
  const names = exportNames.map(name => (name === 'default' ? 'default: __default' : name)).join(', ');
  // eslint-disable-next-line no-new-func
  new Function('module', 'Vue', `${stubs || ''}\n${source}\nmodule.exports = { ${names} };`)(moduleShim, Vue);
  return moduleShim.exports;
}

Vue.prototype.$t = (key, params) => (params ? `${key}:${JSON.stringify(params)}` : key);
Vue.prototype.$error = () => {};
Vue.prototype.$info = () => {};
Vue.prototype.$success = () => {};
Vue.prototype.$route = { name: 'bots', params: {} };
Vue.prototype.$router = { push: () => {}, replace: () => {} };
Vue.prototype.$i18n = { locale: 'en' };

const deepEqual = (a, b) => JSON.stringify(a) === JSON.stringify(b);
global.__deepEqual = deepEqual;
const tick = () => new Promise(resolve => { setTimeout(resolve, 0); });

// --- MassEditor -----------------------------------------------------
async function testMassEditor() {
  const mass = loadComponent('src/views/MassEditor.vue', `
    const mapGetters = () => ({});
    const MassEditorSteps = {}; const MassEditorBots = {}; const MassEditorValue = {};
    const MassEditorCheck = {}; const MassEditorSelect = {};
    const fetchConfigSchema = async () => ({ body: {} });
    const loadParameterDescriptions = async () => ({});
    const isSameConfig = () => true;
    const botCategories = [];
    const BotStatus = { DISABLED: 'disabled', FARMING: 'farming', ONLINE: 'online' };
    const stripNumericUint64Twins = config => config;
  `);
  const bots = [{ name: 'A' }, { name: 'B' }];
  const ctx = { bots, selectedBots: [bots[0]] };
  mass.methods.selectAllBots.call(ctx, []);
  check('mass select empty filter selects none', ctx.selectedBots.length === 1);
  mass.methods.deselectAllBots.call(ctx, []);
  check('mass deselect empty filter removes none', ctx.selectedBots.length === 1);
  mass.methods.selectAllBots.call(ctx, undefined);
  check('mass select without filter selects all', ctx.selectedBots.length === 2);
  mass.methods.deselectAllBots.call(ctx, []);
  check('mass deselect empty filter keeps full selection', ctx.selectedBots.length === 2);

  // Edit during save remains dirty; untouched save goes clean.
  function saveCtx(editDuringSave) {
    const save = {
      ...mass.methods,
      isSaveDisabled: false,
      saving: false,
      savingCount: 0,
      savedConfig: false,
      dirty: true,
      config: { X: 1 },
      selectedBots: [{ name: 'A' }],
      selectedProperties: [{ param: 'X', paramName: 'X' }],
      $refs: { values: { flushPending: () => true, validate: () => true, hasPendingChanges: () => false } },
      $t: Vue.prototype.$t,
      $error: () => {},
      $info: () => {},
      $success: () => {},
      scrollToCard: () => {},
      saveConfigForBot: async () => {
        if (editDuringSave) save.config = { X: 2 };
        save.savedConfig = true;
        return true;
      },
    };
    return save;
  }
  const edited = saveCtx(true);
  await mass.methods.onSave.call(edited);
  check('mass edit during save remains dirty', edited.dirty === true);
  const untouched = saveCtx(false);
  await mass.methods.onSave.call(untouched);
  check('mass untouched save goes clean', untouched.dirty === false);

  // First bot deleted mid-load: reload from the next bot.
  function loadCtx(onGet) {
    const load = {
      ...mass.methods,
      bots: [{ name: 'A' }],
      selectedBots: [],
      fields: [],
      model: {},
      loading: true,
      loadStarted: false,
      loadError: '',
      loadAttempts: 0,
      loadRetryTimer: null,
      deletedLoadRetries: 0,
      noBotsFound: false,
      version: '1',
      $i18n: { locale: 'en' },
      $t: Vue.prototype.$t,
      $http: { get: url => onGet(load, url) },
    };
    return load;
  }
  const deletedFirst = loadCtx(async (load, url) => {
    if (url === 'bot/A') {
      load.bots = [{ name: 'B' }];
      throw new Error('gone');
    }
    return { B: { BotConfig: { X: 1 } } };
  });
  await mass.methods.loadBotConfig.call(deletedFirst);
  check(
    'mass load recovers when first bot deleted',
    deletedFirst.model.X === 1 && deletedFirst.loading === false
    && deletedFirst.loadError === '' && deletedFirst.noBotsFound === false,
  );
  const deletedAll = loadCtx(async load => {
    load.bots = [];
    throw new Error('gone');
  });
  await mass.methods.loadBotConfig.call(deletedAll);
  check(
    'mass load shows empty state when all bots deleted',
    deletedAll.noBotsFound === true && deletedAll.loading === false
    && deletedAll.loadError === '' && deletedAll.loadStarted === false,
  );
}

// --- Config draft conflict -------------------------------------------
async function testDraftConflict() {
  const draft = loadModule('src/utils/configDraft.js', '', [
    'stashDraft', 'takeDraft', 'clearDraft', 'clearAllDrafts', 'mergeDraftModel', 'mergeConfigChanges',
  ]);
  draft.stashDraft('k', { A: 9 }, JSON.stringify({ A: 1 }));
  const taken = draft.takeDraft('k');
  check(
    'draft carries its base snapshot',
    taken.model.A === 9 && taken.base.A === 1,
  );

  const isSame = loadModule(
    'src/utils/isSameConfig.js',
    'const isEqual = global.__deepEqual;',
    ['default'],
  ).default;
  global.__isSameConfig = isSame;
  global.__takeDraft = () => ({ model: { A: 9 }, base: { A: 1 } });
  global.__mergeConfigChanges = draft.mergeConfigChanges;
  global.window = { confirm: () => false };

  // Bot config: server moved 1 -> 2 during the detour, draft edits
  // it to 9. Save must refuse, not post 9 over 2.
  const botConfig = loadComponent('src/views/modals/BotConfig.vue', `
    const mapGetters = () => ({});
    const ConfigEditor = {}; const ConfigTabs = {};
    const fetchConfigSchema = async () => ({ body: {} });
    const loadParameterDescriptions = async () => ({});
    const downloadConfig = () => {};
    const botCategories = []; const categorySlug = name => name;
    const isSameConfig = global.__isSameConfig;
    const botNameError = () => null;
    const configDraft = { stashDraft: () => {}, takeDraft: global.__takeDraft, clearDraft: () => {}, mergeDraftModel: (m, d) => ({ ...m, ...d.model }), mergeConfigChanges: global.__mergeConfigChanges };
    const stripNumericUint64Twins = config => ({ ...config });
    const botModal = {};
  `);
  const botCtx = {
    ...botConfig.methods,
    bot: { name: 'A' },
    bots: [{ name: 'A' }],
    loading: false,
    saving: false,
    loadError: '',
    loadedSnapshot: null,
    dirty: false,
    loadSequence: 0,
    loadedBotName: null,
    fields: [],
    model: {},
    categories: [],
    version: '1',
    displayCategories: false,
    $route: { params: {} },
    $i18n: { locale: 'en' },
    $t: Vue.prototype.$t,
    $refs: { editor: { flushPending: () => true, isValid: true } },
    $parent: { back: () => {} },
    errors: [],
    posts: [],
  };
  botCtx.$error = message => botCtx.errors.push(message);
  botCtx.$info = () => {};
  botCtx.$http = {
    get: async () => ({ A: { BotConfig: { A: 2 } } }),
    post: async (url, body) => { botCtx.posts.push(body); },
  };
  await botConfig.methods.loadConfig.call(botCtx);
  check(
    'bot draft restores against its base, not fresh server',
    botCtx.model.A === 9 && JSON.parse(botCtx.loadedSnapshot).A === 1,
  );
  await botConfig.methods.onSave.call(botCtx);
  check(
    'bot draft save refuses to overwrite server change',
    botCtx.posts.length === 0 && botCtx.errors.includes('config-conflict'),
  );

  // Global config, same shape.
  const xrfConfig = loadComponent('src/views/XRFConfig.vue', `
    const mapGetters = () => ({});
    const ConfigEditor = {};
    const loadParameterDescriptions = async () => ({});
    const fetchConfigSchema = async () => ({ body: {} });
    const downloadConfig = () => {};
    const asfCategories = [];
    const isSameConfig = global.__isSameConfig;
    const configDraft = { stashDraft: () => {}, takeDraft: global.__takeDraft, clearDraft: () => {}, mergeDraftModel: (m, d) => ({ ...m, ...d.model }), mergeConfigChanges: global.__mergeConfigChanges };
    const stripNumericUint64Twins = config => ({ ...config });
  `);
  const xrfCtx = {
    ...xrfConfig.methods,
    loading: false,
    saving: false,
    loadError: '',
    isLoaded: false,
    loadedSnapshot: null,
    dirty: false,
    loadSequence: 0,
    fields: [],
    model: {},
    descriptions: {},
    categories: [],
    version: '1',
    displayCategories: false,
    embedded: false,
    $route: { name: 'xrf-config', params: {} },
    $i18n: { locale: 'en' },
    $t: Vue.prototype.$t,
    $refs: { editor: { flushPending: () => true, isValid: true } },
    $router: { push: () => {} },
    errors: [],
    posts: [],
  };
  xrfCtx.$error = message => xrfCtx.errors.push(message);
  xrfCtx.$info = () => {};
  xrfCtx.$http = {
    get: async () => ({ GlobalConfig: { A: 2 } }),
    post: async (url, body) => { xrfCtx.posts.push(body); },
  };
  await xrfConfig.methods.loadConfig.call(xrfCtx);
  const result = await xrfConfig.methods.onSave.call(xrfCtx);
  check(
    'global draft save refuses to overwrite server change',
    result === 'failed' && xrfCtx.posts.length === 0
    && xrfCtx.errors.includes('config-conflict'),
  );
}

// --- Log --------------------------------------------------------------
async function testLog() {
  const log = loadComponent('src/components/XRF/Log.vue', `
    const mapGetters = () => ({});
    const downloadLog = () => ({ downloaded: 0 });
  `);
  global.document = { hidden: false, addEventListener: () => {}, removeEventListener: () => {} };
  global.window = { __BASE_URL__: 'http://localhost/' };
  const sockets = [];
  global.WebSocket = class {
    constructor(url) {
      this.url = url;
      this.sent = [];
      this.readyState = 1;
      sockets.push(this);
    }

    send(data) { this.sent.push(JSON.parse(data)); }

    close() { this.readyState = 3; }
  };
  global.WebSocket.OPEN = 1;

  function logCtx() {
    return {
      ...log.data(),
      ...log.methods,
      password: 'secret',
      count: 50,
      logInformation: 13,
      logTimestamp: 'timeOnlyEu',
      $t: Vue.prototype.$t,
      $refs: {},
      $nextTick: fn => fn(),
      $store: { dispatch: () => {} },
    };
  }

  const ctx = logCtx();
  ctx.reconnectDelay = 8000;
  log.methods.connect.call(ctx);
  const ws = sockets[sockets.length - 1];
  ws.onopen();
  check(
    'log not Live before auth proven',
    ctx.connectionState === 'connecting' && ctx.authProven === false,
  );
  check(
    'log sends auth then ping probe',
    ws.sent.length === 2 && ws.sent[0].type === 'auth' && ws.sent[1].type === 'ping',
  );
  check('log backoff not reset on open', ctx.reconnectDelay === 8000);
  log.methods.onMessage.call(ctx, { data: 'pong' });
  check(
    'log Live after pong proves auth',
    ctx.connectionState === 'connected' && ctx.authProven === true,
  );
  check('log backoff not reset ~1s after auth', ctx.reconnectDelay === 8000);
  if (ctx.stableTimer) clearTimeout(ctx.stableTimer);
  log.methods.onClose.call(ctx, { code: 1006 });
  check(
    'log short-lived socket keeps growing backoff',
    ctx.connectionState === 'disconnected' && ctx.reconnectDelay === 16000,
  );
  if (ctx.reconnectTimer) clearTimeout(ctx.reconnectTimer);
  log.methods.stopHeartbeat.call(ctx);

  const lineCtx = logCtx();
  log.methods.connect.call(lineCtx);
  const ws2 = sockets[sockets.length - 1];
  ws2.onopen();
  log.methods.onMessage.call(lineCtx, {
    data: JSON.stringify({ Result: '2026-01-01 10:00:00|p|Info|L|hello' }),
  });
  check('log line also proves auth', lineCtx.connectionState === 'connected');
  if (lineCtx.stableTimer) clearTimeout(lineCtx.stableTimer);
  if (lineCtx.flushTimer) clearTimeout(lineCtx.flushTimer);
  log.methods.stopHeartbeat.call(lineCtx);

  // History dedupe: pending live line + identical text, other time.
  const hist = logCtx();
  const liveRaw = '2026-01-01 10:00:00|p|Info|L|Same text';
  hist.pendingLines = [liveRaw];
  log.methods.prependHistory.call(hist, [
    '2026-01-01 09:00:00|p|Info|L|older',
    liveRaw,
  ], true);
  check(
    'log history dedupes pending live line',
    hist.log.length === 2 && hist.log[1].raw === liveRaw,
  );
  const identical = logCtx();
  identical.log = [log.methods.makeEntry.call(identical, liveRaw)];
  identical.renderEnd = 1;
  log.methods.prependHistory.call(identical, [
    '2026-01-01 09:00:00|p|Info|L|Same text',
  ], true);
  check(
    'log identical text at another time is kept',
    identical.log.length === 2,
  );
}

// --- Lows -------------------------------------------------------------
async function testLows() {
  // Dark/accent POST sequencing.
  let releaseFirst;
  const postStarts = [];
  global.__storagePost = (url, body) => {
    postStarts.push(body);
    if (postStarts.length === 1) {
      return new Promise(resolve => { releaseFirst = resolve; });
    }
    return Promise.resolve();
  };
  const storageModule = loadModule('src/store/modules/storage.js', `
    const http = { get: async () => ({}), post: (...args) => global.__storagePost(...args) };
    const storage = { get: () => undefined, set: () => true };
    const settingsModule = { SETTING_DEFS: [], SETTINGS_UPDATED_AT_KEY: 'settings:updated-at', isValidSettingValue: () => false, readLocalSettings: () => ({ settings: {}, hasExplicit: false }) };
  `, ['state', 'mutations', 'actions', 'getters']);
  const prefState = {
    darkMode: false, darkModeAt: 0, accent: '#e86a2c', accentAt: 0,
  };
  const prefCommit = (name, value) => storageModule.mutations[name](prefState, value);
  storageModule.actions.toggleDarkMode({ commit: prefCommit, state: prefState });
  storageModule.actions.toggleDarkMode({ commit: prefCommit, state: prefState });
  await tick();
  check('preference posts are serialized', postStarts.length === 1);
  releaseFirst();
  await tick();
  await tick();
  check(
    'second preference post carries newest snapshot',
    postStarts.length === 2 && postStarts[1].darkMode === false,
  );

  // Entity cleaning + strict TimeSpan.
  const botModel = loadModule('src/models/Bot.js', `
    const store = { getters: { 'settings/nicknames': false, 'xrf/currencyCodes': {} } };
  `, ['Bot', 'BotStatus', 'cleanGameName']);
  const { cleanGameName } = botModel;
  check('entity amp decoded', cleanGameName('Tom &amp; Jerry') === 'Tom & Jerry');
  check('entity quot/apos decoded', cleanGameName('&quot;Hi&#39;s&quot;') === '"Hi\'s"');
  check('entity hex decoded', cleanGameName('It&#x27;s') === "It's");
  check('entity lt/gt decoded', cleanGameName('&lt;tag&gt;') === '<tag>');
  check('double-encoded entity stays literal', cleanGameName('&amp;lt;') === '&lt;');
  check('unknown entity left alone', cleanGameName('A &foo; B') === 'A &foo; B');
  check('surrogate entity left alone', cleanGameName('A &#xD800; B') === 'A &#xD800; B');
  check('entity nbsp still cleaned', cleanGameName('Game&nbsp;&nbsp;Name') === 'Game Name');

  function timeRemaining(value) {
    const bot = new botModel.Bot({
      BotName: 'A',
      CardsFarmer: { TimeRemaining: value },
    });
    return bot.timeRemainingSeconds;
  }
  check('timespan days parsed', timeRemaining('1.02:03:04') === 93784);
  check('timespan fraction parsed', timeRemaining('02:03:04.5') === 7384);
  check('timespan plain parsed', timeRemaining('00:00:00') === 0);
  check('timespan substring rejected', timeRemaining('x02:03:04') === 0);
  check('timespan bad separator rejected', timeRemaining('1x02:03:04') === 0);
  check('timespan minute range enforced', timeRemaining('02:99:00') === 0);
  check('timespan second range enforced', timeRemaining('02:03:60') === 0);
  check('timespan hour range enforced', timeRemaining('24:00:00') === 0);

  // Focus indicator + card semantics + mobile CSS (source checks,
  // as in earlier audits).
  const massScss = readSource('src/style/_mass-editor.scss');
  const cfgScss = readSource('src/style/_config-cards.scss');
  const app = readSource('src/App.vue');
  check(
    'focus outlines use contrast-adjusted accent',
    !massScss.includes('outline: 2px solid var(--cfg-accent)')
    && !cfgScss.includes('outline: 2px solid var(--cfg-accent)')
    && app.includes('0 0 0 2px var(--accent-text)'),
  );
  const card = readSource('src/components/Bot/Card.vue');
  check(
    'bot card is a real link, clean avatar+status card',
    card.includes('<router-link class="bot"') && !card.includes('role="button"')
    && card.includes('bot__avatar') && !card.includes('bot__game'),
  );
  check(
    'mobile dvh + safe-area present',
    readSource('src/index.html').includes('viewport-fit=cover')
    && app.includes('100dvh') && app.includes('env(safe-area-inset-bottom')
    && readSource('src/components/App/Header.vue').includes('env(safe-area-inset-top')
    && readSource('src/components/App/Footer.vue').includes('env(safe-area-inset-bottom'),
  );
  check(
    'spotlight watches media queries for remount',
    app.includes('setupDotGlow') && app.includes('teardownDotGlow')
    && app.includes("addEventListener('change', this._dotGlowQueryChange)"),
  );

  // Detail games: queue only while this bot farms, limit reset.
  const games = loadComponent('src/components/Bot/Games.vue', `
    const mapGetters = () => ({});
  `);
  const queue = [{ AppID: 1, GameName: 'Queue' }];
  const playing = [{ AppID: 2, GameName: 'Playing' }];
  const onlineCtx = {
    bot: {
      status: 'online', games: queue, currentGamesPlaying: playing,
    },
  };
  check(
    'detail games show playing, not queue, when not farming',
    games.computed.displayGames.call(onlineCtx)[0].AppID === 2,
  );
  const farmingCtx = {
    bot: {
      status: 'farming', games: queue, currentGamesPlaying: playing,
    },
  };
  check(
    'detail games show queue while farming',
    games.computed.displayGames.call(farmingCtx)[0].AppID === 1,
  );
  const limitCtx = { visibleLimit: 200 };
  games.watch['bot.name'].call(limitCtx);
  check('detail games limit resets across bots', limitCtx.visibleLimit === 48);
  check(
    'detail games keyed by AppID',
    readSource('src/components/Bot/Games.vue').includes(':key="game.AppID"'),
  );

  // Reactive compact time.
  const humanize = loadModule('src/utils/humanizeDuration.js', '', [
    'default', 'formatCompactDuration', 'humanizeUptime',
  ]);
  global.__formatCompactDuration = humanize.formatCompactDuration;
  check(
    'compact duration desktop form, no seconds',
    humanize.formatCompactDuration(90060, true) === '1Day 1Hour 1Min',
  );
  check(
    'compact duration mobile form, no seconds',
    humanize.formatCompactDuration(90060, false) === '1D 1H 1M',
  );
  let mediaChange = null;
  global.window = {
    matchMedia: () => ({
      matches: true,
      addEventListener: (event, fn) => { mediaChange = fn; },
      removeEventListener: () => {},
    }),
  };
  const viewport = loadModule('src/utils/mobileViewport.js', `
    const formatCompactDuration = global.__formatCompactDuration;
  `, ['default']).default;
  const viewCtx = { ...viewport.data(), ...viewport.methods };
  viewport.created.call(viewCtx);
  check(
    'compact time mobile at narrow width',
    viewCtx.formatCompactDurationReactive(90060) === '1D 1H 1M',
  );
  mediaChange({ matches: false });
  check(
    'compact time reacts to resize across breakpoint',
    viewCtx.formatCompactDurationReactive(90060) === '1Day 1Hour 1Min',
  );
  viewport.beforeDestroy.call(viewCtx);

  // Skeleton: known-empty farm does not replay it; timer cleared.
  const botsList = loadComponent('src/components/XRF/Bots.vue', `
    const mapGetters = () => ({});
    const BotCard = {};
    const BotStatus = { DISABLED: 'disabled', FARMING: 'farming', ONLINE: 'online' };
  `);
  check(
    'skeleton hidden once bot list loaded',
    botsList.computed.loading.call({ botsLoaded: true, waited: false, bots: [] }) === false
    && botsList.computed.loading.call({ botsLoaded: false, waited: false, bots: [] }) === true,
  );
  check(
    'skeleton timer cleared on destroy',
    readSource('src/components/XRF/Bots.vue').includes('clearTimeout(this.skeletonTimer)'),
  );

  // Magnetic remount on media change.
  let magneticChange = null;
  const query = {
    matches: false,
    addEventListener: (event, fn) => { magneticChange = fn; },
    removeEventListener: () => { magneticChange = null; },
  };
  global.window = { matchMedia: () => query };
  const magnetic = loadModule('src/directives/magnetic.js', '', ['default']).default;
  const listeners = {};
  const el = {
    style: {},
    addEventListener: (event, fn) => { listeners[event] = fn; },
    removeEventListener: event => { delete listeners[event]; },
    getBoundingClientRect: () => ({
      left: 0, top: 0, width: 100, height: 40,
    }),
  };
  magnetic.bind(el, { value: '' });
  check('magnetic off on narrow/touch layout', !listeners.pointermove);
  query.matches = true;
  magneticChange({ matches: true });
  check('magnetic installs after resize to desktop', !!listeners.pointermove);
  magneticChange({ matches: false });
  check('magnetic tears down after shrink', !listeners.pointermove);
  magnetic.unbind(el);
  check('magnetic unbind drops query listener', magneticChange === null);
}

// --- Cancel create + polling generation -------------------------------
async function testCancelAndPolling() {
  const creation = loadModule('src/utils/botCreation.js', '', ['default']).default;
  function creationCtx(del) {
    return {
      ...creation.data(),
      ...creation.methods,
      creating: true,
      pendingName: 'A',
      pendingBot: null,
      $t: Vue.prototype.$t,
      $error: () => {},
      $http: { del },
      $store: { dispatch: async () => {} },
      closed: false,
      $parent: { close: () => {} },
    };
  }
  const failing = creationCtx(async () => { throw new Error('nope'); });
  failing.$parent.close = () => { failing.closed = true; };
  await creation.methods.cancelCreate.call(failing);
  check(
    'cancel failure stays open with error, polling resumed',
    failing.closed === false && failing.cancelError.includes('bot-create-cancel-failed')
    && failing.cancelled === false && !!failing.pollTimer,
  );
  if (failing.pollTimer) clearInterval(failing.pollTimer);

  const succeeding = creationCtx(async () => ({}));
  succeeding.$parent.close = () => { succeeding.closed = true; };
  await creation.methods.cancelCreate.call(succeeding);
  check('cancel success closes after delete', succeeding.closed === true);

  let toast = '';
  const abandoned = creationCtx(async () => { throw new Error('gone wrong'); });
  abandoned.$error = message => { toast = message; };
  creation.methods.abandonCreate.call(abandoned);
  await tick();
  check(
    'abandon delete failure is surfaced, not swallowed',
    toast.includes('bot-create-cancel-failed'),
  );

  // Auth generation bumps.
  const auth = loadModule('src/store/modules/auth.js', `
    const authenticate = () => {};
    const storage = { remove: () => {} };
    const STATUS = { AUTHENTICATED: 'authenticated', UNAUTHORIZED: 'unauthorized', NOT_CONNECTED: 'not-connected' };
    const getStatus = async () => STATUS.AUTHENTICATED;
  `, ['state', 'mutations', 'actions', 'getters']);
  const authState = { password: null, status: 'unauthorized', generation: 0 };
  auth.mutations.setPassword(authState, 'x');
  const afterPassword = authState.generation;
  auth.mutations.setStatus(authState, 'authenticated');
  check(
    'auth generation bumps on password and session change',
    afterPassword === 1 && authState.generation === 2,
  );

  // Bots poll from a previous session neither commits nor blocks
  // the fresh fetch.
  const resolvers = [];
  global.__botsGet = () => new Promise(resolve => { resolvers.push(resolve); });
  const botsModule = loadModule('src/store/modules/bots.js', `
    const http = { get: (...args) => global.__botsGet(...args) };
    class Bot { constructor(data) { this.name = data.BotName; this._fingerprint = data.BotName; } }
  `, ['state', 'mutations', 'actions', 'getters']);
  const state = { bots: {}, loaded: false };
  const rootGetters = { 'auth/authenticated': true, 'auth/generation': 1 };
  const context = {
    commit: (name, value) => botsModule.mutations[name](state, value),
    state,
    getters: { get bots() { return Object.values(state.bots); } },
    rootGetters,
    dispatch: () => Promise.resolve(),
  };
  const stale = botsModule.actions.updateBots(context);
  rootGetters['auth/generation'] = 2;
  const fresh = botsModule.actions.updateBots(context);
  check('polling refetches after auth generation change', resolvers.length === 2);
  resolvers[0]({ A: { BotName: 'A' } });
  check('stale-session poll does not commit', (await stale) === false && !state.bots.A);
  resolvers[1]({ B: { BotName: 'B' } });
  check('fresh-session poll commits', (await fresh) === true && !!state.bots.B);
}

(async () => {
  await testMassEditor();
  await testDraftConflict();
  await testLog();
  await testLows();
  await testCancelAndPolling();
  if (failures) {
    console.error(`${failures} panel audit-7 check(s) failed`);
    process.exit(1);
  }
  console.log('All panel audit-7 checks passed');
})().catch(err => {
  console.error(err);
  process.exit(1);
});

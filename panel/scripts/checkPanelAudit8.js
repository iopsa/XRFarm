// Regression checks for the audit-8 panel batch:
// - moderates: safe-area header cascade <=1100px, hash/encrypt
//   X/Escape = Cancel (draft preserved), MassEditor pending
//   value unsaved guard after save, deleted-bot resurrection;
// - lows: log WS handshake timeout/bounded retry, draft merge
//   deleted key + conflict merge, prefs cross-tab/session,
//   fullheight mobile double-scroll, accent contrast, create
//   error retry, a11y lang/aria-live/menu/FarmingInfo label,
//   games picker loading/entity names.
// - invariants: bot cards clean (no game thumbnail), Time
//   Remaining Day/Hour/Min vs D/H/M with no seconds.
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
const tick = () => new Promise(resolve => { setTimeout(resolve, 0); });

// --- Draft merge + conflict merge ------------------------------------
function testDraftMerge() {
  const draft = loadModule('src/utils/configDraft.js', '', [
    'mergeDraftModel', 'mergeConfigChanges',
  ]);
  const merged = draft.mergeDraftModel(
    { A: 1, B: 2, NewServerKey: 3 },
    { model: { A: 9 }, base: { A: 1, B: 2 } },
  );
  check('draft merge keeps deleted key deleted', !('B' in merged) && merged.A === 9);
  check('draft merge keeps new server key', merged.NewServerKey === 3);

  const clean = draft.mergeConfigChanges(
    { A: 1, B: 2, C: 3 },
    { A: 9, B: 2 },
    { A: 1, B: 7, C: 3 },
  );
  check(
    'conflict merge combines non-overlapping edits + deletion',
    clean.conflicts.length === 0 && clean.merged.A === 9
      && clean.merged.B === 7 && !('C' in clean.merged),
  );
  const clash = draft.mergeConfigChanges({ A: 1 }, { A: 9 }, { A: 2 });
  check('conflict merge reports overlapping edit', clash.conflicts.includes('A'));
  const same = draft.mergeConfigChanges({ A: 1 }, { A: 9 }, { A: 9 });
  check('conflict merge accepts identical outcome', same.conflicts.length === 0);
}

// --- Accent contrast --------------------------------------------------
function testAccentContrast() {
  const accent = loadModule('src/utils/accentContrast.js', '', [
    'accentTextColors', 'contrastRatio', 'parseHexColor',
  ]);
  const lightSurfaces = [[0xff, 0xfd, 0xf8], [0xf4, 0xef, 0xe6], [0xef, 0xe9, 0xdb]];
  const darkSurfaces = [[0x2e, 0x2e, 0x2e], [0x24, 0x24, 0x24], [0x38, 0x38, 0x38]];
  const presets = ['#e86a2c', '#22c55e', '#3b82f6', '#8b5cf6', '#ec4899',
    '#ef4444', '#14b8a6', '#d97706', '#ffffff', '#000000', '#ffff00', '#123456'];
  let worst = Infinity;
  presets.forEach(hex => {
    const colors = accent.accentTextColors(hex);
    lightSurfaces.forEach(bg => {
      worst = Math.min(worst, accent.contrastRatio(accent.parseHexColor(colors.light), bg));
    });
    darkSurfaces.forEach(bg => {
      worst = Math.min(worst, accent.contrastRatio(accent.parseHexColor(colors.dark), bg));
    });
  });
  check(`accent text clears AA on all surfaces (worst ${worst.toFixed(2)})`, worst >= 4.5);
}

// --- Deleted bot resurrection -----------------------------------------
async function testDeletedBot() {
  let releasePoll;
  global.__botsGet = () => new Promise(resolve => { releasePoll = resolve; });
  const botsModule = loadModule('src/store/modules/bots.js', `
    const http = { get: (...args) => global.__botsGet(...args) };
    class Bot { constructor(data) { this.name = data.BotName; this._fingerprint = 'x'; } }
  `, ['state', 'mutations', 'actions', 'getters']);
  const state = { bots: { A: { name: 'A', _fingerprint: 'x' } }, loaded: true };
  const commit = (name, value) => botsModule.mutations[name](state, value);
  const rootGetters = { 'auth/authenticated': true, 'auth/generation': 0 };
  const poll = botsModule.actions.updateBots({
    dispatch: () => {}, commit, state, rootGetters,
  });
  // Delete lands while the poll is in flight.
  botsModule.actions.removeBot({ commit }, 'A');
  check('deleted bot removed locally at once', !state.bots.A);
  releasePoll({ A: { BotName: 'A' } });
  await poll;
  check('stale poll does not resurrect deleted bot', !state.bots.A);

  // A recreated bot (newer fetch) still appears.
  global.__botsGet = async () => ({ A: { BotName: 'A' } });
  await botsModule.actions.updateBots({
    dispatch: () => {}, commit, state, rootGetters,
  });
  check('recreated bot appears on newer poll', !!state.bots.A);
}

// --- MassEditor pending guard -----------------------------------------
async function testMassPending() {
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
  const ctx = {
    dirty: false,
    selectedProperties: [{ param: 'X', paramName: 'X' }],
    $refs: { values: { hasPendingChanges: () => true } },
  };
  check(
    'mass pending value counts as unsaved after save',
    mass.methods.hasUnsavedChanges.call(ctx) === true,
  );
  ctx.$refs.values.hasPendingChanges = () => false;
  check(
    'mass clean state stays clean',
    mass.methods.hasUnsavedChanges.call(ctx) === false,
  );
}

// --- Hash/encrypt modal = Cancel --------------------------------------
function testHashModal() {
  const modal = loadComponent('src/components/App/Modal.vue', `
    const mapGetters = () => ({});
    const clearAllDrafts = () => { global.__draftsCleared = true; };
  `);
  global.__draftsCleared = false;
  let cancelled = false;
  let pushed = false;
  const ctx = {
    ...modal.methods,
    $refs: { modal: { cancelModal: () => { cancelled = true; } } },
    $route: { meta: { closeRoute: 'bots' } },
    $router: { push: () => { pushed = true; } },
    $t: Vue.prototype.$t,
  };
  modal.methods.close.call(ctx);
  check(
    'modal X on hash/encrypt detour behaves like Cancel',
    cancelled && !pushed && !global.__draftsCleared,
  );

  const hash = loadComponent('src/views/modals/PasswordHash.vue', `
    const mapGetters = () => ({});
    const ConfigEditor = {};
    const fetchConfigSchema = async () => ({ body: {} });
    const loadParameterDescriptions = async () => ({});
    const clearAllDrafts = () => { global.__draftsCleared = true; };
  `);
  const hashCtx = {
    ...hash.methods,
    hash: 'secret',
    config: { IPCPasswordFormat: 1 },
    key: 'IPCPasswordFormat',
    loadedFormat: 1,
    $t: Vue.prototype.$t,
    $router: { push: () => {} },
  };
  check('hash typed secret is unsaved work', hash.methods.hasUnsavedChanges.call(hashCtx));
  global.window = { confirm: () => false };
  let nextArg = 'unset';
  hash.beforeRouteLeave.call(hashCtx, { name: 'bots' }, {}, arg => { nextArg = arg; });
  check('hash leave elsewhere guarded', nextArg === false);
  hashCtx.hash = '';
  global.__draftsCleared = false;
  hash.beforeRouteLeave.call(hashCtx, { name: 'bots' }, {}, arg => { nextArg = arg; });
  check('hash abandon clears stashed draft', nextArg === undefined && global.__draftsCleared);
  global.__draftsCleared = false;
  hashCtx.hash = 'secret';
  hash.beforeRouteLeave.call(hashCtx, { name: 'config' }, {}, arg => { nextArg = arg; });
  check('hash Cancel return keeps draft', nextArg === undefined && !global.__draftsCleared);
}

// --- Log WS bounded retry ---------------------------------------------
function testLogRetry() {
  const log = loadComponent('src/components/XRF/Log.vue', `
    const mapGetters = () => ({});
    const downloadLog = () => ({});
  `);
  const ctx = {
    ...log.methods,
    destroyed: false,
    authProven: true,
    stableTimer: null,
    handshakeTimer: null,
    reconnectTimer: null,
    reconnectDelay: 30000,
    reconnectAttempts: 8,
    connectionState: 'connected',
    stopHeartbeat: () => {},
    $store: { dispatch: () => {} },
  };
  log.methods.onClose.call(ctx, { code: 1006 });
  check(
    'log reconnect stops after bounded attempts',
    ctx.connectionState === 'disconnected' && !ctx.reconnectTimer,
  );
  ctx.reconnectAttempts = 0;
  ctx.reconnectDelay = 1000;
  log.methods.onClose.call(ctx, { code: 1006 });
  check('log reconnect scheduled within bound', !!ctx.reconnectTimer);
  if (ctx.reconnectTimer) clearTimeout(ctx.reconnectTimer);
  const source = readSource('src/components/XRF/Log.vue');
  check(
    'log handshake timeout armed on connect',
    source.includes('HANDSHAKE_TIMEOUT') && source.includes('this.handshakeTimer = setTimeout'),
  );
}

// --- Prefs cross-tab / cross-session ----------------------------------
async function testPrefs() {
  const store = new Map();
  global.__prefStore = store;
  const storageStub = `
    const storage = {
      get: (key, fallback) => (global.__prefStore.has(key) ? global.__prefStore.get(key) : fallback),
      set: (key, value) => { global.__prefStore.set(key, value); return true; },
    };
  `;
  let storageListener = null;
  global.window = {
    addEventListener: (name, fn) => { if (name === 'storage') storageListener = fn; },
  };
  const settings = loadModule('src/store/modules/settings.js', storageStub, [
    'state', 'mutations', 'actions', 'getters',
    'SETTING_DEFS', 'SETTINGS_UPDATED_AT_KEY', 'isValidSettingValue', 'readLocalSettings',
  ]);
  const state = { ...settings.state };
  const commit = (name, value) => settings.mutations[name](state, value);
  settings.actions.init({ commit });
  check('settings cross-tab listener installed', !!storageListener);
  storageListener({ key: 'xrf-ui:settings:nicknames', newValue: 'true' });
  check('settings change from another tab applies', state.nicknames === true);
  storageListener({ key: 'xrf-ui:settings:nicknames', newValue: '"bogus"' });
  check('settings malformed cross-tab value ignored', state.nicknames === true);

  // Server snapshot carries settings; a newer server set applies.
  global.__settingsModule = settings;
  let posted = null;
  global.__prefPost = async (url, body) => { posted = body; };
  global.__prefGet = async () => ({
    darkMode: false,
    darkModeAt: 0,
    accent: '#e86a2c',
    accentAt: 0,
    settings: { nicknames: false, previousAmount: 100 },
    settingsAt: Date.now() + 100000,
  });
  const storageModule = loadModule('src/store/modules/storage.js', `
    ${storageStub}
    const http = { get: (...a) => global.__prefGet(...a), post: (...a) => global.__prefPost(...a) };
    const settingsModule = global.__settingsModule;
  `, ['state', 'mutations', 'actions', 'getters']);
  const prefState = {
    darkMode: false, darkModeAt: 0, accent: '#e86a2c', accentAt: 0,
  };
  const prefCommit = (name, value) => storageModule.mutations[name](prefState, value);
  const dispatched = [];
  await storageModule.actions.fetchPreferences({
    commit: prefCommit,
    dispatch: name => { dispatched.push(name); },
    state: prefState,
  });
  check(
    'server settings apply cross-session',
    store.get('settings:previousAmount') === 100 && dispatched.includes('settings/init'),
  );
  storageModule.actions.toggleDarkMode({ commit: prefCommit, state: prefState });
  await tick();
  check(
    'preference snapshot includes settings',
    !!posted && posted.settings && posted.settings.previousAmount === 100,
  );
}

// --- Games picker ------------------------------------------------------
async function testGamesPicker() {
  const games = loadComponent('src/components/Config/Fields/InputGames.vue', `
    const Multiselect = {};
    const Input = { data: () => ({ value: [] }), computed: {}, methods: {} };
    const cleanGameName = name => name.replace(/&amp;/g, '&').replace(/&nbsp;/g, ' ').trim();
  `);
  const ctx = {
    ...games.methods,
    search: '',
    games: [{ appid: 1, name: 'Old' }],
    loading: false,
    unavailable: false,
    searchTimer: null,
    searchSeq: 0,
    value: [],
    names: {},
    schema: { botName: 'A' },
    $set: (obj, key, value) => { obj[key] = value; },
    $http: {
      get: async () => ({ A: [{ AppID: 2, Name: 'Tom &amp; Jerry&nbsp;' }] }),
    },
  };
  games.methods.onSearchChange.call(ctx, 'tom');
  check(
    'games picker loading from first keystroke, stale results cleared',
    ctx.loading === true && ctx.games.length === 0,
  );
  if (ctx.searchTimer) clearTimeout(ctx.searchTimer);
  await games.methods.runSearch.call(ctx);
  check(
    'games picker entity names cleaned',
    ctx.games.length === 1 && ctx.games[0].name === 'Tom & Jerry',
  );
  const source = readSource('src/components/Config/Fields/InputGames.vue');
  check('games lookup in-flight keyed by bot', source.includes('flightKey = `'));
}

// --- Create error retry -------------------------------------------------
function testCreateRetry() {
  const creation = loadModule('src/utils/botCreation.js', '', ['default']).default;
  let created = false;
  const ctx = {
    createError: 'boom',
    onCreate: () => { created = true; },
    $nextTick: fn => fn(),
  };
  creation.methods.retryCreate.call(ctx);
  check('create retry clears error and re-runs', ctx.createError === '' && created);
  ctx.createError = 'boom';
  creation.methods.editCreate.call(ctx);
  check('create back-to-edit clears error', ctx.createError === '');
  const createSource = readSource('src/views/modals/BotCreate.vue');
  const copySource = readSource('src/views/modals/BotCopy.vue');
  check(
    'create/copy error views offer retry + back',
    createSource.includes('retryCreate') && copySource.includes('retryCreate')
      && createSource.includes('editCreate') && copySource.includes('editCreate'),
  );
}

// --- Source-level CSS / a11y / invariants -------------------------------
function testSourceChecks() {
  const header = readSource('src/components/App/Header.vue');
  const tablet = header.slice(header.indexOf('max-width: 1100px'));
  check(
    'header <=1100 keeps safe-area insets',
    tablet.includes('env(safe-area-inset-top') && tablet.includes('env(safe-area-inset-left'),
  );
  const app = readSource('src/App.vue');
  check(
    'fullheight main fills grid row (no double scroll)',
    app.includes('grid-template-rows: minmax(0, 1fr) auto')
      && app.includes('height: 100dvh')
      && !app.includes('height: calc(100dvh - 4.5rem'),
  );
  check(
    'content <=1100 padding keeps safe-area top',
    app.includes('padding-top: calc(8rem + env(safe-area-inset-top, 0px))'),
  );
  check('document lang set', readSource('src/index.html').includes('<html lang="en">'));
  const notifications = readSource('src/plugins/notifications.js');
  check(
    'toasts mirrored to aria-live regions',
    notifications.includes('aria-live') && notifications.includes('announce('),
  );
  const brand = readSource('src/components/Navigation/Brand.vue');
  check(
    'brand menu roles + keyboard pattern',
    brand.includes('role="menu"') && brand.includes('role="menuitem"')
      && brand.includes('onMenuKeydown') && brand.includes('aria-controls'),
  );
  const farming = readSource('src/components/Bot/FarmingInfo.vue');
  const botModal = readSource('src/views/modals/Bot.vue');
  check(
    'FarmingInfo labelled with title',
    farming.includes('aria-label') && botModal.includes('farming-info-games'),
  );
  const card = readSource('src/components/Bot/Card.vue');
  check(
    'bot card stays clean (no game thumbnail row)',
    !card.includes('thumbnail') && !card.includes('currentGamesPlaying'),
  );
  const duration = loadModule('src/utils/humanizeDuration.js', '', ['formatCompactDuration']);
  check(
    'time remaining desktop Day/Hour/Min, mobile D/H/M, no seconds',
    duration.formatCompactDuration(90061, true) === '1Day 1Hour 2Min'
      && duration.formatCompactDuration(90061, false) === '1D 1H 2M',
  );
  const headerNav = header.slice(header.indexOf('max-width: 700px'));
  check('mobile bottom nav kept', headerNav.includes('position: fixed') && headerNav.includes('safe-area-inset-bottom'));
}

async function main() {
  testDraftMerge();
  testAccentContrast();
  await testDeletedBot();
  await testMassPending();
  testHashModal();
  testLogRetry();
  await testPrefs();
  await testGamesPicker();
  testCreateRetry();
  testSourceChecks();
  if (failures) {
    console.error(`${failures} check(s) failed`);
    process.exit(1);
  }
  console.log('All panel audit-8 checks passed');
}

main().catch(err => {
  console.error(err);
  process.exit(1);
});

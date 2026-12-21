// Regression checks for the audit-5 panel batch:
// - HTTP timeouts on every request path;
// - unsaved-edits guard on modal close/Escape/nav, non-mutating
//   hasUnsavedChanges (no pending permission grant), network blip
//   does not throw an authenticated session to Setup;
// - field resync when BotCopy source / model is replaced;
// - MassEditor identity fields blocked, BotCopy same-account
//   warning, dark/accent refetch after login, Save Config without
//   reload/logout, dirty-state race on bot switch, detectBots
//   race on Welcome/home, deep-link back targets stay in panel;
// - InputTag Tab/space, log pending/window caps, modal arrows
//   at <=450px;
// - minors: exact save comparison (removed key), uint64
//   validator, flags >= 2^31, BotInput Enter scope, delete by
//   name not nickname, localStorage throw guards, light
//   contrast AA, poll fingerprint without config/secret stringify.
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
    .replace(/export default /g, 'const __default = ');
  const moduleShim = { exports: {} };
  const names = exportNames.map(name => (name === 'default' ? 'default: __default' : name)).join(', ');
  // eslint-disable-next-line no-new-func
  new Function('module', 'Vue', `${stubs || ''}\n${source}\nmodule.exports = { ${names} };`)(moduleShim, Vue);
  return moduleShim.exports;
}

const tick = () => new Promise(resolve => { setTimeout(resolve, 30); });

Vue.prototype.$t = key => key;
Vue.prototype.$i18n = { locale: 'en' };
Vue.prototype.$error = () => {};
Vue.prototype.$info = () => {};
Vue.prototype.$success = () => {};

// --- HTTP timeouts -------------------------------------------------
function testHttpTimeouts() {
  const http = readSource('src/plugins/http.js');
  check('http default timeout set', http.includes('timeout: DEFAULT_TIMEOUT_MS'));
  check('http command long timeout', http.includes("http.post('command'") && http.includes('LONG_TIMEOUT_MS'));
  check('http botAction long timeout', /bot\/\$\{botsString\}\/\$\{action\}`, params, \{ timeout: LONG_TIMEOUT_MS \}/.test(http));
  check('http timeout error coded', http.includes("error.code = 'ECONNABORTED'"));
  check('swagger timeout set', readSource('src/utils/swagger/parse.js').includes('timeout: 30000'));
  check('waitForRestart per-poll timeout', readSource('src/utils/waitForRestart.js').includes('timeout: 5000'));
  check(
    'getStatus maps timeout to network error',
    readSource('src/utils/getStatus.js').includes("err.code === 'ECONNABORTED'"),
  );
}

// --- localStorage throw guards --------------------------------------
function testStorageGuards() {
  global.localStorage = {
    getItem() { throw new Error('denied'); },
    setItem() { throw new Error('quota'); },
    removeItem() { throw new Error('denied'); },
  };
  const storage = loadModule('src/utils/storage.js', '', ['get', 'set', 'remove']);
  check('storage get survives throw', storage.get('k', 'fallback') === 'fallback');
  check('storage set survives throw', storage.set('k', 1) === false);
  check('storage remove survives throw', storage.remove('k') === false);
  delete global.localStorage;
}

// --- validator uint64 + exact config compare ------------------------
function testValidatorAndSameConfig() {
  const { default: validator } = loadModule('src/utils/validator.js', '', ['default']);
  const v = validator.uint64;
  check('uint64 accepts 0', v('0', {}).length === 0);
  check('uint64 accepts clan id', v('103582791434672945', {}).length === 0);
  check('uint64 accepts max', v('18446744073709551615', {}).length === 0);
  check('uint64 rejects max+1', v('18446744073709551616', {}).length > 0);
  check('uint64 rejects negative/decimal', v('-1', {}).length > 0 && v('1.5', {}).length > 0);
  // eslint-disable-next-line no-loss-of-precision -- the rounded literal is the point
  check('uint64 rejects rounded number', v(76561198437801718, {}).length > 0);

  const isEqual = (a, b) => JSON.stringify(a) === JSON.stringify(b);
  global.__isEqual = isEqual;
  const { default: isSameConfig } = loadModule(
    'src/utils/isSameConfig.js',
    'const { isEqual } = { isEqual: global.__isEqual };',
    ['default'],
  );
  check(
    'exact compare sees removed key',
    isSameConfig({ A: 1 }, { A: 1, B: 2 }, { exact: true }) === false,
  );
  check(
    'subset compare ignores unselected keys',
    isSameConfig({ A: 1 }, { A: 1, B: 2 }) === true,
  );
  check(
    'exact compare ignores numeric uint64 twin',
    isSameConfig(
      { s_SteamOwnerID: '76561198437801718' },
      // eslint-disable-next-line no-loss-of-precision -- rounded numeric twin
      { SteamOwnerID: 76561198437801720, s_SteamOwnerID: '76561198437801718' },
      { exact: true },
    ) === true,
  );
  check(
    'exact compare sees twin change',
    isSameConfig({ s_SteamOwnerID: '1' }, { s_SteamOwnerID: '2' }, { exact: true }) === false,
  );
}

// --- field resync + InputTag keyboard + flag arithmetic -------------
async function testFields() {
  const Input = loadComponent(
    'src/components/Config/Fields/Input.vue',
    'const InputLabel = {}; const InputDescription = {}; const validateFieldValue = () => [];',
  );
  global.__Input = Input;
  const InputString = loadComponent(
    'src/components/Config/Fields/InputString.vue',
    'const Input = global.__Input;',
  );
  const field = new (Vue.extend(InputString))({
    propsData: {
      schema: {
        param: 'SteamLogin', paramName: 'SteamLogin', type: 'string', defaultValue: '',
      },
      currentValue: 'FridayLogin',
    },
  }).$mount();
  check('field initial value', field.value === 'FridayLogin');
  // Drive the currentValue watcher the way a parent model
  // replacement (BotCopy source switch) triggers it.
  Input.watch.currentValue.call(field, 'MondayLogin');
  await tick();
  check('field resyncs when model replaced (BotCopy source)', field.value === 'MondayLogin');
  Input.watch.currentValue.call(field, undefined);
  await tick();
  check('field resyncs to default when key removed', field.value === '');
  field.$destroy();

  const validatorStub = 'const validateFieldValue = () => [];';
  const InputTag = loadComponent(
    'src/components/Config/Fields/InputTag.vue',
    `const Input = global.__Input; ${validatorStub}`,
  );
  const tag = new (Vue.extend(InputTag))({
    propsData: {
      schema: {
        param: 'Tags',
        paramName: 'Tags',
        type: 'hashSet',
        values: { type: 'string' },
        defaultValue: [],
      },
      currentValue: [],
    },
  }).$mount();
  let prevented = false;
  tag.element = 'hello world';
  tag.onKeyDown({ which: 32, preventDefault: () => { prevented = true; } });
  check('InputTag space types into string tag', !prevented && tag.element === 'hello world' && tag.value.length === 0);
  tag.onKeyDown({ which: 9, preventDefault: () => { prevented = true; } });
  check('InputTag Tab commits but does not trap focus', !prevented && tag.value.includes('hello world'));
  tag.element = '';
  tag.onKeyDown({ which: 9, preventDefault: () => { prevented = true; } });
  check('InputTag Tab on empty field moves focus', !prevented);
  tag.$destroy();

  global.__flags = loadModule('src/utils/flags.js', '', [
    'hasFlagValue', 'addFlagValue', 'removeFlagValue', 'selectedFlagEntries',
  ]);
  const InputFlag = loadComponent(
    'src/components/Config/Fields/InputFlag.vue',
    `const Input = global.__Input; const EnumDropdown = {};
     const { hasFlagValue, addFlagValue, removeFlagValue } = global.__flags;`,
  );
  const flag = new (Vue.extend(InputFlag))({
    propsData: {
      schema: {
        param: 'Flags',
        paramName: 'Flags',
        type: 'flag',
        values: { None: 0, Low: 1, High: 2147483648 },
        defaultValue: 0,
      },
      currentValue: 0,
    },
  }).$mount();
  flag.addFlag(2147483648);
  check('flag >=2^31 stays positive', flag.value === 2147483648 && flag.hasFlag(2147483648));
  check('flag >=2^31 listed selected', flag.getSelectedFlagValues().includes(2147483648));
  flag.addFlag(1);
  flag.removeFlag(2147483648);
  check('flag >=2^31 removable', flag.value === 1);
  flag.$destroy();
}

// --- hasUnsavedChanges non-mutating / no permission grant -----------
async function testPendingNoMutation() {
  const Input = loadComponent(
    'src/components/Config/Fields/Input.vue',
    'const InputLabel = {}; const InputDescription = {}; const validateFieldValue = () => [];',
  );
  global.__Input = Input;
  const InputSelect = loadComponent('src/components/Config/Fields/InputSelect.vue', `
    const Input = global.__Input;
    const Multiselect = {}; const EnumDropdown = {};
    const mapGetters = () => ({ bots: () => [] });
  `);
  const select = new (Vue.extend(InputSelect))({
    propsData: {
      schema: {
        param: 'SteamUserPermissions',
        paramName: 'SteamUserPermissions',
        type: 'dictionary',
        key: { type: 'uint64' },
        value: { type: 'enum', values: { None: 0, Master: 3 } },
        defaultValue: {},
      },
      currentValue: {},
    },
  }).$mount();
  select.elementKey = { key: '76561198437801718', label: 'x' };
  select.elementValue = 3;
  check('pending permission counts as unsaved', select.hasPendingChange({}) === true);
  check('asking does not grant permission', Object.keys(select.value).length === 0);
  select.$destroy();

  const editor = readSource('src/components/Config/Editor.vue');
  check('editor hasPendingChanges non-mutating', editor.includes('hasPendingChanges()'));
  const botConfig = readSource('src/views/modals/BotConfig.vue');
  check(
    'BotConfig hasUnsavedChanges does not flush',
    !/hasUnsavedChanges\(\) \{[^}]*flushPending/.test(botConfig),
  );
  const xrfConfig = readSource('src/views/XRFConfig.vue');
  check(
    'XRFConfig hasUnsavedChanges does not flush',
    !/hasUnsavedChanges\(\) \{[^}]*flushPending/.test(xrfConfig),
  );
}

// --- modal close guard ----------------------------------------------
function testModalGuard() {
  let confirmAnswer = false;
  global.document = {
    addEventListener: () => {},
    removeEventListener: () => {},
    querySelector: () => null,
    activeElement: { tagName: 'BUTTON' },
  };
  global.window = {
    confirm: () => confirmAnswer,
    addEventListener: () => {},
    removeEventListener: () => {},
  };
  const pushes = [];
  Vue.prototype.$route = {
    meta: { modal: true, closeRoute: 'bots' }, params: {}, name: 'bot-config', path: '/bot/Friday/config',
  };
  Vue.prototype.$router = { push: target => pushes.push(target), replace: () => {} };
  const Modal = loadComponent('src/components/App/Modal.vue', `
    const mapGetters = () => ({ bots: () => [] });
    const clearAllDrafts = () => {};
  `);
  const page = new (Vue.extend(Modal))().$mount();
  page.$refs.modal = { hasUnsavedChanges: () => true };
  page.close();
  check('modal X/background close guarded when dirty', pushes.length === 0);
  page.onEscape({});
  check('modal Escape guarded when dirty', pushes.length === 0);
  confirmAnswer = true;
  page.close();
  check('modal close proceeds after confirm', pushes.length === 1);
  confirmAnswer = false;
  page.close(false, true);
  check('explicit cancel skips guard', pushes.length === 2);
  page.$destroy();
  delete global.document;
  delete global.window;

  const modalSource = readSource('src/components/App/Modal.vue');
  check(
    'modal arrows visible tap targets <=450px',
    modalSource.includes('@media screen and (max-width: 450px)')
    && modalSource.includes('height: 44px')
    && modalSource.includes('width: 44px'),
  );
}

// --- auth blip + storage onAuth --------------------------------------
async function testAuthAndStorage() {
  let nextStatus = 'NETWORK_ERROR';
  global.__getStatus = async () => nextStatus;
  const auth = loadModule('src/store/modules/auth.js', `
    const authenticate = () => {};
    const storage = { remove: () => {} };
    const STATUS = {
      NOT_CONNECTED: 'NOT_CONNECTED', UNAUTHORIZED: 'UNAUTHORIZED',
      AUTHENTICATED: 'AUTHENTICATED', RATE_LIMITED: 'RATE_LIMITED',
      FORBIDDEN: 'FORBIDDEN', GATEWAY_TIMEOUT: 'GATEWAY_TIMEOUT',
      NETWORK_ERROR: 'NETWORK_ERROR', NO_IPC_PASSWORD: 'NO_IPC_PASSWORD',
    };
    const getStatus = (...args) => global.__getStatus(...args);
  `, ['state', 'mutations', 'actions', 'getters']);
  const state = { password: 'x', status: 'AUTHENTICATED' };
  const commit = (name, value) => auth.mutations[name](state, value);
  await auth.actions.updateStatus({ commit, state });
  check('network blip keeps authenticated session', state.status === 'AUTHENTICATED');
  nextStatus = 'UNAUTHORIZED';
  await auth.actions.updateStatus({ commit, state });
  check('real 401 still logs out', state.status === 'UNAUTHORIZED');

  const app = readSource('src/App.vue');
  check(
    'App does not redirect to Setup on network blip',
    !app.includes('case STATUS.NETWORK_ERROR:') && !app.includes('case STATUS.GATEWAY_TIMEOUT:'),
  );

  const storageModule = loadModule('src/store/modules/storage.js', `
    const http = {
      get: async () => ({ darkMode: true, darkModeAt: 5, accent: '#123456', accentAt: 5 }),
      post: async () => {},
    };
    const storage = { get: () => undefined, set: () => true };
  `, ['state', 'mutations', 'actions', 'getters']);
  const prefState = {
    darkMode: false, darkModeAt: 0, accent: '#e86a2c', accentAt: 0,
  };
  const prefCommit = (name, value) => storageModule.mutations[name](prefState, value);
  const dispatch = name => storageModule.actions[name]({ commit: prefCommit, state: prefState, dispatch });
  await storageModule.actions.onAuth({ dispatch });
  check(
    'dark/accent fetched after login',
    prefState.darkMode === true && prefState.accent === '#123456',
  );
}

// --- detectBots race --------------------------------------------------
async function testDetectBots() {
  let resolveGet;
  global.__botsGet = () => new Promise(resolve => { resolveGet = resolve; });
  const botsModule = loadModule('src/store/modules/bots.js', `
    const http = { get: (...args) => global.__botsGet(...args) };
    class Bot { constructor(data) { this.name = data.BotName; this._fingerprint = data.BotName; } }
  `, ['state', 'mutations', 'actions', 'getters']);
  const state = { bots: {}, loaded: false };
  const commit = (name, value) => botsModule.mutations[name](state, value);
  const getters = { get bots() { return Object.values(state.bots); } };
  const context = {
    commit,
    state,
    getters,
    rootGetters: { 'auth/authenticated': true },
    dispatch: (name, payload, opts) => (name === 'updateBots'
      ? botsModule.actions.updateBots(context)
      : Promise.resolve()),
  };
  const first = botsModule.actions.updateBots(context);
  const detect = botsModule.actions.detectBots(context);
  resolveGet({ Friday: { BotName: 'Friday' } });
  check('detectBots awaits in-flight poll', (await detect) === true);
  await first;

  global.__botsGet = async () => { throw new Error('down'); };
  const state2 = { bots: {}, loaded: false };
  const context2 = {
    commit: (name, value) => botsModule.mutations[name](state2, value),
    state: state2,
    getters: { bots: [] },
    rootGetters: { 'auth/authenticated': true },
    dispatch: name => (name === 'updateBots' ? botsModule.actions.updateBots(context2) : Promise.resolve()),
  };
  check(
    'detectBots unknown (null) on fetch failure',
    (await botsModule.actions.detectBots(context2)) === null,
  );
  check(
    'home route treats unknown as bots, not welcome',
    readSource('src/router/routes.js').includes('botsDetected === null'),
  );
}

// --- MassEditor identity block + BotCopy same account -----------------
async function testMassAndCopy() {
  const storeState = Vue.observable({ bots: {} });
  Vue.prototype.$store = {
    getters: { 'bots/bot': name => storeState.bots[name], 'bots/loaded': true },
    dispatch: async () => {},
  };
  Vue.prototype.$route = {
    params: { bot: 'Friday' }, meta: { modal: true }, name: 'bot-copy', path: '/bot/Friday/copy',
  };

  const MassEditor = loadComponent('src/views/MassEditor.vue', `
    const mapGetters = () => ({
      version: () => '0.0.0', bots: () => global.__massBots || [],
      orderDisabledBotsLast: () => false, orderBotsNumeric: () => false,
    });
    const MassEditorSteps = {}; const MassEditorBots = {};
    const MassEditorValue = {}; const MassEditorCheck = {}; const MassEditorSelect = {};
    const fetchConfigSchema = async () => ({ body: { Name: {}, SteamLogin: {}, Enabled: {} } });
    const loadParameterDescriptions = async () => ({});
    const isSameConfig = () => false;
    const botCategories = [];
    const BotStatus = { DISABLED: 'disabled', FARMING: 'farming', ONLINE: 'online' };
    const stripNumericUint64Twins = config => config;
  `);
  global.__massBots = [{ name: 'Friday' }];
  Vue.prototype.$http = { get: async () => ({ Friday: { BotConfig: { Name: 'Friday', SteamLogin: 'login', Enabled: true } } }) };
  const mass = new (Vue.extend(MassEditor))().$mount();
  await tick();
  check(
    'MassEditor does not offer Name/SteamLogin',
    !mass.fields.some(field => ['Name', 'SteamLogin'].includes(field.param)),
  );
  mass.selectProperty({ param: 'Name', paramName: 'Name', defaultValue: 'x' });
  mass.selectProperty({ param: 'SteamLogin', paramName: 'SteamLogin', defaultValue: 'x' });
  check(
    'MassEditor select refuses identity fields',
    !('Name' in mass.config) && !('SteamLogin' in mass.config),
  );
  mass.updateModel([{ param: 'Name' }, { param: 'Enabled' }]);
  check(
    'MassEditor selection filters identity fields',
    mass.selectedProperties.length === 1 && mass.selectedProperties[0].param === 'Enabled',
  );
  let posted = null;
  Vue.prototype.$http = {
    get: async () => ({ Friday: { BotConfig: { Name: 'Friday', SteamLogin: 'login', Enabled: true } } }),
    post: async (url, body) => { posted = body.botConfig; },
  };
  await mass.saveConfigForBot({ Name: 'Hacked', SteamLogin: 'other', Enabled: false }, { name: 'Friday' });
  check(
    'MassEditor save never mass-writes identity',
    posted && posted.Name === 'Friday' && posted.SteamLogin === 'login' && posted.Enabled === false,
  );
  mass.$destroy();

  const BotCopy = loadComponent('src/views/modals/BotCopy.vue', `
    const mapGetters = () => ({
      displayCategories: () => false,
      bots: () => [{ name: 'Friday', config: { SteamLogin: 'login' } }],
    });
    const ConfigEditor = {};
    const botExists = () => false;
    const botNameError = () => null;
    const botCreation = { data: () => ({ creating: false, createError: '' }), methods: {} };
    const parameterDescriptions = { SteamLogin: '', SteamPassword: '' };
    const newBotCategories = [];
    const stripNumericUint64Twins = config => config;
    const botModal = { computed: { botsLoaded() { return true; } }, methods: { checkBotExists() {} } };
  `);
  storeState.bots = { Friday: { name: 'Friday', config: { Name: 'Friday', SteamLogin: 'login', SteamPassword: 'pw' } } };
  const copy = new (Vue.extend(BotCopy))().$mount();
  await tick();
  check('BotCopy warns on same Steam account', copy.sameAccountBot === 'Friday');
  copy.model.SteamLogin = 'different';
  check('BotCopy warning clears with new login', copy.sameAccountBot === null);
  check('BotCopy template shows warning', readSource('src/views/modals/BotCopy.vue').includes('bot-copy-same-account'));
  copy.$destroy();
}

// --- BotConfig dirty race + non-mutating unsaved ----------------------
async function testBotConfigDirty() {
  const storeState = Vue.observable({
    bots: { Friday: { name: 'Friday', config: {} } },
  });
  Vue.prototype.$store = {
    getters: { 'bots/bot': name => storeState.bots[name], 'bots/loaded': true },
    dispatch: async () => {},
  };
  Vue.prototype.$route = {
    params: { bot: 'Friday' }, meta: { modal: true }, name: 'bot-config', path: '/bot/Friday/config',
  };
  const BotConfig = loadComponent('src/views/modals/BotConfig.vue', `
    const mapGetters = () => ({ version: () => '0.0.0', displayCategories: () => false, bots: () => [] });
    const ConfigEditor = {}; const ConfigTabs = {};
    const fetchConfigSchema = async () => ({ body: {} });
    const loadParameterDescriptions = async () => ({});
    const downloadConfig = () => {};
    const botCategories = []; const categorySlug = name => name;
    const isSameConfig = (a, b) => JSON.stringify(a) === JSON.stringify(b);
    const botNameError = () => null;
    const configDraft = { stashDraft: () => {}, takeDraft: () => null, clearDraft: () => {}, mergeDraftModel: (m, d) => ({ ...m, ...d.model }), mergeConfigChanges: () => ({ merged: {}, conflicts: ['x'] }) };
    const stripNumericUint64Twins = config => config;
    const botModal = { computed: { botsLoaded() { return true; } }, methods: { checkBotExists() {} } };
  `);
  Vue.prototype.$http = { get: async () => ({ Friday: { BotConfig: { Enabled: true } } }) };
  const page = new (Vue.extend(BotConfig))().$mount();
  await tick();
  page.dirty = false;
  page.loading = true;
  page.onEditorChange();
  check('stale editor change during load does not dirty next bot', page.dirty === false);
  page.loading = false;
  page.onEditorChange();
  check('editor change while loaded dirties', page.dirty === true);
  page.model.Enabled = true;
  check('edited back to loaded values is clean', page.hasUnsavedChanges() === false);
  page.$refs.editor = {
    hasPendingChanges: () => true,
    flushPending: () => { throw new Error('must not flush'); },
  };
  check('pending counts without flushing', page.hasUnsavedChanges() === true);
  page.$destroy();
}

// --- log caps ----------------------------------------------------------
async function testLogCaps() {
  global.window = { __BASE_URL__: 'http://localhost/' };
  global.document = {
    hidden: true,
    addEventListener: () => {},
    removeEventListener: () => {},
  };
  global.WebSocket = class { close() { this.closed = true; } };
  const Log = loadComponent('src/components/XRF/Log.vue', `
    const mapGetters = () => ({
      password: () => null, count: () => 50,
      logInformation: () => 0, logTimestamp: () => 'timeOnlyLocale',
    });
    const downloadLog = () => ({ downloaded: 0 });
  `);
  const log = new (Vue.extend(Log))().$mount();
  for (let i = 0; i < 2500; i += 1) {
    log.onMessage({ data: JSON.stringify({ Result: `line ${i}` }) });
  }
  check('log pending capped while hidden', log.pendingLines.length <= 2000);
  global.document.hidden = false;
  log.flushPending();
  check('log flush caps stored lines', log.log.length <= 2000);
  log.renderStart = 0;
  log.renderEnd = 650;
  log.$refs.terminal = { scrollHeight: 40000, scrollTop: 39000, clientHeight: 500 };
  log.expandWindowDown();
  check('log window-down hard capped', log.renderEnd - log.renderStart <= 700);
  log.followTail = false;
  log.renderStart = 0;
  log.renderEnd = log.log.length;
  log.pendingLines = ['new line'];
  log.flushPending();
  check('log window capped while reading older lines', log.renderEnd - log.renderStart <= 700);
  log.$destroy();
  delete global.window;
  delete global.document;
  delete global.WebSocket;
}

// --- minors: delete name, BotInput, fingerprint, contrast, sources ----
function testMinors() {
  const storeState = { bots: { Friday: { name: 'Friday', viewableName: 'Nickname' } } };
  Vue.prototype.$store = { getters: { 'bots/bot': name => storeState.bots[name] } };
  Vue.prototype.$route = { params: { bot: 'Friday' } };
  const BotDelete = loadComponent('src/views/modals/BotDelete.vue', `
    const delay = async () => {};
    const escapeHtml = text => text;
    const botModal = { methods: { checkBotExists() {} } };
  `);
  const del = new (Vue.extend(BotDelete))().$mount();
  del.confirmationText = 'Nickname';
  check('delete does not confirm by nickname', del.confirmed === false);
  del.confirmationText = 'Friday';
  check('delete confirms by real name', del.confirmed === true);
  del.$destroy();

  const botInput = readSource('src/views/modals/BotInput.vue');
  check(
    'BotInput Enter scoped to input',
    botInput.includes('@keydown.enter="submit"')
    && !botInput.includes("document.addEventListener('keydown'"),
  );
  check(
    'no router.back() calls remain',
    !['src/views/modals/BotInput.vue', 'src/views/modals/PasswordHash.vue',
      'src/views/modals/PasswordEncrypt.vue']
      .some(file => readSource(file).includes('$router.back()')),
  );
  check(
    'hash cancel stays in panel',
    readSource('src/views/modals/PasswordHash.vue').includes("push({ name: 'config' })"),
  );
  check(
    'encrypt cancel stays in panel',
    readSource('src/views/modals/PasswordEncrypt.vue').includes("push({ name: 'bot-config'"),
  );
  check(
    'Save Config does not reload',
    !readSource('src/views/UIConfig.vue').includes('location.reload')
    && !readSource('src/views/Config.vue').includes('location.reload'),
  );

  const botModel = readSource('src/models/Bot.js');
  check(
    'poll fingerprint avoids JSON.stringify config',
    !botModel.includes('JSON.stringify(data)') && botModel.includes('fingerprintOf'),
  );

  const editor = readSource('src/components/Config/Editor.vue');
  check(
    'editor groups fields once per schema',
    editor.includes('groupedFields()') && !editor.includes('categoryFields(category.name)'),
  );

  // Light contrast AA against the three light surfaces.
  const app = readSource('src/App.vue');
  const luminance = hex => {
    const channels = [1, 3, 5].map(offset => parseInt(hex.slice(offset, offset + 2), 16) / 255)
      .map(value => ((value <= 0.03928) ? value / 12.92 : ((value + 0.055) / 1.055) ** 2.4));
    return 0.2126 * channels[0] + 0.7152 * channels[1] + 0.0722 * channels[2];
  };
  const ratio = (fg, bg) => {
    const a = luminance(fg);
    const b = luminance(bg);
    return (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05);
  };
  ['--color-text-secondary', '--color-text-disabled', '--color-text-info'].forEach(variable => {
    const hex = app.match(new RegExp(`${variable}: (#[0-9a-f]{6});`))[1];
    const worst = Math.min(...['#f4efe6', '#fffdf8', '#efe9db'].map(bg => ratio(hex, bg)));
    check(`light ${variable} contrast AA (${worst.toFixed(2)}:1)`, worst >= 4.5);
  });
}

async function main() {
  testHttpTimeouts();
  testStorageGuards();
  testValidatorAndSameConfig();
  await testFields();
  await testPendingNoMutation();
  testModalGuard();
  await testAuthAndStorage();
  await testDetectBots();
  await testMassAndCopy();
  await testBotConfigDirty();
  await testLogCaps();
  testMinors();
  if (failures) {
    console.error(`${failures} check(s) failed`);
    process.exit(1);
  }
  console.log('All panel audit-5 checks passed');
}

main().catch(err => {
  console.error(err);
  process.exit(1);
});

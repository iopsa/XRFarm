// Regression checks for the audit-6 panel batch:
// - global save in-flight snapshot/dirty, whole-config conflict
//   detection (another tab must not be silently overwritten);
// - BotInput type mismatch never submits or starts;
// - composite flag (All) math, label/control association;
// - malformed bot payload isolation, log disconnect status/retry;
// - schema minimum/maximum/validValues/maxItems enforcement;
// - minors: clear terminal, empty-field default, dropdown clip,
//   InputTag edges, MassEditor filtered select-all + SteamPassword
//   mass-assign confirm, farming totals, BGR parsing, IP-ban
//   remove-all confirm, footer pill on login, modal accessible
//   name, font scaling, custom accent contrast, reduced motion,
//   bundle budget.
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
Vue.prototype.$route = { name: 'config', params: {} };
Vue.prototype.$router = { push: () => {}, replace: () => {} };
Vue.prototype.$i18n = { locale: 'en' };

const deepEqual = (a, b) => JSON.stringify(a) === JSON.stringify(b);
global.__deepEqual = deepEqual;

// --- Flags ---------------------------------------------------------
function testFlags() {
  const flags = loadModule('src/utils/flags.js', '', [
    'hasFlagValue', 'addFlagValue', 'removeFlagValue', 'selectedFlagEntries',
  ]);
  check('flag All not present with one bit', !flags.hasFlagValue(1, 15));
  check('flag All present with all bits', flags.hasFlagValue(15, 15));
  check('flag add All from 1 sets missing bits only', flags.addFlagValue(1, 15) === 15);
  check('flag add All from 0', flags.addFlagValue(0, 15) === 15);
  check('flag add bit inside All is no-op', flags.addFlagValue(15, 4) === 15);
  check('flag remove All clears its bits, keeps others', flags.removeFlagValue(31, 15) === 16);
  check('flag remove one bit from All', flags.removeFlagValue(15, 4) === 11);
  check(
    'flag >= 2^31 add/has/remove',
    flags.hasFlagValue(flags.addFlagValue(1, 2147483648), 2147483648)
    && flags.removeFlagValue(2147483649, 2147483648) === 1,
  );
  const values = {
    None: 0, Time: 1, Process: 2, Level: 4, Logger: 8, All: 15,
  };
  const names = flags.selectedFlagEntries(values, 15).map(entry => entry.name);
  check('flag summary lists All once', names.length === 1 && names[0] === 'All');
  const partial = flags.selectedFlagEntries(values, 7).map(entry => entry.name).sort();
  check('flag summary partial lists bits', partial.join(',') === 'Level,Process,Time');
}

// --- Validator / schema constraints --------------------------------
function testValidator() {
  const validator = loadModule('src/utils/validator.js', '', ['validateFieldValue', 'default']);
  const { validateFieldValue } = validator;
  global.__validateFieldValue = validateFieldValue;
  check('schema minimum enforced', validateFieldValue(0, { type: 'uint32', minimum: 1 }).length > 0);
  check('schema maximum enforced', validateFieldValue(99, { type: 'uint32', maximum: 10 }).length > 0);
  check('schema min/max in range ok', validateFieldValue(5, { type: 'uint32', minimum: 1, maximum: 10 }).length === 0);
  check('type range still enforced', validateFieldValue(300, { type: 'byte', maximum: 1000 }).length > 0);
  check('validValues enforced (number)', validateFieldValue(3, { type: 'uint32', validValues: [1, 2] }).length > 0);
  check('validValues enforced (string)', validateFieldValue('x', { type: 'string', validValues: ['a', 'b'] }).length > 0);
  check('validValues ok', validateFieldValue('a', { type: 'string', validValues: ['a', 'b'] }).length === 0);
  check(
    'validValues uint64 string/number twin',
    validateFieldValue('123', { type: 'uint64', validValues: [123] }).length === 0,
  );
  check(
    'maxItems enforced',
    validateFieldValue([1, 2, 3], { type: 'list', maxItems: 2, values: { type: 'uint32' } }).length > 0,
  );
  check(
    'element minimum enforced',
    validateFieldValue([0], { type: 'hashSet', values: { type: 'uint32', minimum: 1 } }).length > 0,
  );
  check(
    'dictionary value validValues enforced',
    validateFieldValue({ a: 9 }, {
      type: 'dictionary', key: { type: 'string' }, value: { type: 'uint32', validValues: [1] },
    }).length > 0,
  );
  check(
    'uint64 schema maximum enforced',
    validateFieldValue('9999999999999999999', { type: 'uint64', maximum: '100' }).length > 0,
  );
  const schemaSource = readSource('src/utils/fetchConfigSchema.js');
  check(
    'nested element constraints carried through schema',
    schemaSource.includes('resolvePassthrough(schema.items'),
  );
  const editor = readSource('src/components/Config/Editor.vue');
  check('editor blocks save on validateFieldValue', editor.includes('validateFieldValue(value, field)'));
}

// --- Accent contrast -------------------------------------------------
function testAccent() {
  const accent = loadModule('src/utils/accentContrast.js', '', [
    'accentTextColors', 'contrastRatio', 'parseHexColor',
  ]);
  const light = [0xff, 0xfd, 0xf8];
  const dark = [0x2e, 0x2e, 0x2e];
  ['#ffffff', '#ffff00', '#e86a2c', '#000000', '#123456', 'not-a-color', null].forEach(value => {
    const colors = accent.accentTextColors(value);
    const lightRgb = accent.parseHexColor(colors.light);
    const darkRgb = accent.parseHexColor(colors.dark);
    check(`accent ${value} text AA on light`, accent.contrastRatio(lightRgb, light) >= 4.5);
    check(`accent ${value} text AA on dark`, accent.contrastRatio(darkRgb, dark) >= 4.5);
    check(`accent ${value} rgb channels numeric`, !colors.rgb.includes('NaN'));
  });
}

// --- Global save snapshot + conflict ---------------------------------
async function testGlobalSave() {
  const isSame = loadModule(
    'src/utils/isSameConfig.js',
    'const isEqual = global.__deepEqual;',
    ['default'],
  ).default;
  global.__isSameConfig = isSame;
  const stubs = `
    const mapGetters = () => ({});
    const ConfigEditor = {};
    const loadParameterDescriptions = async () => ({});
    const fetchConfigSchema = async () => ({ body: {} });
    const downloadConfig = () => {};
    const asfCategories = [];
    const isSameConfig = global.__isSameConfig;
    const configDraft = { stashDraft: global.__stashDraft, takeDraft: () => null, clearDraft: () => {}, mergeDraftModel: (m, d) => ({ ...m, ...d.model }), mergeConfigChanges: () => ({ merged: {}, conflicts: ['x'] }) };
    const stripNumericUint64Twins = config => ({ ...config });
  `;
  let stashed = null;
  global.__stashDraft = (key, model) => { stashed = { key, model: { ...model } }; };
  const component = loadComponent('src/views/XRFConfig.vue', stubs);

  function makeVm(serverConfig) {
    const vm = new Vue(component);
    vm.isLoaded = true;
    vm.loading = false;
    vm.model = { ...serverConfig };
    vm.loadedSnapshot = JSON.stringify(serverConfig);
    vm.dirty = false;
    vm.$refs.editor = { flushPending: () => true, isValid: true };
    vm.posts = [];
    vm.errors = [];
    vm.$error = message => vm.errors.push(message);
    vm.$info = () => {};
    vm.$router = { push: () => {} };
    vm.$http = {
      get: async () => ({ GlobalConfig: { ...serverConfig } }),
      post: async (url, body) => {
        vm.posts.push(body);
        // Edit while the post is in flight.
        vm.model.B = 99;
      },
    };
    return vm;
  }

  // In-flight edit: post carries the snapshot, later edit stays dirty.
  const vm = makeVm({ A: 1, B: 2 });
  vm.model.A = 10;
  vm.dirty = true;
  const result = await vm.onSave();
  check(
    'global save posts snapshot not in-flight edit',
    result === 'saved' && vm.posts.length === 1
    && vm.posts[0].globalConfig.A === 10 && vm.posts[0].globalConfig.B === 2,
  );
  check('global in-flight edit stays dirty', vm.dirty === true);
  check('global in-flight edit stashed for restart', !!stashed && stashed.model.B === 99);
  check(
    'global snapshot is the posted model',
    JSON.parse(vm.loadedSnapshot).B === 2,
  );
  vm.$destroy();

  // Conflict: server changed since load, our edit must not post.
  const conflict = makeVm({ A: 5, B: 2 });
  conflict.model = { A: 10, B: 2 };
  conflict.loadedSnapshot = JSON.stringify({ A: 1, B: 2 });
  conflict.dirty = true;
  const conflictResult = await conflict.onSave();
  check(
    'global conflict refuses to overwrite',
    conflictResult === 'failed' && conflict.posts.length === 0
    && conflict.errors.some(message => message.includes('config-conflict')),
  );
  check('global conflict keeps edits dirty', conflict.dirty === true);
  conflict.$destroy();

  const botConfig = readSource('src/views/modals/BotConfig.vue');
  check('bot config conflict detection present', botConfig.includes("this.$t('config-conflict')"));
}

// --- BotInput mismatch ------------------------------------------------
async function testBotInput() {
  const stubs = `
    const getUserInputType = id => ({ 0: 'None', 3: 'SteamGuard', 5: 'TwoFactorAuthentication' })[id];
    const botModal = {};
  `;
  const component = loadComponent('src/views/modals/BotInput.vue', stubs);
  Vue.prototype.$route = { params: { bot: 'Friday', type: 'SteamGuard' } };
  const bot = { name: 'Friday', requiredInput: 5 };
  Vue.prototype.$store = { getters: { 'bots/bot': () => bot } };
  const vm = new Vue(component);
  vm.code = '12345';
  vm.$route = { params: { bot: 'Friday', type: 'SteamGuard' } };
  const calls = [];
  vm.$http = {
    post: async () => calls.push('post'),
    botAction: async () => calls.push('start'),
  };
  vm.$store = { getters: { 'bots/bot': () => bot }, dispatch: async () => calls.push('dispatch') };
  vm.$router = { push: () => calls.push('push'), replace: () => {} };
  const errors = [];
  vm.$error = message => errors.push(message);
  await vm.submit();
  check(
    'BotInput mismatch does not submit/start',
    calls.length === 0 && errors.some(message => message.includes('input-type-mismatch')),
  );

  vm.$route = { params: { bot: 'Friday', type: 'TwoFactorAuthentication' } };
  // $route is reactive in the real app; force computed refresh here.
  Object.values(vm._computedWatchers).forEach(watcher => { watcher.dirty = true; });
  await vm.submit();
  check(`BotInput match submits then starts (${calls.join(',')}; ${errors.join('|')})`, calls.join(',') === 'post,start,dispatch,push');
  vm.$destroy();
}

// --- Malformed bot / farming totals -----------------------------------
function testBotModel() {
  Vue.i18n = { translate: key => key, locale: 'en' };
  const stubs = "const store = { getters: { 'settings/nicknames': false, 'xrf/currencyCodes': {} } };";
  const { Bot } = loadModule('src/models/Bot.js', stubs, ['Bot', 'BotStatus']);
  const bot = new Bot({ BotName: 'Broken' });
  check(
    'malformed bot payload does not throw',
    bot.name === 'Broken' && bot.gamesToFarm.length === 0 && bot.cardsRemaining === 0
    && bot.timeRemainingSeconds === 0 && bot.status === 'disabled',
  );
  const bot2 = new Bot({
    BotName: 'Odd',
    KeepRunning: true,
    IsConnectedAndLoggedOn: true,
    CardsFarmer: {
      Paused: false,
      GamesToFarm: [null, { AppID: 1, CardsRemaining: 'x' }, { AppID: 2, CardsRemaining: 3 }],
      TimeRemaining: 'garbage',
      CurrentGamesFarming: 'nope',
      CurrentGamesPlaying: null,
    },
  });
  check(
    'malformed CardsFarmer fields normalized',
    bot2.gamesToFarm.length === 2 && bot2.cardsRemaining === 3
    && bot2.currentGamesFarming.length === 0 && bot2.timeRemainingSeconds === 0,
  );

  const botsSource = readSource('src/store/modules/bots.js');
  check(
    'poll isolates malformed bot entries',
    botsSource.includes('Skipping malformed bot payload')
    && botsSource.includes('malformed bot payload'),
  );

  const { getters } = loadModule(
    'src/store/modules/bots.js',
    'const http = {}; class Bot {}',
    ['getters'],
  );
  const farming = {
    status: 'farming', gamesToFarm: [1, 2], cardsRemaining: 5, timeRemainingSeconds: 100,
  };
  const paused = {
    status: 'online', gamesToFarm: [1, 2, 3], cardsRemaining: 50, timeRemainingSeconds: 9999,
  };
  const fakeGetters = { bots: [farming, paused] };
  check(
    'farming totals exclude non-farming bots',
    getters.gamesRemaining(null, fakeGetters) === 2
    && getters.cardsRemaining(null, fakeGetters) === 5
    && getters.timeRemaining(null, fakeGetters) === 100,
  );
  check(
    'farming time with no bots is 0',
    getters.timeRemaining(null, { bots: [] }) === 0,
  );
}

// --- Bot card stays avatar + status (no small game thumbnail) --------
function testBotCard() {
  const cardSource = readSource('src/components/Bot/Card.vue');
  check(
    'bot card has no current-game thumbnail row',
    !cardSource.includes('bot__game')
    && !cardSource.includes('primaryGame')
    && !cardSource.includes('currentGamesFarming')
    && !cardSource.includes('currentGamesPlaying'),
  );
  check(
    'bot card keeps avatar and status chip',
    cardSource.includes('bot__avatar') && cardSource.includes('bot__chip'),
  );
}

// --- Log disconnect / retry -------------------------------------------
async function testLog() {
  const stubs = `
    const mapGetters = () => ({});
    const downloadLog = () => ({ downloaded: 0 });
  `;
  const component = loadComponent('src/components/XRF/Log.vue', stubs);
  // Avoid created() opening a real socket.
  const { methods } = component;
  const ctx = {
    destroyed: false,
    reconnectDelay: 8000,
    reconnectTimer: null,
    connectionState: 'connected',
    $store: { dispatch: () => {} },
    $t: key => key,
    stopHeartbeat() {},
    closeSocket() { this.closed = true; },
    connect() { this.connected = true; this.connectionState = 'connecting'; },
  };
  methods.onClose.call(ctx, { code: 1006 });
  check('log disconnect sets status', ctx.connectionState === 'disconnected');
  check('log disconnect schedules reconnect', !!ctx.reconnectTimer);
  methods.retryNow.call(ctx);
  check(
    'log retry reconnects immediately',
    ctx.closed === true && ctx.connected === true && ctx.reconnectDelay === 1000,
  );
  const authCtx = { ...ctx, connectionState: 'connected', reconnectTimer: null };
  methods.onClose.call(authCtx, { code: 4401 });
  check(
    'log auth rejection status, no retry loop',
    authCtx.connectionState === 'auth-error' && !authCtx.reconnectTimer,
  );
  clearTimeout(ctx.reconnectTimer);
  const source = readSource('src/components/XRF/Log.vue');
  check(
    'log status + retry rendered',
    source.includes('log-status') && source.includes("$t('log-retry')"),
  );
  // Auto-load: the live stream sends only new lines and events
  // are sparse, so a fresh pane must load the latest history
  // page on creation instead of sitting empty under "Live".
  global.window = { __BASE_URL__: 'http://localhost/' };
  global.WebSocket = class { close() { this.closed = true; } };
  const AutoLog = loadComponent('src/components/XRF/Log.vue', `
    const mapGetters = () => ({
      password: () => 'x', count: () => 50,
      logInformation: () => 0, logTimestamp: () => 'timeOnlyLocale',
    });
    const downloadLog = () => ({ downloaded: 0 });
  `);
  Vue.prototype.$http = {
    get: async () => ({
      TotalLines: 2,
      Content: [
        '2026-12-20 14:53:29|XRFarm|Info|XRFarm|Bot Main started',
        '2026-12-20 14:53:41|XRFarm|Info|XRFarm|Bot Tuesday started',
      ],
    }),
  };
  const autoLog = new (Vue.extend(AutoLog))().$mount();
  await new Promise(resolve => { setTimeout(resolve, 20); });
  check(
    'log auto-loads latest history on open',
    autoLog.log.length === 2 && autoLog.initialized && autoLog.followTail
      && autoLog.renderEnd === 2,
  );
  autoLog.$destroy();
  delete Vue.prototype.$http;
  delete global.window;
  delete global.WebSocket;
}

// --- Minors -------------------------------------------------------------
async function testMinors() {
  // Clear terminal
  const commands = loadComponent('src/views/Commands.vue', `
    const mapGetters = () => ({});
    const storage = { remove: () => {} };
    const getSelectedText = () => '';
    const commandsList = [];
    const isSensitiveCommand = () => false;
    const maskCommand = command => command;
  `);
  const ctx = { log: [{ type: 'in' }], commandHistory: { clear() {} }, $t: key => key };
  const cleared = await commands.methods.executeCommand.call(ctx, 'clear');
  check(
    'clear terminal returns string, empties log',
    cleared === '' && ctx.log.length === 0 && cleared.trim() === '',
  );

  // Empty field default
  const inputString = loadComponent(
    'src/components/Config/Fields/InputString.vue',
    'const Input = {};',
  );
  const stringCtx = { value: '', defaultValue: 'fallback', schema: {} };
  inputString.methods.onBlur.call(stringCtx);
  check('empty string field stays empty, not default', stringCtx.value === '');
  const nullableCtx = { value: '', defaultValue: 'fallback', schema: { nullable: true } };
  inputString.methods.onBlur.call(nullableCtx);
  check('empty nullable string field becomes null', nullableCtx.value === null);
  const inputNumber = loadComponent(
    'src/components/Config/Fields/InputNumber.vue',
    'const Input = {};',
  );
  const numberCtx = { value: '', defaultValue: 7, schema: {} };
  inputNumber.methods.onBlur.call(numberCtx);
  check('empty number field stays empty for validation', numberCtx.value === '');

  // InputTag edges
  const inputTag = loadComponent('src/components/Config/Fields/InputTag.vue', `
    const Input = {};
    const validateFieldValue = global.__validateFieldValue;
  `);
  const tagCtx = {
    value: [],
    element: '5',
    schema: { type: 'hashSet', values: { type: 'byte' } },
    isNumber: inputTag.computed.isNumber.call({ schema: { values: { type: 'byte' } } }),
    isString: false,
  };
  tagCtx.pendingElement = () => inputTag.methods.pendingElement.call(tagCtx);
  Object.defineProperty(tagCtx, 'hasErrors', {
    get() { return inputTag.computed.errors.call(tagCtx).length > 0; },
  });
  tagCtx.addElement = () => inputTag.methods.addElement.call(tagCtx);
  tagCtx.addElement();
  check('byte tag stored as number', tagCtx.value.length === 1 && tagCtx.value[0] === 5);
  tagCtx.element = '300';
  check('byte tag over range flagged', tagCtx.hasErrors === true);
  const pasteCtx = {
    value: [],
    element: '',
    schema: { type: 'hashSet', values: { type: 'uint32' }, maxItems: 2 },
    isNumber: true,
    isString: false,
  };
  pasteCtx.pendingElement = () => inputTag.methods.pendingElement.call(pasteCtx);
  Object.defineProperty(pasteCtx, 'hasErrors', {
    get() { return inputTag.computed.errors.call(pasteCtx).length > 0; },
  });
  pasteCtx.addElement = () => inputTag.methods.addElement.call(pasteCtx);
  let prevented = false;
  inputTag.methods.onPaste.call(pasteCtx, {
    clipboardData: { getData: () => '10, 20, 30' },
    preventDefault: () => { prevented = true; },
  });
  check(
    'tag paste splits and respects maxItems',
    prevented && pasteCtx.value.join(',') === '10,20',
  );

  // MassEditor filtered select-all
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
  const bots = [{ name: 'A' }, { name: 'B' }, { name: 'C' }];
  const massCtx = { bots, selectedBots: [bots[2]] };
  mass.methods.selectAllBots.call(massCtx, [bots[0], bots[1]]);
  check(
    'mass select-all scoped to filter, keeps outside selection',
    massCtx.selectedBots.map(bot => bot.name).join(',') === 'C,A,B',
  );
  mass.methods.deselectAllBots.call(massCtx, [bots[0], bots[1]]);
  check(
    'mass deselect scoped to filter',
    massCtx.selectedBots.map(bot => bot.name).join(',') === 'C',
  );
  const massSource = readSource('src/views/MassEditor.vue');
  check(
    'SteamPassword mass assign confirms',
    massSource.includes('mass-editor-password-confirm'),
  );

  // BGR parsing
  const bgr = loadComponent('src/components/BGR/Input.vue', '');
  const bgrCtx = { userDelimiter: '' };
  bgrCtx.detectKeyNamePair = line => bgr.methods.detectKeyNamePair.call(bgrCtx, line);
  const parse = lines => bgr.methods.parseKeys.call(bgrCtx, lines);
  check(
    'BGR lowercase key normalized',
    parse(['aaaaa-bbbbb-ccccc'])['AAAAA-BBBBB-CCCCC'] === 'AAAAA-BBBBB-CCCCC',
  );
  check(
    'BGR name before key with colon',
    parse(['Turbo Pug: AAAAA-BBBBB-CCCC0'])['AAAAA-BBBBB-CCCC0'] === 'Turbo Pug',
  );
  check(
    'BGR key tab name',
    parse(['AAAAA-BBBBB-CCCC1\tBad Rats'])['AAAAA-BBBBB-CCCC1'] === 'Bad Rats',
  );
  const paired = parse(['AAAAA-BBBBB-CCCC2', 'Game One', 'AAAAA-BBBBB-CCCC3', 'Game Two']);
  check(
    'BGR key/name line pairs consumed once',
    paired['AAAAA-BBBBB-CCCC2'] === 'Game One' && paired['AAAAA-BBBBB-CCCC3'] === 'Game Two'
    && Object.keys(paired).length === 2,
  );
  const nameFirst = parse(['Game One', 'AAAAA-BBBBB-CCCC2']);
  check('BGR name-first pairing', nameFirst['AAAAA-BBBBB-CCCC2'] === 'Game One');
  check(
    'BGR duplicate key keeps first name',
    parse(['First: AAAAA-BBBBB-CCCC2', 'Second: AAAAA-BBBBB-CCCC2'])['AAAAA-BBBBB-CCCC2'] === 'First',
  );
  check(
    'BGR no key inside longer word',
    Object.keys(parse(['AAAAAAAAAA-BBBBB-CCCCC'])).length === 0,
  );

  // IP bans remove-all confirm
  const bans = loadComponent('src/views/XRFBans.vue', 'const copy = async () => {};');
  let deleted = 0;
  const banCtx = {
    removing: false,
    removingAll: false,
    bannedIps: ['1.2.3.4', '5.6.7.8'],
    $t: key => key,
    $success: () => {},
    $error: () => {},
    $http: { del: async () => { deleted += 1; } },
    refresh: () => {},
  };
  global.window = { confirm: () => false };
  await bans.methods.removeBan.call(banCtx);
  check('IP bans remove-all cancelled by confirm', deleted === 0);
  global.window = { confirm: () => true };
  await bans.methods.removeBan.call(banCtx);
  check('IP bans remove-all proceeds after confirm', deleted === 1);
  delete global.window;

  // Source-level minors
  const footer = readSource('src/components/App/Footer.vue');
  check(
    'footer version pill hidden when logged out',
    footer.includes('<footer v-if="authenticated && version && buildVariant" class="footer footer--version">'),
  );
  const modal = readSource('src/components/App/Modal.vue');
  check('modal has accessible name', modal.includes(':aria-label="dialogLabel"'));
  const app = readSource('src/App.vue');
  check(
    'font scaling uses percentages',
    app.includes('font-size: 100%') && app.includes('font-size: 87.5%')
    && !app.includes('font-size: 16px'),
  );
  check(
    'reduced motion panel-wide',
    app.includes('@media (prefers-reduced-motion: reduce)')
    && app.includes('animation-iteration-count: 1 !important'),
  );
  check(
    'dot-grid locked strength/radius unchanged',
    app.includes('rgba(var(--accent-rgb), 0.30)') && app.includes('140px'),
  );
  const dropdown = readSource('src/components/Config/Fields/EnumDropdown.vue');
  check(
    'dropdown menu height capped to viewport space',
    dropdown.includes('maxHeight') && dropdown.includes('spaceBelow'),
  );
  const label = readSource('src/components/Config/Fields/InputLabel.vue');
  check(
    'label buttons are siblings, not nested',
    label.includes('<div class="form-item__label">') && label.includes(':for="field"'),
  );
  const input = readSource('src/components/Config/Fields/Input.vue');
  check('control ids unique per field instance', input.includes('controlId()'));
  const prod = readSource('webpack/config.prod.js');
  check(
    'bundle budget enforced as error',
    prod.includes("hints: 'error'") && prod.includes('maxEntrypointSize'),
  );
}

async function main() {
  testFlags();
  testValidator();
  testAccent();
  await testGlobalSave();
  await testBotInput();
  testBotModel();
  testBotCard();
  await testLog();
  await testMinors();
  if (failures) {
    console.error(`${failures} check(s) failed`);
    process.exit(1);
  }
  console.log('All panel audit-6 checks passed');
}

main().catch(err => {
  console.error(err);
  process.exit(1);
});

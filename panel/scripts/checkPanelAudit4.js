// Regression checks for the audit-4 panel batch:
// - deep-link race: BotConfig/BotCopy/BotBGR created before the
//   first bots poll must load when the bot arrives;
// - BGR identity: a failed load after an arrow switch must clear
//   the previous bot's key counts and Reset must not delete the
//   new bot's keys; Escape steps back from BGR confirm states;
// - Modal Escape: an open dropdown/confirm owns the press, the
//   modal (and unsaved edits) survive;
// - terminal masking: encrypt/hash (and !-prefixed forms) are
//   masked like redeem, so secrets stay out of echo/history;
// - render caps: BGR keys and log scroll-up window stay bounded.
const fs = require('fs');
const path = require('path');
const Vue = require('vue');
const VueRouter = require('vue-router');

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

function loadComponent(relativePath, stubs) {
  const source = fs.readFileSync(path.join(__dirname, '..', relativePath), 'utf8');
  const script = source.match(/<script>([\s\S]*?)<\/script>/)[1]
    .replace(/^.*import .*$/gm, '')
    .replace('export default', 'module.exports =');
  const moduleShim = { exports: {} };
  // eslint-disable-next-line no-new-func
  new Function('module', 'Vue', `${stubs}\n${script}`)(moduleShim, Vue);
  const component = moduleShim.exports;
  component.render = h => h('div');
  return component;
}

function readSource(relativePath) {
  return fs.readFileSync(path.join(__dirname, '..', relativePath), 'utf8');
}

const tick = () => new Promise(resolve => { setTimeout(resolve, 30); });

// Shared reactive store stand-in: bots arrive after mount, like
// the first poll landing after a deep link.
const storeState = Vue.observable({ bots: {} });
Vue.prototype.$store = {
  getters: {
    'bots/bot': name => storeState.bots[name],
    'bots/loaded': true,
  },
  dispatch: async () => {},
};
Vue.prototype.$t = key => key;
Vue.prototype.$i18n = { locale: 'en' };
Vue.prototype.$error = () => {};
Vue.prototype.$info = () => {};
Vue.prototype.$success = () => {};
const route = Vue.observable({
  params: { bot: 'Friday' }, meta: { modal: true }, name: 'bot-config', path: '/bots/Friday/config',
});
Vue.prototype.$route = route;
const routerPushes = [];
Vue.prototype.$router = { push: target => routerPushes.push(target), replace: () => {} };

const botModalStub = 'const botModal = { computed: { botsLoaded() { return true; } }, methods: { checkBotExists() {} } };';

async function testBotConfigDeepLink() {
  storeState.bots = {};
  route.params.bot = 'Friday';
  const BotConfig = loadComponent('src/views/modals/BotConfig.vue', `
    const mapGetters = () => ({ version: () => '0.0.0', displayCategories: () => false, bots: () => [] });
    const ConfigEditor = {}; const ConfigTabs = {};
    const fetchConfigSchema = async () => ({ body: {} });
    const loadParameterDescriptions = async () => ({});
    const downloadConfig = () => {};
    const botCategories = []; const categorySlug = name => name;
    const isSameConfig = () => true;
    const botNameError = () => null;
    const configDraft = { stashDraft: () => {}, takeDraft: () => null, clearDraft: () => {}, mergeDraftModel: (m, d) => ({ ...m, ...d.model }), mergeConfigChanges: () => ({ merged: {}, conflicts: ['x'] }) };
    const stripNumericUint64Twins = config => config;
    ${botModalStub}
  `);
  Vue.prototype.$http = { get: async () => ({ Friday: { BotConfig: { Enabled: true } } }) };
  const page = new (Vue.extend(BotConfig))().$mount();
  await tick();
  check('BotConfig waits without bot', page.loadedBotName === null && !page.loading);
  storeState.bots = { Friday: { name: 'Friday', config: {} } };
  await tick();
  check('BotConfig loads when bot arrives after mount', page.loadedBotName === 'Friday' && page.model.Enabled === true);
  page.$destroy();
}

async function testBotCopyDeepLink() {
  storeState.bots = {};
  route.params.bot = 'Friday';
  const BotCopy = loadComponent('src/views/modals/BotCopy.vue', `
    const mapGetters = () => ({ displayCategories: () => false, bots: () => [] });
    const ConfigEditor = {};
    const botExists = () => false;
    const botNameError = () => null;
    const botCreation = { data: () => ({ creating: false }), methods: {} };
    const parameterDescriptions = { SteamLogin: '', SteamPassword: '' };
    const newBotCategories = [];
    const stripNumericUint64Twins = config => config;
    ${botModalStub}
  `);
  const page = new (Vue.extend(BotCopy))().$mount();
  await tick();
  check('BotCopy waits without bot', page.sourceBotName === null);
  storeState.bots = { Friday: { name: 'Friday', config: { Name: 'Friday', SteamLogin: 'login', Enabled: true } } };
  await tick();
  check(
    'BotCopy loads source when bot arrives after mount',
    page.sourceBotName === 'Friday' && page.model.SteamLogin === 'login' && !page.model.Name,
  );
  page.$destroy();
}

async function testBotBgrIdentity() {
  storeState.bots = {};
  route.params.bot = 'Friday';
  const deleted = [];
  const BotBgr = loadComponent('src/views/modals/BotBGR.vue', `
    const BgrCheck = {}; const BgrInput = {}; const BgrReset = {};
    const BgrStatus = {}; const BgrSummary = {};
    ${botModalStub}
  `);
  Vue.prototype.$http = {
    get: async url => {
      if (url.includes('Friday')) return { Friday: { UnusedKeys: { 'AAAAA-BBBBB-CCCCC': 'Game' }, UsedKeys: {} } };
      throw new Error('load failed');
    },
    del: async url => { deleted.push(url); },
    post: async () => ({}),
  };
  const page = new (Vue.extend(BotBgr))().$mount();
  await tick();
  storeState.bots = {
    Friday: { name: 'Friday', bgrCount: 1 },
    Monday: { name: 'Monday', bgrCount: 0 },
  };
  await tick();
  check(
    'BotBGR loads when bot arrives after mount',
    page.loadedBotName === 'Friday' && Object.keys(page.unusedKeys).length === 1,
  );

  // Arrow-switch to Monday; its load fails. Friday's counts must
  // not stay on screen, and Reset must not delete Monday's keys.
  route.params.bot = 'Monday';
  await tick();
  check(
    'BotBGR clears stale counts after failed switch load',
    page.loadedBotName === null && Object.keys(page.unusedKeys).length === 0 && !page.isLoadedForBot,
  );
  page.showReset();
  check('BotBGR Reset unreachable without identity', page.state === 'input');
  await page.onReset();
  check('BotBGR Reset deletes nothing without identity', deleted.length === 0);

  page.state = 'reset';
  check('BotBGR Escape steps back from confirm', page.onEscape() === true && page.state === 'input');
  check('BotBGR Escape unhandled at input', page.onEscape() === false);
  page.$destroy();
}

function testModalEscape() {
  let openLayer = null;
  global.document = {
    addEventListener: () => {},
    removeEventListener: () => {},
    querySelector: () => openLayer,
    activeElement: { tagName: 'BUTTON' },
  };
  const Modal = loadComponent('src/components/App/Modal.vue', `
    const mapGetters = () => ({ bots: () => [] });
    const clearAllDrafts = () => {};
  `);
  route.meta = { modal: true, closeRoute: 'bots' };
  const page = new (Vue.extend(Modal))().$mount();
  routerPushes.length = 0;

  openLayer = {};
  page.onEscape({});
  check('Modal Escape leaves modal open while dropdown/confirm open', routerPushes.length === 0);

  openLayer = null;
  page.$refs.modal = { onEscape: () => true };
  page.onEscape({});
  check('Modal Escape lets child sub-state step back first', routerPushes.length === 0);

  page.$refs.modal = { onEscape: () => false };
  page.onEscape({});
  check('Modal Escape still closes with nothing layered', routerPushes.length === 1);
  page.$destroy();
  delete global.document;
}

function testSensitiveCommands() {
  const source = readSource('src/utils/sensitiveCommand.js')
    .replace(/export function/g, 'function');
  const moduleShim = { exports: {} };
  // eslint-disable-next-line no-new-func
  new Function('module', `${source}\nmodule.exports = { isSensitiveCommand, maskCommand };`)(moduleShim);
  const { isSensitiveCommand, maskCommand } = moduleShim.exports;
  check('encrypt masked', maskCommand('encrypt hunter2') === 'encrypt ••••••');
  check('hash masked', maskCommand('hash hunter2') === 'hash ••••••');
  check('redeem masked', maskCommand('redeem Friday AAAAA-BBBBB-CCCCC') === 'redeem ••••••');
  check('!-prefixed redeem masked', isSensitiveCommand('!redeem Friday AAAAA-BBBBB-CCCCC'));
  check('input masked', isSensitiveCommand('input Friday SteamGuard 12345'));
  check('status untouched', maskCommand('status Friday') === 'status Friday' && !isSensitiveCommand('status Friday'));
  const commands = readSource('src/views/Commands.vue');
  check(
    'Commands history+echo use sensitive mask',
    commands.includes("from '../utils/sensitiveCommand'")
    && commands.includes('isSensitiveCommand(el)')
    && commands.includes('maskCommand(commandToExecute)'),
  );
}

async function testRenderCaps() {
  const Keys = loadComponent('src/components/BGR/Keys.vue', '');
  const keys = {};
  for (let i = 0; i < 250; i += 1) keys[`KEY-${i}`] = `Game ${i}`;
  const page = new (Vue.extend(Keys))({ propsData: { keys } }).$mount();
  check('BGR keys render capped at 100', page.visibleEntries.length === 100 && page.totalKeys === 250);
  page.$destroy();

  global.window = { __BASE_URL__: 'http://localhost/' };
  global.WebSocket = class { close() { this.closed = true; } };
  const Log = loadComponent('src/components/XRF/Log.vue', `
    const mapGetters = () => ({
      password: () => '', count: () => 100,
      logInformation: () => 0, logTimestamp: () => 'timeOnlyLocale',
    });
    const downloadLog = () => ({ downloaded: 0 });
  `);
  const log = new (Vue.extend(Log))().$mount();
  log.log = Array.from({ length: 2000 }, (_, i) => ({ id: i, message: { text: `${i}` } }));
  log.renderStart = 1000;
  log.renderEnd = 1700;
  log.$refs.terminal = { scrollHeight: 40000, scrollTop: 0, clientHeight: 500 };
  log.expandWindowUp();
  check('Log scroll-up window stays capped', log.renderEnd - log.renderStart <= 700 && log.renderStart === 700);
  log.$destroy();
  delete global.window;
  delete global.WebSocket;
}

function testSourceGuards() {
  ['src/views/modals/BotConfig.vue', 'src/views/modals/BotCopy.vue', 'src/views/modals/BotBGR.vue']
    .forEach(file => {
      const source = readSource(file);
      check(`${file} immediate botName watcher`, source.includes('botName: {') && source.includes('immediate: true'));
    });
  const container = readSource('src/style/_container.scss');
  check(
    'BotCopy buttons static below content',
    container.includes('.main-container--bot-copy .container:has(.config-editor) > .form-item {\n\tmargin-top: 1.4rem;')
    && !container.includes('.main-container--bot-copy .container:has(.config-editor) > .form-item {\n\tbottom: 1rem;'),
  );
  const mass = readSource('src/style/_mass-editor.scss');
  check('Mass chips wrap inside box', mass.includes('flex-wrap: wrap') && mass.includes('.multiselect__tags-wrap'));
  const card = readSource('src/components/Bot/Card.vue');
  check('Card stagger capped', card.includes('min(calc(var(--i, 0) * 70ms), 840ms)'));
  const botModel = readSource('src/models/Bot.js');
  const botModalView = readSource('src/views/modals/Bot.vue');
  check(
    'Badge discovery blocked rendered in bot details',
    botModel.includes('data.BadgeRateLimited')
    && botModel.includes('data.BadgeDiscoveryBlockedUntil')
    && botModel.includes('Badge discovery blocked until')
    && botModalView.includes('bot.badgeDiscoveryText'),
  );
  const bans = readSource('src/views/XRFBans.vue');
  check('Bans render capped', bans.includes('visibleBannedIps') && bans.includes('slice(0, this.visibleLimit)'));
}

// Bot Copy button in BotConfig: the click handler must pass
// $event to router-link's navigate(). vue-router's guardEvent
// reads e.metaKey, so navigate() with no argument throws a
// TypeError and the button silently did nothing (config stayed
// open, no navigation). Drive the real RouterLink navigate with
// the exact handler expression from the template.
async function testBotCopyButtonClick() {
  Vue.use(VueRouter);
  const router = new VueRouter({
    mode: 'abstract',
    routes: [
      { path: '/bot/:bot/config', name: 'bot-config' },
      { path: '/bot/:bot/copy', name: 'bot-copy' },
    ],
  });
  await router.push('/bot/Friday/config').catch(() => {});
  const { RouterLink } = Vue.options.components;
  let slotProps = null;
  const link = new RouterLink({
    parent: new Vue({ router }),
    propsData: { to: { name: 'bot-copy', params: { bot: 'Friday' } }, custom: true },
  });
  link.$scopedSlots = {
    default: props => {
      slotProps = props;
      return link.$createElement('button');
    },
  };
  link._render();

  const source = readSource('src/views/modals/BotConfig.vue');
  const handler = source.match(/@click="([^"]*navigate[^"]*)"/)[1];
  let threw = null;
  try {
    // eslint-disable-next-line no-new-func
    new Function('isLoaded', 'navigate', '$event', `return (${handler});`)(
      true,
      slotProps.navigate,
      { button: 0, preventDefault: () => {} },
    );
  } catch (err) {
    threw = err;
  }
  await tick();
  check('Bot Copy click handler does not throw', threw === null);
  check(
    'Bot Copy click navigates to bot-copy route',
    router.currentRoute.name === 'bot-copy' && router.currentRoute.params.bot === 'Friday',
  );
  link.$destroy();
}

async function main() {
  await testBotConfigDeepLink();
  await testBotCopyDeepLink();
  await testBotBgrIdentity();
  testModalEscape();
  testSensitiveCommands();
  await testRenderCaps();
  testSourceGuards();
  // Last: Vue.use(VueRouter) replaces the $route stub above.
  await testBotCopyButtonClick();
  if (failures) {
    console.error(`${failures} check(s) failed`);
    process.exit(1);
  }
  console.log('All panel audit-4 checks passed');
}

main().catch(err => {
  console.error(err);
  process.exit(1);
});

// Regression check: Mass Editor must load when it is opened AFTER
// the first bots poll has landed. Identical polls no longer commit
// to the store, so a plain (non-immediate) bots watcher never fires
// and the page sat on the loading spinner forever (2026-12-19).
const fs = require('fs');
const path = require('path');
const Vue = require('vue');

const source = fs.readFileSync(path.join(__dirname, '../src/views/MassEditor.vue'), 'utf8');
const script = source.match(/<script>([\s\S]*?)<\/script>/)[1]
  .replace(/^.*import .*$/gm, '')
  .replace('export default', 'module.exports =');

const preloadedBots = [{ name: 'Friday', status: 2 }];
const stubs = `
  const mapGetters = () => ({
    bots: () => global.__preloadedBots,
    version: () => '0.0.0',
    orderDisabledBotsLast: () => false,
    orderBotsNumeric: () => false,
  });
  const MassEditorSteps = {}; const MassEditorBots = {};
  const MassEditorValue = {}; const MassEditorCheck = {};
  const MassEditorSelect = {};
  const fetchConfigSchema = async () => ({ body: {} });
  const loadParameterDescriptions = async () => ({});
  const isSameConfig = () => true;
  const botCategories = [];
  const BotStatus = { DISABLED: 0, ONLINE: 1, FARMING: 2 };
  const stripNumericUint64Twins = config => config;
`;
global.__preloadedBots = preloadedBots;
const moduleShim = { exports: {} };
// eslint-disable-next-line no-new-func
new Function('module', 'Vue', `${stubs}\n${script}`)(moduleShim, Vue);
const MassEditor = moduleShim.exports;

Vue.prototype.$t = key => key;
Vue.prototype.$i18n = { locale: 'en' };
Vue.prototype.$http = {
  get: async () => ({ Friday: { BotConfig: {} } }),
};

async function main() {
  MassEditor.render = h => h('div');
  const page = new (Vue.extend(MassEditor))().$mount();
  // No bots change after mount: exactly the unchanged-poll case.
  await new Promise(resolve => { setTimeout(resolve, 50); });
  if (page.loading || page.loadError || page.noBotsFound) {
    console.error(`FAIL loading=${page.loading} loadError=${page.loadError} noBotsFound=${page.noBotsFound}`);
    process.exit(1);
  }
  console.log('PASS Mass Editor loads with preloaded bots and no further poll change');
}

main().catch(err => {
  console.error(err);
  process.exit(1);
});

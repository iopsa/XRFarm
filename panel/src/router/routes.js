import store from '../store';
import * as storage from '../utils/storage';

const routes = {
  asfBans: 'xrf-bans',
  asfConfig: 'xrf-config',
  bot: 'bot',
  botBgr: 'bot-bgr',
  botConfig: 'bot-config',
  botCopy: 'bot-copy',
  botCreate: 'bot-create',
  botDelete: 'bot-delete',
  botInput: 'bot-input',
  bots: 'bots',
  commands: 'commands',
  config: 'config',
  home: 'home',
  log: 'log',
  massEditor: 'mass-editor',
  notFound: '404',
  passwordEncrypt: 'password-encrypt',
  passwordHash: 'password-hash',
  setup: 'setup',
  uiConfig: 'ui-config',
  welcome: 'welcome',
};

// Only plain pages can be a landing view: a stored modal/setup/
// welcome name (older panels recorded modal visits) would strand
// the root redirect on a route that needs params or auth detours.
const landingViews = [routes.bots, routes.commands, routes.log, routes.config, routes.massEditor];

let defaultView = store.getters['settings/defaultView'];
if (defaultView === '_last-visited-page') defaultView = storage.get('last-visited-page', routes.home);
if (!landingViews.includes(defaultView)) {
  defaultView = routes.bots;
  store.dispatch('settings/setDefaultView', routes.bots);
}

export default [
  {
    path: '/',
    redirect: { name: defaultView },
  },
  {
    path: '/home',
    name: routes.home,
    async beforeEnter(to, from, next) {
      const setupComplete = storage.get('setup-complete', false);
      const botsDetected = await store.dispatch('bots/detectBots');

      // Unknown (fetch failed / not loaded yet) is not "no bots":
      // land on Bots and let the poll fill it in, instead of
      // bouncing an existing farm into Welcome/Create.
      if (botsDetected === null) return next({ name: routes.bots });

      if (!setupComplete && from.name !== routes.welcome && !botsDetected) {
        return next({ name: routes.welcome });
      }

      if (from.name === routes.welcome && !botsDetected) {
        return next({ name: routes.botCreate });
      }

      if (botsDetected) {
        storage.set('setup-complete', true);
        let defaultView = store.getters['settings/defaultView'];
        if (defaultView === '_last-visited-page') defaultView = storage.get('last-visited-page', routes.bots);
        if (!landingViews.includes(defaultView)) {
          defaultView = routes.bots;
          store.dispatch('settings/setDefaultView', routes.bots);
        }
        return next({ name: defaultView });
      }

      return next({ name: routes.bots });
    },
  },
  {
    path: '/setup',
    name: routes.setup,
    component: () => import('../views/Setup.vue'),
    meta: { noPasswordRequired: true },
    params: {
      restart: false,
      update: false,
    },
  },
  {
    path: '/config',
    name: routes.config,
    component: () => import('../views/Config.vue'),
  },
  {
    path: '/ui-config',
    name: routes.uiConfig,
    redirect: { name: routes.config },
  },
  {
    path: '/welcome',
    name: routes.welcome,
    component: () => import('../views/Welcome.vue'),
    meta: { noPasswordRequired: true },
  },
  {
    path: '/bots',
    name: routes.bots,
    component: () => import('../views/Bots.vue'),
  },
  {
    path: '/bot/new',
    name: routes.botCreate,
    components: {
      default: () => import('../views/Bots.vue'),
      modal: () => import('../views/modals/BotCreate.vue'),
    },
    meta: {
      modal: true,
      closeRoute: routes.bots,
    },
  },
  {
    path: '/bot/:bot',
    name: routes.bot,
    components: {
      default: () => import('../views/Bots.vue'),
      modal: () => import('../views/modals/Bot.vue'),
    },
    meta: {
      modal: true,
      arrows: true,
      closeRoute: routes.bots,
    },
  },
  {
    path: '/bot/:bot/config',
    name: routes.botConfig,
    components: {
      default: () => import('../views/Bots.vue'),
      modal: () => import('../views/modals/BotConfig.vue'),
    },
    meta: {
      modal: true,
      arrows: true,
      closeRoute: routes.bots,
    },
  },
  {
    path: '/bot/:bot/config/:label/encrypt',
    name: routes.passwordEncrypt,
    components: {
      default: () => import('../views/Bots.vue'),
      modal: () => import('../views/modals/PasswordEncrypt.vue'),
    },
    meta: {
      modal: true,
      closeRoute: routes.bots,
    },
  },
  {
    path: '/bot/:bot/bgr',
    name: routes.botBgr,
    components: {
      default: () => import('../views/Bots.vue'),
      modal: () => import('../views/modals/BotBGR.vue'),
    },
    meta: {
      modal: true,
      arrows: true,
      closeRoute: routes.bots,
    },
  },
  {
    path: '/bot/:bot/input/:type',
    name: routes.botInput,
    components: {
      default: () => import('../views/Bots.vue'),
      modal: () => import('../views/modals/BotInput.vue'),
    },
    meta: {
      modal: true,
      closeRoute: routes.bots,
    },
  },
  {
    path: '/bot/:bot/delete',
    name: routes.botDelete,
    components: {
      default: () => import('../views/Bots.vue'),
      modal: () => import('../views/modals/BotDelete.vue'),
    },
    meta: {
      modal: true,
      closeRoute: routes.bots,
    },
  },
  {
    path: '/bot/:bot/copy',
    name: routes.botCopy,
    components: {
      default: () => import('../views/Bots.vue'),
      modal: () => import('../views/modals/BotCopy.vue'),
    },
    meta: {
      modal: true,
      closeRoute: routes.bots,
    },
  },
  {
    path: '/bot',
    redirect: { name: routes.bots },
  },
  {
    path: '/commands',
    name: routes.commands,
    component: () => import('../views/Commands.vue'),
  },
  {
    path: '/log',
    name: routes.log,
    component: () => import('../views/Log.vue'),
  },
  {
    path: '/xrf-config',
    name: routes.asfConfig,
    redirect: { name: routes.config },
  },
  {
    path: '/xrf-bans',
    name: routes.asfBans,
    redirect: { name: routes.config },
  },
  {
    path: '/xrf-config/:label/hash',
    name: routes.passwordHash,
    components: {
      default: () => import('../views/XRFConfig.vue'),
      modal: () => import('../views/modals/PasswordHash.vue'),
    },
    meta: {
      modal: true,
      closeRoute: routes.asfConfig,
    },
  },
  {
    path: '/mass-editor',
    name: routes.massEditor,
    component: () => import('../views/MassEditor.vue'),
  },
  {
    path: '*',
    name: routes.notFound,
    redirect: { name: routes.home },
  },
];

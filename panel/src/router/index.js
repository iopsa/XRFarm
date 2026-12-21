import Vue from 'vue';
import VueRouter from 'vue-router';
import VueMeta from 'vue-meta';
import store from '../store';
import * as storage from '../utils/storage';
import routes from './routes';

Vue.use(VueRouter);
Vue.use(VueMeta);

const router = new VueRouter({
  routes,
  base: (window.__BASE_PATH__) ? window.__BASE_PATH__ : '/',
  mode: 'history',
});

router.beforeEach(async (routeTo, routeFrom, next) => {
  const noPasswordRequired = routeTo.matched.every(route => route.meta.noPasswordRequired);
  if (storage.get('first-time', true) && routeTo.name !== 'welcome') {
    // Keep the deep link through the welcome/setup detour instead
    // of dropping the user on Bots after login.
    const query = (routeTo.name && routeTo.name !== 'home') ? { redirect: routeTo.fullPath } : {};
    next({ name: 'welcome', query });
  } else if (noPasswordRequired || await store.dispatch('auth/validate')) next();
  else {
    // Refresh/deep link with no password in memory (it is never
    // persisted): remember where the user was headed so Setup can
    // return there - bot modal included - after login.
    const query = (routeTo.name && routeTo.name !== 'home') ? { redirect: routeTo.fullPath } : {};
    next({ name: 'setup', query });
  }
});

router.afterEach(to => {
  if (to.name === 'setup' || to.name === 'welcome') return;
  // A modal route name cannot be a landing page (it needs a bot
  // param); remember the page underneath it instead.
  storage.set('last-visited-page', to.meta.modal ? (to.meta.closeRoute || 'bots') : to.name);
});

router.onError(err => {
  if (err.type === 'missing') window.location.reload();
  else throw err;
});

export default router;

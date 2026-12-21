import Snotify from 'vue-snotify';
import { get } from '../utils/storage';

// Toasts are visual only; mirror them into visually-hidden
// live regions so screen readers announce errors/successes.
function announce(message, assertive) {
  if (typeof document === 'undefined' || !message) return;
  const id = assertive ? 'xrf-live-assertive' : 'xrf-live-polite';
  let region = document.getElementById(id);
  if (!region) {
    region = document.createElement('div');
    region.id = id;
    region.setAttribute('aria-live', assertive ? 'assertive' : 'polite');
    region.setAttribute('role', assertive ? 'alert' : 'status');
    region.style.cssText = 'position:absolute;width:1px;height:1px;overflow:hidden;clip:rect(0 0 0 0);white-space:nowrap;';
    document.body.appendChild(region);
  }
  // Clear first so a repeated identical message re-announces.
  region.textContent = '';
  window.setTimeout(() => { region.textContent = message; }, 30);
}

export default {
  install(Vue) {
    if (this.installed) return;
    this.installed = true;

    Vue.use(Snotify, {
      toast: {
        timeout: 3500,
        position: get('settings:notification-position', 'rightBottom'),
        pauseOnHover: true,
      },
    });

    Vue.prototype.$error = function notifyError(message) {
      // Never toast "undefined": a rejection without a message
      // still owes the user an explanation.
      announce(message || this.$t('error-unknown'), true);
      Vue.prototype.$snotify.error(message || this.$t('error-unknown'), this.$t('error'));
    };

    Vue.prototype.$success = function notifySuccess(message) {
      announce(message, false);
      Vue.prototype.$snotify.success(message, this.$t('success'));
    };

    Vue.prototype.$info = function notifyInfo(message) {
      announce(message, false);
      Vue.prototype.$snotify.info(message, this.$t('info'));
    };
  },
};

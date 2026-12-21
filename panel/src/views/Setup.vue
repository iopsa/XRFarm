<template>
  <main class="main-container main-container--center">
    <div class="login-card">
      <img class="login-card__logo" :src="logo" alt="XinuRustyFarm">
      <h2 class="login-card__title">{{ $t('login-welcome') }}</h2>
      <p v-if="status === 'UNAUTHORIZED'" class="login-card__subtitle">{{ $t('login-subtitle') }}</p>

      <div v-if="status === 'AUTHENTICATED'">
        <p v-if="$route.params.restart" class="login-card__subtitle">{{ $t('setup-restart') }}</p>
        <p v-else-if="$route.params.update" class="login-card__subtitle">{{ $t('setup-update') }}</p>
        <p v-else class="login-card__subtitle">{{ $t('setup-authenticated') }}</p>
      </div>

      <p v-if="statusText && status !== 'UNAUTHORIZED'" class="login-card__subtitle" v-html="statusText"></p>

      <div v-if="status === 'UNAUTHORIZED'" class="login-card__field">
        <label for="password" class="login-card__label">{{ $t('password') }}</label>
        <div class="login-card__input-wrap">
          <input id="password" v-model="password" class="login-card__input" type="password" autocomplete="current-password" @keydown.enter="updatePassword">
          <button v-tooltip="tooltip" type="button" class="login-card__eye" :aria-label="tooltip" @click="switchInputType">
            <FontAwesomeIcon v-if="inputHidden" icon="eye"></FontAwesomeIcon>
            <FontAwesomeIcon v-else icon="eye-slash"></FontAwesomeIcon>
          </button>
        </div>
      </div>

      <button v-if="status !== 'AUTHENTICATED'" type="button" class="login-card__button" :disabled="processing" @click="onButtonClick">
        <FontAwesomeIcon v-if="processing" icon="spinner" spin></FontAwesomeIcon>
        <template v-else>{{ buttonText }} <span class="login-card__dot"></span></template>
      </button>

      <p class="login-card__foot">XinuRustyFarm<span v-if="version"> · XRF {{ version }}</span></p>
    </div>
  </main>
</template>

<script>
  import { mapGetters } from 'vuex';
  import { STATUS } from '../utils/getStatus';
  import waitForRestart from '../utils/waitForRestart';
  import redirectTarget from '../utils/redirectTarget';

  export default {
    name: 'Setup',
    metaInfo() {
      return {
        title: this.$t('setup'),
      };
    },
    data() {
      return {
        password: this.$store.getters['auth/password'],
        processing: false,
        countdown: 5,
        timer: null,
        countdownTimer: null,
        inputHidden: true,
        destroyed: false,
      };
    },
    computed: {
      ...mapGetters({ status: 'auth/status', version: 'xrf/version' }),
      logo() { return `${window.__BASE_PATH__ || '/'}images/logo.png`; },
      buttonText() {
        switch (this.status) {
          case STATUS.UNAUTHORIZED:
          case STATUS.AUTHENTICATED:
            return this.$t('login-button');
          default:
            return this.$t('refresh');
        }
      },
      statusText() {
        switch (this.status) {
          case STATUS.UNAUTHORIZED:
            return this.$t('setup-description');
          case STATUS.NOT_CONNECTED:
            return this.$t('setup-not-connected');
          case STATUS.GATEWAY_TIMEOUT:
            return this.$t('setup-gateway-timeout', { n: this.countdown });
          case STATUS.NETWORK_ERROR:
            return this.$t('setup-network-error', { n: this.countdown });
          case STATUS.NO_IPC_PASSWORD:
            return this.$t('setup-no-ipc-password');
          case STATUS.RATE_LIMITED:
            return this.$t('setup-rate-limited');
          case STATUS.FORBIDDEN:
            return this.$t('setup-forbidden');
          default:
            return null;
        }
      },
      tooltip() {
        return this.inputHidden ? this.$t('input-switch-show') : this.$t('input-switch-hide');
      },
    },
    watch: {
      status() {
        this.cancelAutoUpdate();
        this.syncCountdown();
        this.checkStatus();
      },
      $route: {
        immediate: true,
        async handler() {
          if (this.$route.params.restart) await this.handleWaiting('restart');
          else if (this.$route.params.update) await this.handleWaiting('update');
          else this.checkStatus();
        },
      },
    },
    beforeDestroy() {
      // Async continuations (restart wait, password reset, status
      // refresh) check this flag before touching timers or the
      // router: the reconnect interval used to be re-created after
      // destroy and then polled forever from a dead component.
      this.destroyed = true;
      this.cancelAutoUpdate();
      this.stopCountdown();
    },
    mounted() {
      this.onButtonClick();
    },
    methods: {
      switchInputType() {
        this.inputHidden = !this.inputHidden;
        const field = document.getElementById('password');

        if (field.getAttribute('type') === 'password') field.setAttribute('type', 'text');
        else field.setAttribute('type', 'password');
      },
      async handleWaiting(mode = 'restart') {
        this.processing = true;
        try {
          await waitForRestart();
          if (mode === 'restart') this.$success(this.$t('restart-complete'));
          else if (mode === 'update') this.$success(this.$t('update-complete'));
        } catch (err) {
          // A restart that never comes back must not leave the page
          // stuck in processing with no explanation.
          this.$error(err.message);
        } finally {
          this.processing = false;
          if (!this.destroyed) this.checkStatus();
        }
      },
      // One managed interval for the reconnect countdown. The old
      // watcher spawned a new setTimeout chain on every change and
      // never cleared any of them, so timers accumulated for the
      // life of the page (and past it).
      syncCountdown() {
        if (this.destroyed) return;
        if ([STATUS.GATEWAY_TIMEOUT, STATUS.NETWORK_ERROR].includes(this.status)) {
          if (this.countdownTimer) return;
          this.countdown = 5;
          this.countdownTimer = setInterval(() => {
            this.countdown = (this.countdown > 1) ? this.countdown - 1 : 5;
          }, 1000);
        } else {
          this.stopCountdown();
        }
      },
      stopCountdown() {
        if (this.countdownTimer) clearInterval(this.countdownTimer);
        this.countdownTimer = null;
        this.countdown = 5;
      },
      async onButtonClick() {
        if (this.processing) return;

        switch (this.status) {
          case STATUS.UNAUTHORIZED:
            this.updatePassword();
            break;
          case STATUS.AUTHENTICATED:
            this.redirect();
            break;
          default:
            this.refreshStatus();
        }
      },
      async updatePassword() {
        // Enter in the password field calls this directly, bypassing
        // the button: honour the same processing guard.
        if (this.processing) return;
        // Nothing to validate yet, e.g. right after logout when the page mounts with an empty password
        if (!this.password) return;

        this.processing = true;

        try {
          await this.$store.dispatch('auth/setPassword', this.password);

          const validPassword = await this.$store.dispatch('auth/validate');
          if (validPassword) {
            this.redirect();
          } else {
            await this.resetPassword();
            this.$error(this.$t('password-invalid'));
          }
        } catch (err) {
          this.$error(err.message);
        } finally {
          this.processing = false;
        }
      },
      async refreshStatus() {
        if (this.destroyed) return;
        this.processing = true;

        try {
          await this.$store.dispatch('auth/updateStatus');
        } catch (err) {
          this.$error(err.message);
        } finally {
          this.processing = false;
        }
      },
      redirect() {
        if (this.destroyed) return;
        // Return to the deep link that detoured through Setup
        // (bot modal included); otherwise the home/default view.
        // Add empty onAbort callback, since we are expecting navigation abort and redirect via beforeEnter guard
        // https://router.vuejs.org/guide/advanced/navigation-failures.html#navigation-failures
        this.$router.replace(redirectTarget(this.$route) || { name: 'home' }, () => {}, () => {});
      },
      cancelAutoUpdate() {
        if (this.timer) clearInterval(this.timer);
        this.timer = null;
      },
      async checkStatus() {
        if (this.destroyed) return;
        switch (this.status) {
          case STATUS.AUTHENTICATED:
            this.redirect();
            break;
          case STATUS.RATE_LIMITED:
          case STATUS.FORBIDDEN:
            // Neither is a wrong password: keep whatever was typed
            // and stop auto-retrying (a 403 will not heal by
            // polling, and hammering a rate limit extends it).
            this.cancelAutoUpdate();
            this.stopCountdown();
            break;
          case STATUS.UNAUTHORIZED:
          case STATUS.NO_IPC_PASSWORD:
            this.cancelAutoUpdate();
            await this.resetPassword();
            break;
          default:
            this.syncCountdown();
            this.cancelAutoUpdate();
            this.timer = setInterval(this.refreshStatus, 5000);
        }
      },
      async resetPassword() {
        this.password = null;
        await this.$store.dispatch('auth/setPassword', this.password);
      },
    },
  };
</script>

<style lang="scss">
  /* Login card (user design 2026-12-11): centered rounded card, logo,
     pill password field with eye inside, black pill button with dot. */
  .login-card {
    background: var(--color-background-light);
    border-radius: 28px;
    box-shadow: 0 18px 50px rgba(60, 48, 28, 0.13);
    box-sizing: border-box;
    margin: 4vh auto;
    padding: 2.6rem 2.4rem 2.2rem;
    text-align: center;
    width: min(92vw, 400px);

    &__logo {
      border-radius: 22px;
      box-shadow: 0 12px 28px rgba(22, 28, 38, 0.28);
      height: 76px;
      margin-bottom: 1.1rem;
      width: 76px;
    }

    &__title {
      font-size: 1.55rem;
      letter-spacing: -0.03em;
      margin: 0;
    }

    &__subtitle {
      color: var(--color-text-secondary);
      font-size: 0.92rem;
      margin: 0.45rem 0 0;

      a { color: var(--color-theme); }
    }

    &__field {
      margin-top: 1.9rem;
      text-align: left;
    }

    &__label {
      color: var(--color-text-secondary);
      display: block;
      font-size: 0.8rem;
      font-weight: 600;
      letter-spacing: 0.02em;
      margin: 0 0 0.45rem 0.9rem;
    }

    &__input-wrap { position: relative; }

    &__input {
      background: var(--color-input);
      border: 0;
      border-radius: 999px;
      box-sizing: border-box;
      color: var(--color-text-dark);
      font: inherit;
      font-size: 1rem;
      letter-spacing: 0.12em;
      outline: 0;
      padding: 1rem 3.2rem 1rem 1.3rem;
      width: 100%;

      &:focus { box-shadow: 0 0 0 2px var(--color-text-dark) inset; }
    }

    &__eye {
      align-items: center;
      background: transparent;
      border: 0;
      border-radius: 50%;
      color: var(--color-text-secondary);
      cursor: pointer;
      display: grid;
      height: 38px;
      justify-items: center;
      position: absolute;
      right: 0.45rem;
      top: 50%;
      transform: translateY(-50%);
      width: 38px;

      &:hover {
        background: var(--color-background-light);
        color: var(--color-text-dark);
      }
    }

    &__button {
      align-items: center;
      background: var(--color-button-default);
      border: 0;
      border-radius: 999px;
      color: var(--color-button-text);
      cursor: pointer;
      display: flex;
      font: inherit;
      font-size: 1rem;
      font-weight: 600;
      gap: 0.55rem;
      justify-content: center;
      letter-spacing: -0.01em;
      margin-top: 1.1rem;
      padding: 1rem;
      transition: transform 0.2s;
      width: 100%;

      &:hover { transform: translateY(-2px); }
      &:active { transform: scale(0.98); }
    }

    &__dot {
      background: var(--accent);
      border-radius: 50%;
      display: block;
      height: 7px;
      width: 7px;
    }

    &__foot {
      color: var(--color-text-disabled);
      font-size: 0.78rem;
      margin: 1.6rem 0 0;
    }
  }
</style>

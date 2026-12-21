<template>
  <div ref="brand" class="brand" :role="authenticated ? 'button' : null" :tabindex="authenticated ? 0 : null" :aria-haspopup="authenticated ? 'menu' : null" :aria-expanded="authenticated ? (brandMenu ? 'true' : 'false') : null" :aria-controls="authenticated ? 'brand-menu' : null" @click="toggleBrandMenu" @keydown.enter="toggleBrandMenu" @keydown.space.prevent="toggleBrandMenu" @keydown.down.prevent="openBrandMenu" @keydown.esc="closeBrandMenu">
    <img class="brand__logo" :src="logoSrc" alt="XRF logo">
    <span class="brand__name brand__name--big"><b>Xinu</b>RustyFarm</span>
    <div v-if="authenticated" class="brand__icon">
      <FontAwesomeIcon v-if="brandMenu" icon="times"></FontAwesomeIcon>
      <FontAwesomeIcon v-else icon="angle-down"></FontAwesomeIcon>
    </div>

    <transition name="brand__menu">
      <div v-if="brandMenu && authenticated" id="brand-menu" class="brand__menu" role="menu" @click.stop @keydown="onMenuKeydown">
        <button type="button" class="brand__menu-item" role="menuitem" @click="askConfirm('restart')">
          <FontAwesomeIcon class="brand__menu-icon" icon="undo-alt" fixedWidth></FontAwesomeIcon>
          <span>{{ $t('restart') }}</span>
        </button>

        <button type="button" class="brand__menu-item" role="menuitem" @click="askConfirm('shutdown')">
          <FontAwesomeIcon class="brand__menu-icon" icon="power-off" fixedWidth></FontAwesomeIcon>
          <span>{{ $t('shutdown') }}</span>
        </button>
      </div>
    </transition>

    <transition name="brand__confirm">
      <div v-if="confirmAction && authenticated" class="brand__confirm" @click.stop @keydown.stop @keydown.esc="cancelConfirm">
        <div class="brand__confirm-backdrop" @click="cancelConfirm"></div>
        <div class="brand__confirm-card" role="alertdialog" aria-modal="true" :aria-labelledby="confirmTitleId" :aria-describedby="confirmTextId">
          <div class="brand__confirm-icon" :class="{ 'brand__confirm-icon--danger': confirmAction === 'shutdown' }">
            <FontAwesomeIcon :icon="confirmAction === 'shutdown' ? 'power-off' : 'undo-alt'"></FontAwesomeIcon>
          </div>
          <h2 :id="confirmTitleId" class="brand__confirm-title">{{ $t(confirmAction === 'shutdown' ? 'shutdown-confirm-title' : 'restart-confirm-title') }}</h2>
          <p :id="confirmTextId" class="brand__confirm-text">{{ $t(confirmAction === 'shutdown' ? 'shutdown-confirm-text' : 'restart-confirm-text') }}</p>
          <div class="brand__confirm-actions">
            <button ref="confirmCancel" type="button" class="brand__confirm-button brand__confirm-button--cancel" :disabled="confirmBusy" @click="cancelConfirm">
              {{ $t('cancel') }}
            </button>
            <button type="button" class="brand__confirm-button brand__confirm-button--yes" :class="{ 'brand__confirm-button--danger': confirmAction === 'shutdown' }" :disabled="confirmBusy" @click="doConfirm">
              <FontAwesomeIcon v-if="confirmBusy" icon="spinner" spin></FontAwesomeIcon>
              <span v-else>{{ $t('yes') }}</span>
            </button>
          </div>
        </div>
      </div>
    </transition>
  </div>
</template>

<script>
  import { mapGetters } from 'vuex';

  export default {
    name: 'NavigationBrand',
    data() {
      return {
        brandMenu: false,
        restarting: false,
        confirmAction: null,
        confirmBusy: false,
      };
    },
    computed: {
      logoSrc() {
        return `${window.__BASE_PATH__ || '/'}images/logo.png`;
      },
      confirmTitleId() {
        return 'brand-confirm-title';
      },
      confirmTextId() {
        return 'brand-confirm-text';
      },
      ...mapGetters({
        authenticated: 'auth/authenticated',
        version: 'xrf/version',
      }),
    },
    watch: {
      brandMenu(value) {
        if (value) window.addEventListener('click', this.onWindowClick);
        else window.removeEventListener('click', this.onWindowClick);
      },
      confirmAction(value) {
        if (value) {
          document.addEventListener('keydown', this.onConfirmKeydown);
          // Focus lands on Cancel: Enter/Space right after opening
          // can never accidentally confirm, least of all Shutdown.
          this.$nextTick(() => {
            if (this.$refs.confirmCancel) this.$refs.confirmCancel.focus();
          });
        } else {
          document.removeEventListener('keydown', this.onConfirmKeydown);
        }
      },
    },
    beforeDestroy() {
      window.removeEventListener('click', this.onWindowClick);
      document.removeEventListener('keydown', this.onConfirmKeydown);
    },
    methods: {
      toggleBrandMenu(event) {
        if (this.confirmAction) return;
        // Clicks/keys originating inside the menu or the confirmation
        // dialog must never toggle the brand menu: cancelling the
        // dialog clears confirmAction before the same event finishes
        // bubbling, so without this guard it would reopen the menu.
        if (event && event.target && event.target.closest && event.target.closest('.brand__menu, .brand__confirm')) return;
        this.brandMenu = !this.brandMenu;
      },
      openBrandMenu() {
        if (!this.authenticated || this.confirmAction) return;
        this.brandMenu = true;
        this.$nextTick(() => {
          const first = this.$el.querySelector('.brand__menu-item');
          if (first) first.focus();
        });
      },
      closeBrandMenu() {
        if (!this.brandMenu) return;
        this.brandMenu = false;
        if (this.$refs.brand) this.$refs.brand.focus();
      },
      // Menu keyboard pattern: Escape closes and refocuses the
      // brand button, arrows/Home/End move between items.
      onMenuKeydown(event) {
        event.stopPropagation();
        const items = [...this.$el.querySelectorAll('.brand__menu-item')];
        const index = items.indexOf(document.activeElement);
        if (event.key === 'Escape') {
          this.closeBrandMenu();
        } else if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
          event.preventDefault();
          const delta = event.key === 'ArrowDown' ? 1 : -1;
          const next = items[(index + delta + items.length) % items.length];
          if (next) next.focus();
        } else if (event.key === 'Home') {
          event.preventDefault();
          if (items[0]) items[0].focus();
        } else if (event.key === 'End') {
          event.preventDefault();
          if (items.length) items[items.length - 1].focus();
        } else if (event.key === 'Tab') {
          this.brandMenu = false;
        }
      },
      askConfirm(action) {
        this.brandMenu = false;
        window.removeEventListener('click', this.onWindowClick);
        this.confirmAction = action;
      },
      cancelConfirm(event) {
        if (event) event.stopPropagation();
        if (this.confirmBusy) return;
        this.confirmAction = null;
        this.brandMenu = false;
      },
      onConfirmKeydown(event) {
        if (event.key === 'Escape') this.cancelConfirm(event);
        if (event.key !== 'Tab') return;
        // Focus trap for the alertdialog: Tab cycles between its
        // two buttons instead of leaving for the page behind.
        const card = this.$el.querySelector('.brand__confirm-card');
        if (!card) return;
        const focusable = [...card.querySelectorAll('button:not([disabled])')];
        if (!focusable.length) return;
        const first = focusable[0];
        const last = focusable[focusable.length - 1];
        if (event.shiftKey && document.activeElement === first) {
          event.preventDefault();
          last.focus();
        } else if (!event.shiftKey && document.activeElement === last) {
          event.preventDefault();
          first.focus();
        } else if (!card.contains(document.activeElement)) {
          event.preventDefault();
          first.focus();
        }
      },
      async doConfirm(event) {
        if (event) event.stopPropagation();
        if (this.confirmBusy) return;
        const action = this.confirmAction;
        this.confirmBusy = true;

        try {
          if (action === 'restart') await this.restart();
          else await this.shutdown();
          this.confirmAction = null;
          this.brandMenu = false;
        } finally {
          this.confirmBusy = false;
        }
      },
      async restart() {
        if (this.restarting) return;
        this.restarting = true;

        try {
          await this.$http.post('xrf/restart');
          this.$info(this.$t('restart-initiated'));
          this.brandMenu = false;
          this.$router.push({ name: 'setup', params: { restart: true } });
        } catch (err) {
          this.$error(err.message);
        } finally {
          this.restarting = false;
        }
      },
      async shutdown() {
        try {
          await this.$http.post('xrf/exit');
          this.$info(this.$t('shutdown-message'));
          this.brandMenu = false;
        } catch (err) {
          this.$error(err.message);
        }
      },
      onWindowClick($e) {
        const path = $e.path || $e.composedPath();
        if (path.includes(this.$el)) return;
        this.brandMenu = false;
      },
    },
  };
</script>

<style lang="scss">
  .brand {
    align-items: center;
    background: var(--color-background-light);
    border-radius: 999px;
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.10);
    box-sizing: border-box;
    height: 42px;
    padding: 0.35rem 1.1rem 0.35rem 0.45rem;
    color: var(--color-text-dark);
    cursor: pointer;
    display: flex;
    flex: none;
    justify-self: start;
    position: relative;

    .app--not-authorized & {
      cursor: initial;
    }
  }

  .brand__logo {
    border-radius: 22%;
    flex: none;
    height: 2.1rem;
    margin-right: 0.65rem;
    width: 2.1rem;
  }

  .brand__name {
    font-size: 1.15rem;
    font-weight: 600;
    letter-spacing: -0.02em;
    overflow: hidden;
    white-space: nowrap;
  }

  .brand__icon {
    color: var(--color-text-secondary);
    font-size: 0.8em;
    margin-left: 0.5rem;
  }

  .brand__menu {
    background: var(--color-background-light);
    border-radius: 16px;
    box-shadow: 0 12px 32px rgba(0, 0, 0, 0.12);
    left: 0;
    min-width: 13rem;
    overflow: hidden;
    padding: 0.4rem;
    position: absolute;
    top: calc(100% + 0.7rem);
    transform-origin: top;
    transition: transform .3s, opacity .3s;
    z-index: 1003;
  }

  .brand__menu-item {
    align-items: center;
    background: transparent;
    border: 0;
    border-radius: 999px;
    font: inherit;
    text-align: left;
    width: 100%;
    color: var(--color-text-dark);
    cursor: pointer;
    display: flex;
    font-weight: 600;
    padding: 0.6rem 1rem;

    &:hover {
      background: var(--color-background);
    }
  }

  .brand__menu-icon {
    margin-right: 0.6rem;
  }

  .brand__menu-enter, .brand__menu-leave-to {
    opacity: 0;
    transform: scaleY(0.9);
  }

  /* Restart/Shutdown confirmation: fixed overlay above header (1002)
     and route modal (1020); the brand pill itself stays in flow. */
  .brand__confirm {
    align-items: center;
    bottom: 0;
    cursor: initial;
    display: flex;
    justify-content: center;
    left: 0;
    padding: 1rem;
    position: fixed;
    right: 0;
    top: 0;
    z-index: 1030;
  }

  .brand__confirm-backdrop {
    background: rgba(10, 10, 10, 0.45);
    bottom: 0;
    left: 0;
    position: fixed;
    right: 0;
    top: 0;
  }

  .brand__confirm-card {
    background: var(--color-background-modal);
    border-radius: 24px;
    box-shadow: 0 24px 64px rgba(0, 0, 0, 0.28);
    box-sizing: border-box;
    color: var(--color-text-dark);
    max-width: 24rem;
    padding: 1.75rem 1.75rem 1.5rem;
    position: relative;
    text-align: center;
    transition: opacity .3s cubic-bezier(.22, 1.4, .36, 1), transform .3s cubic-bezier(.22, 1.4, .36, 1);
    width: 100%;
  }

  .brand__confirm-icon {
    align-items: center;
    background: var(--color-background);
    border-radius: 999px;
    color: var(--color-text-dark);
    display: flex;
    font-size: 1.25rem;
    height: 3.25rem;
    justify-content: center;
    margin: 0 auto 1rem;
    width: 3.25rem;

    &--danger {
      background: rgba(var(--accent-rgb), 0.14);
      color: var(--accent-text);
    }
  }

  .brand__confirm-title {
    font-size: 1.3rem;
    font-weight: 700;
    letter-spacing: -0.02em;
    margin: 0 0 0.5rem;
  }

  .brand__confirm-text {
    color: var(--color-text-secondary);
    line-height: 1.55;
    margin: 0 0 1.5rem;
  }

  .brand__confirm-actions {
    display: flex;
    gap: 0.75rem;
    justify-content: center;
  }

  .brand__confirm-button {
    border: 0;
    border-radius: 999px;
    cursor: pointer;
    flex: 1;
    font: inherit;
    font-weight: 700;
    max-width: 9rem;
    padding: 0.75rem 1.5rem;
    transition: opacity .15s, transform .15s;

    &:hover:not(:disabled) {
      opacity: 0.88;
    }

    &:focus-visible {
      outline: 2px solid var(--accent-text);
      outline-offset: 2px;
    }

    &:disabled {
      cursor: wait;
      opacity: 0.6;
    }

    &--cancel {
      background: var(--color-background);
      box-shadow: inset 0 0 0 1px var(--color-border);
      color: var(--color-text-dark);
    }

    &--yes {
      background: var(--color-button-default);
      box-shadow: 0 10px 24px rgba(0, 0, 0, 0.22);
      color: var(--color-button-text);
    }

    &--danger {
      background: #c2410c;
      color: #fff;
    }
  }

  .brand__confirm-enter, .brand__confirm-leave-to {
    .brand__confirm-backdrop {
      opacity: 0;
    }

    .brand__confirm-card {
      opacity: 0;
      transform: translateY(10px) scale(0.97);
    }
  }

  .brand__confirm-backdrop {
    transition: opacity .25s;
  }
</style>

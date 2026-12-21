<template>
  <header class="upper-navigation">
    <NavigationBrand></NavigationBrand>

    <nav v-if="authenticated" class="header-nav">
      <router-link class="header-nav__link" :to="{ name: 'commands' }" :data-name="$t('console')" :aria-label="$t('console')">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="4" width="18" height="16" rx="3" /><path d="m7 9 3 3-3 3M12.5 15H17" /></svg>
      </router-link>
      <router-link class="header-nav__link" :to="{ name: 'log' }" :data-name="$t('log')" :aria-label="$t('log')">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M6 3h9l4 4v14a1 1 0 0 1-1 1H6a1 1 0 0 1-1-1V4a1 1 0 0 1 1-1Z" /><path d="M14 3v5h5M8.5 13h7M8.5 17h5" /></svg>
      </router-link>
      <router-link class="header-nav__link" :to="{ name: 'bots' }" :data-name="$t('bots')" :aria-label="$t('bots')">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="8" width="16" height="11" rx="3" /><path d="M12 8V4" /><circle cx="12" cy="4" r="1.4" /><circle cx="9" cy="13" r="1" fill="currentColor" stroke="none" /><circle cx="15" cy="13" r="1" fill="currentColor" stroke="none" /><path d="M9.5 16.5h5" /></svg>
      </router-link>
      <router-link class="header-nav__link" :to="{ name: 'config' }" :data-name="$t('config')" :aria-label="$t('config')">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M4 7h9M17 7h3M4 17h3M11 17h9" /><circle cx="15" cy="7" r="2.2" /><circle cx="9" cy="17" r="2.2" /></svg>
      </router-link>
      <router-link class="header-nav__link" :to="{ name: 'mass-editor' }" :data-name="$t('mass-editor')" :aria-label="$t('mass-editor')">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><rect x="3" y="3" width="8" height="8" rx="2" /><rect x="13" y="3" width="8" height="8" rx="2" /><rect x="3" y="13" width="8" height="8" rx="2" /><path d="M17 13v8M13 17h8" /></svg>
      </router-link>
    </nav>

    <div class="header-actions">
      <SideMenuSwitch :checked="darkMode" @click="toggleDarkMode"></SideMenuSwitch>
      <button v-if="authenticated && status === 'AUTHENTICATED' && password" class="header-logout" @click="logout">{{ $t('logout-title') }}</button>
    </div>
  </header>
</template>

<script>
  import { mapActions, mapGetters } from 'vuex';
  import NavigationBrand from '../Navigation/Brand.vue';
  import SideMenuSwitch from './partials/SideMenuSwitch.vue';

  export default {
    name: 'AppHeader',
    components: { NavigationBrand, SideMenuSwitch },
    computed: mapGetters({
      authenticated: 'auth/authenticated',
      darkMode: 'storage/darkMode',
      status: 'auth/status',
      password: 'auth/password',
    }),
    methods: {
      ...mapActions({
        toggleDarkMode: 'storage/toggleDarkMode',
      }),
      async logout() {
        await this.$store.dispatch('auth/setPassword');
        window.location.reload();
      },
    },
  };
</script>

<style lang="scss">
  .upper-navigation {
    align-items: center;
    background: transparent;
    box-sizing: border-box;
    display: grid;
    gap: 1rem;
    grid-template-columns: 1fr auto 1fr;
    left: 0;
    padding: calc(0.85rem + env(safe-area-inset-top, 0px))
      calc(1.5rem + env(safe-area-inset-right, 0px)) 0.85rem
      calc(1.5rem + env(safe-area-inset-left, 0px));
    position: fixed;
    top: 0;
    width: 100%;
    z-index: 1002;
  }

  /* Nixtio header nav: one floating white pill, plain semibold links */
  .header-nav {
    align-items: center;
    background: var(--color-background-light);
    border-radius: 999px;
    display: flex;
    gap: 0.25rem;
    justify-content: center;
    overflow: visible;
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.10);
    padding: 0.25rem 0.6rem;
    box-sizing: border-box;
    scrollbar-width: none;
    width: fit-content;

    &::-webkit-scrollbar {
      display: none;
    }
  }

  /* Icon-only nav (user design 2026-12-11): circle icons, name tooltip on
     hover, lift + grow animation; Bots (dashboard) sits in the middle. */
  .header-nav__link {
    align-items: center;
    border-radius: 50%;
    color: var(--color-text-dark);
    display: grid;
    flex: none;
    height: 40px;
    justify-items: center;
    position: relative;
    transition: background .25s, color .25s, transform .25s cubic-bezier(.34, 1.56, .64, 1);
    width: 40px;

    svg {
      height: 20px;
      transition: transform .25s cubic-bezier(.34, 1.56, .64, 1);
      width: 20px;
    }

    &::after {
      background: var(--color-text-dark);
      border-radius: 999px;
      color: var(--color-background-light);
      content: attr(data-name);
      font-size: 0.78rem;
      font-weight: 600;
      left: 50%;
      letter-spacing: -0.01em;
      opacity: 0;
      padding: 0.4rem 0.8rem;
      pointer-events: none;
      position: absolute;
      top: calc(100% + 14px);
      transform: translate(-50%, -4px) scale(.92);
      transition: opacity .2s, transform .25s cubic-bezier(.34, 1.56, .64, 1);
      white-space: nowrap;
      z-index: 5;
    }

    &:hover {
      background: var(--color-input);
      transform: translateY(-3px);

      svg { transform: scale(1.15); }

      &::after {
        opacity: 1;
        transform: translate(-50%, 0) scale(1);
      }
    }

    &:active { transform: translateY(-1px) scale(.94); }

    &.router-link-active {
      background: var(--color-text-dark);
      color: var(--color-background-light);
    }
  }

  .header-actions {
    align-items: center;
    grid-column: 3;
    justify-self: end;
    background: var(--color-background-light);
    border-radius: 999px;
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.10);
    display: flex;
    flex: none;
    box-sizing: border-box;
    gap: 0.35rem;
    height: 42px;
    padding: 0.3rem 0.4rem 0.3rem 0.55rem;
  }

  .header-actions .switch-track {
    background: var(--color-input);
  }

  .header-logout {
    background: transparent;
    border: 0;
    border-radius: 999px;
    color: var(--color-text-dark);
    cursor: pointer;
    font: inherit;
    font-size: 0.85rem;
    font-weight: 600;
    letter-spacing: -0.01em;
    padding: 0.55rem 1rem;

    &:hover {
      background: var(--color-button-default);
      color: var(--color-button-text);
    }
  }

  @media screen and (max-width: 1100px) {
    .upper-navigation {
      display: flex;
      flex-wrap: wrap;
      justify-content: space-between;
      /* Keep the safe-area insets from the base rule: this
         shorthand used to override them, so on notched
         tablets/phones (<=1100px, incl. the mobile layout
         that inherits this) the header slid under the notch. */
      padding: calc(0.7rem + env(safe-area-inset-top, 0px))
        calc(1rem + env(safe-area-inset-right, 0px)) 0.7rem
        calc(1rem + env(safe-area-inset-left, 0px));
      row-gap: 0.6rem;
    }

    .header-nav {
      justify-content: center;
      margin: 0 auto;
      order: 3;
    }
  }

  /* Mobile (<=700px): nav moves to a floating pill at the bottom
     (user request 2026-12-12); everything else stays as-is. */
  @media screen and (max-width: 700px) {
    .upper-navigation {
      flex-wrap: nowrap;
    }

    .header-nav {
      bottom: calc(3.6rem + env(safe-area-inset-bottom, 0px));
      box-shadow: 0 14px 36px rgba(0, 0, 0, 0.18);
      left: 50%;
      margin: 0;
      order: initial;
      padding: 0.35rem 0.6rem;
      position: fixed;
      transform: translateX(-50%);
      z-index: 1002;
    }

    .header-nav__link {
      height: 46px;
      width: 46px;

      svg {
        height: 22px;
        width: 22px;
      }

      &::after {
        display: none;
      }

      &:hover {
        transform: none;

        svg { transform: none; }
      }
    }
  }

  @media screen and (max-width: 560px) {
    .brand__name, .brand__icon {
      display: none;
    }

    .header-logout {
      padding: 0.55rem 0.9rem;
    }
  }
</style>

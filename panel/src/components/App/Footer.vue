<template>
  <div>
    <footer v-if="authenticated && version && buildVariant" class="footer footer--stats">
      <span class="footer__statistic-name">RAM</span>
      <span class="footer__statistic-value">{{ memory }}</span>
      <span class="footer__separator">·</span>
      <span class="footer__statistic-name">Uptime</span>
      <span class="footer__statistic-value">{{ uptime }}</span>
    </footer>
    <footer v-if="authenticated && version && buildVariant" class="footer footer--version">
      <div v-if="authenticated && version && buildVariant" class="footer__statistic">
        <span class="footer__statistic-name">XRF</span>
        <span class="footer__statistic-value">{{ versionString }}</span>
      </div>
    </footer>
  </div>
</template>

<script>
  import { mapGetters } from 'vuex';
  import { ui } from '../../utils/ui';

  export default {
    name: 'AppFooter',
    data() {
      return {
        uiHash: ui.gitCommitHash,
      };
    },
    computed: {
      ...mapGetters({
        authenticated: 'auth/authenticated',
        version: 'xrf/version',
        buildVariant: 'xrf/buildVariant',
        memory: 'xrf/memory',
        uptime: 'xrf/uptime',
      }),
      versionString() {
        return `${this.version} - ${this.buildVariant} - ${this.uiHash}`;
      },
    },
  };
</script>

<style lang="scss">
  /* Floating version pill, bottom-right, sized to its text (user sketch 2026-12-11) */
  .footer {
    background: var(--color-background-light);
    border-radius: 999px;
    bottom: calc(1.2rem + env(safe-area-inset-bottom, 0px));
    box-shadow: 0 8px 24px rgba(0, 0, 0, 0.14);
    box-sizing: border-box;
    color: var(--color-text-secondary);
    font-size: 0.82em;
    padding: 0.65rem 1.15rem;
    position: fixed;
    width: fit-content;
    z-index: 95;
  }

  .footer--version {
    right: calc(1.2rem + env(safe-area-inset-right, 0px));
  }

  .footer--stats {
    left: calc(1.2rem + env(safe-area-inset-left, 0px));
    white-space: nowrap;
  }

  .footer__separator {
    margin: 0 0.45rem;
  }

  .footer__statistic {
    text-align: center;
    white-space: nowrap;
  }

  @media screen and (max-width: 700px) {
    .footer {
      bottom: calc(0.7rem + env(safe-area-inset-bottom, 0px));
      font-size: 0.72em;
      padding: 0.5rem 0.8rem;
    }

    .footer--version { right: calc(0.7rem + env(safe-area-inset-right, 0px)); }
    .footer--stats { left: calc(0.7rem + env(safe-area-inset-left, 0px)); }
  }

  /* Narrow phones (~360-390px): the RAM/uptime pill and the version
     pill share the row below the nav pill. Cap each at half the
     viewport and ellipsize instead of overlapping in the middle. */
  @media screen and (max-width: 480px) {
    .footer {
      font-size: 0.66em;
      max-width: calc(50vw - 1rem);
      overflow: hidden;
      padding: 0.45rem 0.65rem;
      text-overflow: ellipsis;
      white-space: nowrap;
    }

    .footer__statistic {
      overflow: hidden;
      text-overflow: ellipsis;
    }
  }

  .footer__statistic-name {
    color: var(--color-text-dark);
    font-weight: 700;
  }
</style>

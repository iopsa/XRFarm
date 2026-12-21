<template>
  <div class="app" :class="{ 'app--not-authorized': !authenticated, 'app--dark-mode': darkMode }">
    <AppHeader></AppHeader>
    <div class="dot-halo"></div>
    <div class="dot-glow"></div>
    <div class="edge-blur edge-blur--top"></div>
    <div class="edge-blur edge-blur--bottom"></div>

    <section class="content">
      <transition name="page" mode="out-in">
        <router-view :key="pageKey"></router-view>
      </transition>
      <AppFooter></AppFooter>
    </section>

    <AppModal></AppModal>
    <vue-snotify></vue-snotify>
  </div>
</template>

<script>
  import { mapGetters } from 'vuex';
  import AppHeader from './components/App/Header.vue';
  import AppFooter from './components/App/Footer.vue';
  import AppModal from './components/App/Modal.vue';
  import { STATUS } from './utils/getStatus';
  import { accentTextColors } from './utils/accentContrast';

  export default {
    name: 'App',
    metaInfo: {
      title: 'XinuRustyFarm',
      titleTemplate: 'XRF | %s',
    },
    components: {
      AppHeader, AppFooter, AppModal,
    },
    computed: {
      pageKey() {
        // Modal routes keep the Bots page mounted underneath; only real
        // page changes animate (user-approved preview 2026-12-13).
        return this.$route.meta.modal ? 'bots' : this.$route.name;
      },
      ...mapGetters({
        authenticated: 'auth/authenticated',
        darkMode: 'storage/darkMode',
        version: 'xrf/version',
        buildVariant: 'xrf/buildVariant',
        status: 'auth/status',
        bots: 'bots/bots',
        accent: 'storage/accent',
      }),
    },
    watch: {
      darkMode: {
        immediate: true,
        handler(value) {
          document.documentElement.style.setProperty('--color-background-dark', (value) ? '#242424' : '#f4efe6');
        },
      },
      $route: {
        immediate: true,
        handler(value) {
          document.body.style.overflowY = (value.meta.modal) ? 'hidden' : 'auto';
        },
      },
      accent: {
        immediate: true,
        handler(value) {
          // Validated + contrast-adjusted: a malformed stored
          // accent used to produce NaN rgb channels, and pale /
          // near-black custom accents were unreadable as text.
          const colors = accentTextColors(value);
          const root = document.documentElement.style;
          root.setProperty('--accent', colors.hex);
          root.setProperty('--accent-rgb', colors.rgb);
          root.setProperty('--accent-text-light', colors.light);
          root.setProperty('--accent-text-dark', colors.dark);
        },
      },
      bots: {
        immediate: true,
        handler(bots) {
          this.updateFavicon(bots.some(bot => bot.isConnected));
        },
      },
      status: {
        immediate: true,
        handler(value) {
          switch (value) {
            // Only an actually-invalid session goes to Setup.
            // Network/gateway/rate-limit blips keep the current
            // page (and its unsaved edits) mounted; the polls
            // retry on their own.
            case STATUS.FORBIDDEN:
            case STATUS.NO_IPC_PASSWORD:
            case STATUS.UNAUTHORIZED:
              if (this.$route.name && this.$route.name !== 'setup') {
                // Preserve the current page/modal so re-login
                // returns here instead of dropping to Bots.
                const query = (this.$route.name !== 'home' && this.$route.name !== 'welcome')
                  ? { redirect: this.$route.fullPath } : {};
                this.$router.replace({ name: 'setup', query });
              }
              break;
          }
        },
      },
    },
    mounted() {
      // Spotlight dot grid (user-approved preview 2026-12-12): dots near
      // the cursor glow orange. Large layouts with a fine pointer only;
      // radius 140px (20% of the preview slider), strength 0.30 (lowest).
      // The queries are watched, not sampled once: starting narrow
      // and resizing/rotating into a large layout used to leave the
      // spotlight permanently off until a reload (and shrinking
      // left its listeners running on a layout it hides on).
      if (!window.matchMedia) return;
      this._dotGlowQueries = [
        window.matchMedia('(hover: hover) and (pointer: fine) and (min-width: 701px)'),
        // Reduced motion: no cursor-following glow loop. (The
        // locked radius/strength are unchanged for everyone else.)
        window.matchMedia('(prefers-reduced-motion: reduce)'),
      ];
      this._dotGlowQueryChange = () => {
        if (this._dotGlowQueries[0].matches && !this._dotGlowQueries[1].matches) {
          this.setupDotGlow();
        } else {
          this.teardownDotGlow();
        }
      };
      this._dotGlowQueries.forEach(query => {
        if (query.addEventListener) query.addEventListener('change', this._dotGlowQueryChange);
        else if (query.addListener) query.addListener(this._dotGlowQueryChange);
      });
      this._dotGlowQueryChange();
    },
    beforeDestroy() {
      this.teardownDotGlow();
      if (this._dotGlowQueries && this._dotGlowQueryChange) {
        this._dotGlowQueries.forEach(query => {
          if (query.removeEventListener) query.removeEventListener('change', this._dotGlowQueryChange);
          else if (query.removeListener) query.removeListener(this._dotGlowQueryChange);
        });
      }
      this._dotGlowQueries = null;
      this._dotGlowQueryChange = null;
    },
    methods: {
      setupDotGlow() {
        if (this._dotGlowMove) return;
        const root = this.$el;
        let tx = window.innerWidth / 2;
        let ty = window.innerHeight * 0.4;
        let x = tx;
        let y = ty;
        let running = false;
        // Always on (user decision 2026-12-13): the glow never fades out,
        // it just follows the cursor with a slight lag. The rAF loop
        // itself pauses once the glow has settled on a still cursor
        // (and while the tab is hidden) and resumes on the next move:
        // identical visuals while moving, no 60fps wakeups at idle.
        root.style.setProperty('--dot-alpha', '1');
        root.style.setProperty('--dot-scale', '1');
        const loop = () => {
          x += (tx - x) * 0.16;
          y += (ty - y) * 0.16;
          root.style.setProperty('--dot-x', `${x}px`);
          root.style.setProperty('--dot-y', `${y}px`);
          if (Math.abs(tx - x) < 0.1 && Math.abs(ty - y) < 0.1) {
            x = tx;
            y = ty;
            root.style.setProperty('--dot-x', `${x}px`);
            root.style.setProperty('--dot-y', `${y}px`);
            running = false;
            this._dotGlowRaf = null;
            return;
          }
          this._dotGlowRaf = requestAnimationFrame(loop);
        };
        const start = () => {
          if (running || document.hidden) return;
          running = true;
          this._dotGlowRaf = requestAnimationFrame(loop);
        };
        this._dotGlowMove = e => {
          tx = e.clientX;
          ty = e.clientY;
          start();
        };
        this._dotGlowVisibility = () => {
          if (document.hidden) {
            if (this._dotGlowRaf) cancelAnimationFrame(this._dotGlowRaf);
            this._dotGlowRaf = null;
            running = false;
          } else {
            start();
          }
        };
        window.addEventListener('pointermove', this._dotGlowMove, { passive: true });
        document.addEventListener('visibilitychange', this._dotGlowVisibility);
        start();
      },
      teardownDotGlow() {
        if (this._dotGlowMove) window.removeEventListener('pointermove', this._dotGlowMove);
        if (this._dotGlowVisibility) document.removeEventListener('visibilitychange', this._dotGlowVisibility);
        if (this._dotGlowRaf) cancelAnimationFrame(this._dotGlowRaf);
        this._dotGlowMove = null;
        this._dotGlowVisibility = null;
        this._dotGlowRaf = null;
      },
      // Live favicon (user-approved polish preview 2026-12-13): green
      // dot on the tab icon while any bot is connected.
      updateFavicon(online) {
        if (this._faviconOnline === online) return;
        this._faviconOnline = online;
        const link = document.querySelector('link[rel="shortcut icon"]');
        if (!link) return;
        if (!online) {
          link.href = `${window.__BASE_PATH__ || '/'}images/logo.png`;
          return;
        }
        const img = new Image();
        img.onload = () => {
          const canvas = document.createElement('canvas');
          canvas.width = 64;
          canvas.height = 64;
          const ctx = canvas.getContext('2d');
          ctx.drawImage(img, 0, 0, 64, 64);
          ctx.fillStyle = '#22c55e';
          ctx.beginPath();
          ctx.arc(52, 52, 10, 0, Math.PI * 2);
          ctx.fill();
          ctx.lineWidth = 4;
          ctx.strokeStyle = '#f4efe6';
          ctx.stroke();
          link.href = canvas.toDataURL('image/png');
        };
        img.src = `${window.__BASE_PATH__ || '/'}images/logo.png`;
      },
    },
  };
</script>

<style lang="scss">
  @import './style/settings';
  @import './style/components';

  :root {
    --accent: #e86a2c;
    --accent-rgb: 232, 106, 44;
    --navigation-height: #{$size-navigation-small};
    --color-theme: #0a0a0a;
    --color-theme-dark: #0a0a0a;
    --color-theme-light: #2b2b2b;
    --color-text: #{$color-text};
    --color-text-dark: #0a0a0a;
    --color-text-info: #a84310;
    --color-text-secondary: #6f675a;
    --color-text-disabled: #71685b;
    /* Accent as TEXT on light surfaces: the raw accent is
       ~2.8:1 there. Darkened toward black it clears AA while
       glows/borders keep the pure accent. */
    --accent-text: var(--accent-text-light, #9a4416);
    --color-border: #e3dac8;
    --color-background: #f4efe6;
    --color-background-modal: #fffdf8;
    --color-background-light: #fffdf8;
    --color-background-dark: #f4efe6;
    --color-navigation: #0a0a0a;
    --color-navigation-dark: #{darken(#222d32, 3)};
    --color-navigation-darker: #{darken(#222d32, 10)};

    --color-button-cancel: #{$color-theme-red};
    --color-button-cancel-active: #{lighten($color-theme-red, 5)};
    --color-button-default: #0a0a0a;
    --color-button-text: #fff;
    --color-input: #efe9db;

  }

  html {
    font-family: Inter, -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, "Helvetica Neue", Arial, sans-serif;
    /* Percentage, not px: a fixed 16px (dropping to 12px on
       small screens) overrode the user's browser font-size
       setting, so text scaling did nothing. */
    font-size: 100%;
    height: 100%;
  }

  body {
    background: var(--color-background-dark);
    height: 100%;
    margin: 0;
  }

  @media screen and (max-height: 835px), screen and (max-width: 1366px) {
    html {
      font-size: 87.5%;
    }
  }

  @media screen and (max-height: 720px), screen and (max-width: 1000px) {
    html {
      font-size: 75%;
    }
  }

  /* Polish pack (user-approved preview 2026-12-13): brand selection,
     focus glow, slim rounded scrollbar. */
  ::selection {
    background: rgba(var(--accent-rgb), 0.28);
  }

  input:focus:not(.terminal__input), textarea:focus, select:focus {
    /* The ring uses the contrast-adjusted accent: a pale custom
       accent's raw glow was nearly invisible on light surfaces
       (and a near-black one on dark). Glow stays pure accent. */
    box-shadow: 0 0 0 2px var(--accent-text), 0 0 0 5px rgba(var(--accent-rgb), 0.35);
    outline: none;
    transition: box-shadow 0.25s;
  }

  ::-webkit-scrollbar {
    background-color: transparent;
    height: 6px;
    width: 6px;
  }

  ::-webkit-scrollbar-track {
    background: transparent;
  }

  ::-webkit-scrollbar-thumb {
    background: rgba(140, 128, 105, 0.45);
    border-radius: 999px;
  }

  ::-webkit-scrollbar-thumb:hover {
    background: rgba(var(--accent-rgb), 0.7);
  }

  html {
    scrollbar-color: rgba(140, 128, 105, 0.45) transparent;
    scrollbar-width: thin;
  }

  a {
    text-decoration: none;
  }

  .app {
    background-color: var(--color-background);
    background-image: radial-gradient(circle, rgba(60, 48, 28, 0.09) 1px, transparent 1.4px);
    background-size: 22px 22px;
    color: var(--color-text-dark);
    width: 100%;
    -webkit-overflow-scrolling: touch;
  }

  .app--dark-mode {
    background-image: radial-gradient(circle, rgba(255, 255, 255, 0.07) 1px, transparent 1.4px);
    --color-background: #242424;
    --color-background-light: #2e2e2e;
    --color-background-modal: #2b2b2b;
    --color-text: #fff;
    --color-text-dark: #fff;
    --color-text-info: #ffa500;
    --accent-text: var(--accent-text-dark, #f0a06a);
    --color-border: rgba(255, 255, 255, .1);
    --color-text-secondary: #a8a29a;
    --color-text-disabled: #8a857c;
    --color-button-default: #fff;
    --color-button-text: #0a0a0a;
    --color-input: #383838;
    --color-theme: #fff;
    --color-theme-dark: #fff;
    --color-theme-light: #e6e6e6;
  }

  .content {
    box-sizing: border-box;
    display: grid;
    /* minmax(0, 1fr): a plain 1fr row grows past the viewport
       when the fullheight main asks for 100dvh, giving the
       document its own scrollbar on top of the main's. */
    grid-template-rows: minmax(0, 1fr) auto;
    grid-template-areas: 'main' 'footer';
    /* dvh tracks the mobile browser chrome collapsing/expanding;
       plain vh sized the page under the URL bar. */
    /* Fixed height, not min-height: the page itself never
       scrolls (the fullheight main is the scrollport), so
       mobile no longer double-scrolls document + main. */
    height: 100vh;
    height: 100dvh;
    padding-top: 4.5rem;
    position: relative;
    transition: ease-in-out padding .3s;

    > main {
      box-sizing: border-box;
      grid-area: main;
      min-width: 0;

      &.main-container--fullheight {
        /* Fill the grid row the content padding already
           carved out (header top, mobile nav bottom,
           safe-area insets): subtracting fixed rem values
           here double-counted them and overflowed. */
        height: 100%;
        min-height: 0;
      }
    }

    @media screen and (max-width: 1100px) {
      padding-top: calc(8rem + env(safe-area-inset-top, 0px));
    }

    /* Mobile: nav lives at the bottom, so the top only needs room
       for the brand/actions row; extra bottom room for the nav pill. */
    @media screen and (max-width: 700px) {
      padding-bottom: calc(9rem + env(safe-area-inset-bottom, 0px));
      padding-top: calc(4.8rem + env(safe-area-inset-top, 0px));
    }
  }

  /* Smooth blur fade where content passes under the floating header/bottom
     (user request 2026-12-11; top matched to bottom quality 2026-12-13).
     The pills themselves are opaque; all blur comes from these strips.
     Top used to look worse: its strip was taller (7.5rem) with the mask
     fully opaque for only 35%, so behind the header pills the blur was
     already half faded, while the shorter bottom strip (5.5rem, mask 45%)
     kept full blur across its whole pill zone. Same recipe both ends now,
     with top geometry in px so the full-blur zone always covers the
     header row regardless of root font scaling. */
  .edge-blur {
    backdrop-filter: blur(12px) saturate(1.4);
    -webkit-backdrop-filter: blur(12px) saturate(1.4);
    left: 0;
    pointer-events: none;
    position: fixed;
    right: 0;
    z-index: 90;
  }

  .edge-blur--top {
    background: linear-gradient(to bottom, color-mix(in srgb, var(--color-background) 80%, transparent), transparent);
    height: 120px;
    mask-image: linear-gradient(to bottom, black 58%, transparent);
    -webkit-mask-image: linear-gradient(to bottom, black 58%, transparent);
    top: 0;
  }

  .edge-blur--bottom {
    background: linear-gradient(to top, color-mix(in srgb, var(--color-background) 80%, transparent), transparent);
    bottom: 0;
    height: 5.5rem;
    mask-image: linear-gradient(to top, black 45%, transparent);
    -webkit-mask-image: linear-gradient(to top, black 45%, transparent);
  }

  /* Two-row header: full-blur zone must cover both rows. */
  @media screen and (max-width: 1100px) {
    .edge-blur--top {
      height: calc(168px + env(safe-area-inset-top, 0px));
      mask-image: linear-gradient(to bottom, black 68%, transparent);
      -webkit-mask-image: linear-gradient(to bottom, black 68%, transparent);
    }
  }

  /* Mobile: single-row header on top, nav pill at the bottom; mirror
     the bottom strip exactly. */
  @media screen and (max-width: 700px) {
    .edge-blur--top {
      height: calc(5.5rem + env(safe-area-inset-top, 0px));
      mask-image: linear-gradient(to bottom, black 45%, transparent);
      -webkit-mask-image: linear-gradient(to bottom, black 45%, transparent);
    }
  }
  /* Spotlight dot grid: glowing dots around the cursor, large layouts
     with a fine pointer only (user-approved preview 2026-12-12).
     Radius 140px, strength 0.30 — the user's slider settings. */
  .dot-glow, .dot-halo {
    display: none;
    inset: 0;
    opacity: var(--dot-alpha, 0);
    pointer-events: none;
    position: fixed;
    z-index: 0;
  }

  @media (hover: hover) and (pointer: fine) and (min-width: 701px) {
    .dot-glow, .dot-halo {
      display: block;
    }

    .dot-glow {
      background-image: radial-gradient(circle, rgba(var(--accent-rgb), 0.30) 1.6px, transparent 2.2px);
      background-size: 22px 22px;
      mask-image: radial-gradient(circle calc(140px * var(--dot-scale, 1)) at var(--dot-x, 50%) var(--dot-y, 40%), black 0%, rgba(0, 0, 0, 0.55) 45%, transparent 72%);
      -webkit-mask-image: radial-gradient(circle calc(140px * var(--dot-scale, 1)) at var(--dot-x, 50%) var(--dot-y, 40%), black 0%, rgba(0, 0, 0, 0.55) 45%, transparent 72%);
    }

    .dot-halo {
      background: radial-gradient(circle calc(190px * var(--dot-scale, 1)) at var(--dot-x, 50%) var(--dot-y, 40%), rgba(var(--accent-rgb), 0.05), transparent 70%);
    }

    .app--dark-mode .dot-glow {
      background-image: radial-gradient(circle, rgba(var(--accent-rgb), 0.30) 1.6px, transparent 2.2px);
    }

    .app--dark-mode .dot-halo {
      background: radial-gradient(circle calc(190px * var(--dot-scale, 1)) at var(--dot-x, 50%) var(--dot-y, 40%), rgba(var(--accent-rgb), 0.07), transparent 70%);
    }
  }
  /* Page transition: fade + rise (user-approved preview 2026-12-13) */
  .page-enter-active {
    transition: opacity 0.38s cubic-bezier(0.22, 1, 0.36, 1), transform 0.38s cubic-bezier(0.22, 1, 0.36, 1);
  }

  .page-leave-active {
    transition: opacity 0.16s ease, transform 0.16s ease;
  }

  .page-enter {
    opacity: 0;
    transform: translateY(14px);
  }

  .page-leave-to {
    opacity: 0;
    transform: translateY(-6px);
  }

  /* Reduced motion, panel-wide: decorative animation and
     transitions stop instead of only the page transition.
     Loading spinners keep turning (they carry status), slower. */
  @media (prefers-reduced-motion: reduce) {
    .page-enter-active, .page-leave-active {
      transition: none;
    }

    *, *::before, *::after {
      animation-duration: 0.01ms !important;
      animation-iteration-count: 1 !important;
      scroll-behavior: auto !important;
      transition-duration: 0.01ms !important;
    }

    .fa-spin {
      animation-duration: 2s !important;
      animation-iteration-count: infinite !important;
    }

    .dot-glow, .dot-halo {
      display: none !important;
    }
  }
</style>

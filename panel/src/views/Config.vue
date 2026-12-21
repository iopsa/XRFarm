<template>
  <main class="main-container main-container--fullheight config-merged">
    <div class="config-page">
      <h1 class="config-page__title">{{ $t('configuration') }}</h1>
      <p class="config-page__subtitle">{{ $t('configuration-subtitle') }}</p>

      <ConfigTabs :tabs="tabs"></ConfigTabs>

      <section id="config-section-xrf" class="config-page__section" :aria-label="$t('xrf-config')">
        <XRFConfig ref="xrf" embedded></XRFConfig>
      </section>

      <section id="config-section-bans" class="config-page__section" :aria-label="$t('xrf-bans')">
        <XRFBans embedded></XRFBans>
      </section>

      <section id="config-section-ui" class="config-page__section" :aria-label="$t('ui-config')">
        <UIConfig ref="ui" embedded></UIConfig>
      </section>
    </div>

    <button v-magnetic="'translateX(-50%)'" type="button" class="button button--confirm config-merged__save" :disabled="saving" @click="saveAll">
      <FontAwesomeIcon v-if="saving" icon="spinner" spin></FontAwesomeIcon>
      <span v-else>{{ $t('save') }}</span>
    </button>
  </main>
</template>

<script>
  import XRFConfig from './XRFConfig.vue';
  import UIConfig from './UIConfig.vue';
  import XRFBans from './XRFBans.vue';
  import ConfigTabs from '../components/Config/Tabs.vue';
  import { clearDraft } from '../utils/configDraft';

  export default {
    name: 'Config',
    metaInfo() {
      return {
        title: this.$t('config'),
      };
    },
    components: {
      XRFConfig, UIConfig, XRFBans, ConfigTabs,
    },
    beforeRouteLeave(to, from, next) {
      if ((to.name === 'password-hash' || to.name === 'setup') && this.$refs.xrf) {
        this.$refs.xrf.stashUnsavedDraft();
        next();
        return;
      }
      if (this.hasUnsavedChanges()) {
        // eslint-disable-next-line no-alert
        if (!window.confirm(this.$t('config-unsaved-leave'))) {
          next(false);
          return;
        }
      }
      clearDraft('global');
      next();
    },
    data() {
      return {
        saving: false,
      };
    },
    computed: {
      tabs() {
        return [
          { id: 'config-section-xrf', label: this.$t('xrf-config') },
          { id: 'config-section-bans', label: this.$t('xrf-bans') },
          { id: 'config-section-ui', label: this.$t('ui-config') },
        ];
      },
    },
    created() {
      if (typeof window !== 'undefined') window.addEventListener('beforeunload', this.onBeforeUnload);
    },
    beforeDestroy() {
      if (typeof window !== 'undefined') window.removeEventListener('beforeunload', this.onBeforeUnload);
    },
    methods: {
      hasUnsavedChanges() {
        return !!((this.$refs.xrf && this.$refs.xrf.hasUnsavedChanges())
          || (this.$refs.ui && this.$refs.ui.hasUnsavedChanges()));
      },
      onBeforeUnload(event) {
        if (this.hasUnsavedChanges()) {
          event.preventDefault();
          event.returnValue = '';
        }
      },
      async saveAll() {
        if (this.saving) return;
        this.saving = true;

        try {
          // UI settings first (silent); XRF save may restart the app,
          // which reloads the panel and applies the UI settings too.
          this.$refs.ui.applySettings();
          const xrfResult = await this.$refs.xrf.onSave();

          if (xrfResult === 'unchanged') {
            // XRF unchanged: finish with the normal UI save. No
            // reload: the IPC password lives in memory only, so
            // reloading logged the user out to Setup.
            await this.$refs.ui.save();
          } else if (xrfResult === 'failed') {
            // XRF save failed (the error was already shown): do not
            // reload, which would discard the XRF edits on screen.
            // The UI settings above were applied to the store, and
            // both editors keep their current values for a retry.
            this.$error(this.$t('config-xrf-save-failed'));
          }
          // 'saved': XRF is restarting; the setup page takes over.
        } finally {
          this.saving = false;
        }
      },
    },
  };
</script>

<style lang="scss">
  .config-merged {
    padding-bottom: 7em;
  }

  .config-merged .main-container {
    height: auto;
    min-height: 0;
    overflow: visible;
    padding-bottom: 0;
    padding-top: 0;
  }

  /* Sections stack as cards with even rhythm; the pill-tabs above
     scroll between them. */
  .config-page__section {
    margin-bottom: 1.25rem;

    &:last-of-type {
      margin-bottom: 0;
    }
  }

  .config-merged__save {
    bottom: calc(1.2rem + env(safe-area-inset-bottom, 0px));

    @media screen and (max-width: 700px) {
      bottom: calc(8.6rem + env(safe-area-inset-bottom, 0px));
    }
    box-shadow: 0 10px 28px rgba(0, 0, 0, 0.22);
    left: 50%;
    padding: 0.95em 2.6em;
    position: fixed;
    transform: translateX(-50%);
    z-index: 200;
  }
</style>

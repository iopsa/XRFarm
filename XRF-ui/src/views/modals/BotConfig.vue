<template>
  <main v-if="bot" class="main-container main-container--bot-config">
    <div class="bot-config-head">
      <img class="bot-config-head__avatar" decoding="async" :src="bot.avatarURL" :alt="bot.name">
      <div>
        <h2 v-tooltip="bot.name" class="bot-config-head__name">{{ bot.viewableName }}</h2>
        <p class="bot-config-head__status">
          <span class="bot-config-head__dot" :class="`bot-config-head__dot--${bot.status}`"></span>
          {{ bot.statusText }}
        </p>
      </div>
    </div>

    <h3 v-if="loading" class="subtitle">
      <FontAwesomeIcon icon="spinner" size="lg" spin></FontAwesomeIcon>
    </h3>

    <div v-else-if="loadError" class="container">
      <p class="subtitle">{{ $t('config-load-error') }}: {{ loadError }}</p>
      <div class="form-item">
        <div class="form-item__buttons form-item__buttons--center">
          <button class="button button--confirm" @click="loadConfig">{{ $t('retry') }}</button>
        </div>
      </div>
    </div>

    <div v-else class="container">
      <ConfigTabs v-if="displayCategories" :tabs="tabs"></ConfigTabs>

      <ConfigEditor
        ref="editor"
        :fields="fields"
        :model="model"
        :categories="displayCategories ? categories : null"
        :deleteDefaultValues="false"
        idPrefix="bot"
        @change="onEditorChange"
      ></ConfigEditor>

      <div class="form-item form-item--sticky-actions">
        <div class="form-item__buttons">
          <button class="button button--confirm" :disabled="loading || saving || !isLoaded" @click="onSave">
            <FontAwesomeIcon v-if="saving" icon="spinner" spin></FontAwesomeIcon>
            <span v-else>{{ $t('save') }}</span>
          </button>
          <router-link v-slot="{ navigate }" custom :to="{ name: 'bot-copy', params: { bot: bot.name } }">
            <!-- navigate needs the click event: vue-router's
                 guardEvent reads e.metaKey, so navigate() with
                 no argument throws and Copy silently did nothing -->
            <button class="button button--ghost" :disabled="!isLoaded" @click="isLoaded && navigate($event)">{{ $t('bot-copy') }}</button>
          </router-link>
        </div>
      </div>

      <!-- Static, in normal flow at the end of the form: only Save and
           Copy bot float/stick (user request 2026-12-12) -->
      <div class="form-item form-item--download-config">
        <div class="form-item__buttons">
          <button class="button button--link" :disabled="!isLoaded" @click="onDownload">
            {{ $t('download-raw-config') }}
          </button>
        </div>
      </div>
    </div>
  </main>
</template>

<script>
  import { mapGetters } from 'vuex';
  import ConfigEditor from '../../components/Config/Editor.vue';
  import ConfigTabs from '../../components/Config/Tabs.vue';
  import fetchConfigSchema from '../../utils/fetchConfigSchema';
  import loadParameterDescriptions from '../../utils/loadParameterDescriptions';
  import { downloadConfig } from '../../utils/download';
  import { botCategories, categorySlug } from '../../utils/configCategories';
  import isSameConfig from '../../utils/isSameConfig';
  import botNameError from '../../utils/botName';
  import * as configDraft from '../../utils/configDraft';
  import stripNumericUint64Twins from '../../utils/uint64';
  import botModal from '../../utils/botModal';

  export default {
    name: 'BotConfig',
    components: { ConfigEditor, ConfigTabs },
    mixins: [botModal],
    beforeRouteLeave(to, from, next) {
      // The encrypt helper (and an auth detour through Setup)
      // replaces this modal; stash unsaved edits so returning
      // restores them instead of reloading the saved config over
      // the top of them.
      if ((to.name === 'password-encrypt' || to.name === 'setup') && this.loadedBotName) {
        // Only a dirty model is stashed: an unchanged draft would
        // still hold the bot's secrets for no reason.
        if (this.hasUnsavedChanges()) configDraft.stashDraft(`bot:${this.loadedBotName}`, this.model, this.loadedSnapshot);
        else configDraft.clearDraft(`bot:${this.loadedBotName}`);
        next();
        return;
      }
      // Header nav / Copy / any other exit: guard unsaved edits
      // here too, not just on the modal's X/background/Escape.
      // _leaveConfirmed is set by the modal when it already asked.
      if (!this._leaveConfirmed && this.hasUnsavedChanges()) {
        // eslint-disable-next-line no-alert
        if (!window.confirm(this.$t('config-unsaved-leave'))) {
          next(false);
          return;
        }
      }
      this._leaveConfirmed = false;
      if (this.loadedBotName) configDraft.clearDraft(`bot:${this.loadedBotName}`);
      next();
    },
    data() {
      return {
        loading: false,
        saving: false,
        loadError: '',
        loadedSnapshot: null,
        dirty: false,
        loadSequence: 0,
        loadedBotName: null,
        fields: [],
        model: {},
        categories: botCategories,
      };
    },
    computed: {
      ...mapGetters({
        version: 'xrf/version',
        displayCategories: 'settings/displayCategories',
        bots: 'bots/bots',
      }),
      bot() {
        return this.$store.getters['bots/bot'](this.$route.params.bot);
      },
      botName() {
        return this.bot ? this.bot.name : null;
      },
      isLoaded() {
        return !this.loading && !this.loadError && !!this.bot && this.loadedBotName === this.bot.name;
      },
      // Pill-tabs for the cards the editor actually renders (same
      // non-empty rule as the editor), scrolling to each card.
      tabs() {
        const present = new Set(this.fields.map(field => field.param));
        const tabs = this.categories
          .filter(category => category.fields.some(field => present.has(field)))
          .map(category => ({ id: `bot-${categorySlug(category.name)}`, label: category.name }));

        const categorized = new Set(this.categories.reduce((all, category) => [...all, ...category.fields], []));
        if (this.fields.some(field => !categorized.has(field.param))) {
          tabs.push({ id: `bot-${categorySlug(this.$t('other'))}`, label: this.$t('other') });
        }

        return tabs;
      },
    },
    watch: {
      // Watch the bot name, not the route: a deep link/refresh can
      // create this modal before the first bots poll lands, and a
      // route watcher that returned early then never fired again
      // (the modal sat empty). The name also only changes on a
      // real bot switch, so polls replacing the bot object never
      // reload over unsaved edits.
      botName: {
        immediate: true,
        async handler(botName) {
          if (!botName) return;
          this._leaveConfirmed = false;
          await this.loadConfig();
        },
      },
    },
    methods: {
      async loadConfig() {
        // Bot-switch arrows can change the route while a load is in
        // flight. Tag each load with its bot and a sequence number
        // and discard stale results: the old early-return kept bot
        // A's model on screen under bot B, and Save then posted
        // A's config onto B.
        if (!this.bot) return;
        const botName = this.bot.name;
        this.loadSequence += 1;
        const sequence = this.loadSequence;
        this.loading = true;
        this.loadedBotName = null;
        // Clear the previous bot's model up front: a failed load
        // used to leave it on screen under the new bot's name,
        // and Download happily saved the wrong bot's config.
        this.loadError = '';
        this.loadedSnapshot = null;
        this.dirty = false;
        this.model = {};
        this.fields = [];

        try {
          const [
            { body: fields },
            { [botName]: { BotConfig: model } },
            descriptions,
          ] = await Promise.all([
            fetchConfigSchema('XRF.Steam.Storage.BotConfig'),
            this.$http.get(`bot/${encodeURIComponent(botName)}`),
            loadParameterDescriptions(this.version, this.$i18n.locale),
          ]);

          if (sequence !== this.loadSequence || !this.bot || this.bot.name !== botName) return;

          Object.keys(model).forEach(key => {
            if (key.startsWith('s_')) delete model[key.substr(2)];
          });

          this.model = model;
          this.loadedSnapshot = JSON.stringify(model);

          const draft = configDraft.takeDraft(`bot:${botName}`);
          if (draft) {
            // Deleted-in-draft keys stay deleted (see
            // mergeDraftModel); a spread merge resurrected them.
            this.model = configDraft.mergeDraftModel(this.model, draft);
            // Keep the snapshot the edits were made against as
            // the conflict base: if the server copy moved during
            // the hash/encrypt/auth detour, Save must refuse
            // instead of overwriting that change.
            if (draft.base) this.loadedSnapshot = JSON.stringify(draft.base);
          }

          // if we got routed to bot-config with params, we propably
          // came from PasswordEncrypt.vue and want to set password data from params
          if (Object.keys(this.$route.params).length !== 0) {
            // only set the values if they exist in the params
            if (typeof this.$route.params.steamPassword !== 'undefined') {
              this.model.SteamPassword = this.$route.params.steamPassword;
            }
            if (typeof this.$route.params.passwordFormat !== 'undefined') {
              this.model.PasswordFormat = this.$route.params.passwordFormat;
            }
          }

          // A restored draft / encrypt result is unsaved by
          // definition; an untouched load is not.
          this.dirty = !isSameConfig(this.model, JSON.parse(this.loadedSnapshot), { exact: true });

          const extendedFields = {
            GamesPlayedWhileIdle: { botName },
            SteamLogin: { placeholder: this.$t('keep-unchanged') },
            SteamPassword: { placeholder: this.$t('keep-unchanged') },
            SteamParentalCode: { placeholder: this.$t('keep-unchanged') },
          };

          this.fields = Object.keys(fields).map(key => {
            const description = (!descriptions[key])
              ? this.$t('description-not-found')
              : descriptions[key].replace(/<a href="/g, '<a target="_blank" rel="noreferrer noopener" href="');

            return { description, ...fields[key], ...(extendedFields[key] || []) };
          });

          // Sort the config properties alphabetically to make them easier to find when not using config categories
          if (!this.displayCategories) this.fields = this.fields.sort((a, b) => a.paramName.localeCompare(b.paramName));
          this.loadedBotName = botName;
        } catch (err) {
          if (sequence === this.loadSequence) {
            this.model = {};
            this.fields = [];
            this.loadedBotName = null;
            this.loadedSnapshot = null;
            this.loadError = err.message;
            this.$error(err.message);
          }
        } finally {
          if (sequence === this.loadSequence) this.loading = false;
        }
      },
      onEditorChange() {
        // A queued field watcher from the previous bot can emit
        // after a switch started loading the next one; that must
        // not mark the incoming bot dirty (or clean).
        if (this.isLoaded) this.dirty = true;
      },
      hasUnsavedChanges() {
        if (!this.isLoaded) return false;
        // Non-mutating: pending entries count, but asking never
        // commits them. A dirty flag whose model was edited back
        // to the loaded values is not unsaved work.
        if (this.$refs.editor && this.$refs.editor.hasPendingChanges()) return true;
        if (!this.dirty) return false;
        if (this.loadedSnapshot
          && isSameConfig(this.model, JSON.parse(this.loadedSnapshot), { exact: true })) return false;
        return true;
      },
      async onSave() {
        if (this.saving || this.loading) return;
        // Save only the bot this model was loaded for, even if the
        // route moved on while the save was being prepared.
        const botName = this.loadedBotName;
        if (!botName || !this.bot || this.bot.name !== botName) return;

        if (this.$refs.editor && !this.$refs.editor.flushPending()) {
          this.$error(this.$t('config-invalid-values'));
          return;
        }

        if (this.$refs.editor && !this.$refs.editor.isValid) {
          this.$error(this.$t('config-invalid-values'));
          return;
        }

        if (this.model.Name && this.model.Name !== botName) {
          const nameError = botNameError(this.model.Name);
          if (nameError === 'reserved') {
            this.$error(this.$t('bot-create-name-reserved', { name: this.model.Name }));
            return;
          }
          if (nameError) {
            this.$error(this.$t('bot-create-name-invalid'));
            return;
          }
          if (this.bots.some(bot => bot.name !== botName && bot.name.toLowerCase() === this.model.Name.toLowerCase())) {
            this.$error(this.$t('bot-create-name-exist', { name: this.model.Name }));
            return;
          }
        }

        this.saving = true;

        try {
          // Deep snapshot: edits made (or a bot switch) while the
          // save is in flight must not leak into this post, and
          // its completion must not clear the next bot's dirty
          // flag or snapshot.
          let model = stripNumericUint64Twins(JSON.parse(JSON.stringify(this.model)));
          let modelText = JSON.stringify(model);
          // fetch current bot config
          const { [botName]: { BotConfig: oldConfig } } = await this.$http.get(`bot/${encodeURIComponent(botName)}`);

          // we do not want to save identical config (exact: a
          // removed key is a change that must be posted)
          if (isSameConfig(model, oldConfig, { exact: true })) {
            this.$info(this.$t('config-no-changes'));
            configDraft.clearDraft(`bot:${botName}`);
            if (this.loadedBotName === botName) {
              this.loadedSnapshot = modelText;
              this.dirty = !isSameConfig(this.model, JSON.parse(modelText), { exact: true });
            }
            return;
          }

          // Whole-config conflict: another tab/session saved this
          // bot since we loaded it. Posting our whole model would
          // silently revert that change. Merge three-way instead:
          // non-overlapping edits combine and save; truly
          // conflicting keys offer a reload rather than locking
          // every retry against the same stale base forever.
          if (this.loadedBotName === botName && this.loadedSnapshot
            && !isSameConfig(JSON.parse(this.loadedSnapshot), oldConfig, { exact: true })) {
            const { merged, conflicts } = configDraft.mergeConfigChanges(JSON.parse(this.loadedSnapshot), model, oldConfig);
            if (conflicts.length) {
              this.$error(this.$t('config-conflict'));
              // eslint-disable-next-line no-alert
              if (window.confirm(this.$t('config-conflict-reload'))) await this.loadConfig();
              return;
            }
            model = stripNumericUint64Twins(JSON.parse(JSON.stringify(merged)));
            modelText = JSON.stringify(model);
            this.model = JSON.parse(JSON.stringify(merged));
            this.loadedSnapshot = JSON.stringify(oldConfig);
            this.$info(this.$t('config-conflict-merged'));
          }

          await this.$http.post(`bot/${encodeURIComponent(botName)}`, { botConfig: model });
          configDraft.clearDraft(`bot:${botName}`);
          if (this.loadedBotName === botName) {
            this.loadedSnapshot = modelText;
            // Edited again while saving: those edits are still
            // unsaved, so stay open and dirty.
            this.dirty = !isSameConfig(this.model, JSON.parse(modelText), { exact: true });
            if (!this.dirty && this.bot && this.bot.name === botName) this.$parent.back();
          }
        } catch (err) {
          this.$error(err.message);
        } finally {
          this.saving = false;
        }
      },
      async onDownload() {
        if (!this.isLoaded) return;
        downloadConfig(this.model, this.loadedBotName);
      },
    },
  };
</script>

<style lang="scss">
  .main-container--bot-config {
    max-width: 1000px;
  }

  /* Tabs stick below the modal close button, never under it:
     the close button sits at top 0.9em with a ~2em height, so
     its bottom edge is ~2.9rem from the sheet top at any root
     font size; 3.4rem clears it with a gap in every state
     (initial, manual scroll, after a tab click settles). The
     max-width clearance is kept as a second guard. */
  .main-container--bot-config .config-tabs {
    max-width: calc(100% - 3.25rem);
    top: 3.4rem;
  }
</style>

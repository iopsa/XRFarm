<template>
  <main class="main-container main-container--fullheight">
    <div class="mass-editor-page">
      <template v-if="loading || loadError || noBotsFound">
        <h1 class="config-page__title">{{ $t('mass-editor') }}</h1>
        <p class="config-page__subtitle">{{ $t('mass-editor-subtitle') }}</p>

        <section v-if="loading && !loadError" class="mass-card mass-editor__empty">
          <FontAwesomeIcon icon="spinner" size="lg" spin></FontAwesomeIcon>
        </section>

        <!-- A failed load must be visible: the error section used
             to sit inside a template that only rendered while
             loading/no-bots, so a failure fell through to an empty
             editor and the bots poll retried every 2.5s forever. -->
        <section v-else-if="loadError" class="mass-card mass-editor__empty">
          <h2 class="mass-card__title">{{ $t('mass-editor-load-error') }}</h2>
          <p class="mass-card__desc">{{ loadError }}</p>
          <p class="mass-card__desc">
            <button type="button" class="mass-editor__empty-link" :disabled="loading" @click="retryLoad">{{ $t('retry') }}</button>
          </p>
        </section>

        <section v-else-if="noBotsFound" class="mass-card mass-editor__empty">
          <h2 class="mass-card__title">{{ $t('mass-editor-no-bots') }}</h2>
          <p class="mass-card__desc">
            <a class="mass-editor__empty-link" @click="$router.push({ name: 'bot-create' })">{{ $t('mass-editor-create-bot') }}</a>
          </p>
        </section>
      </template>

      <template v-else>
        <h1 class="config-page__title">{{ $t('mass-editor') }}</h1>
        <p class="config-page__subtitle">{{ $t('mass-editor-subtitle') }}</p>

        <MassEditorSteps
          :selectedBots="selectedBots"
          :totalBots="bots.length"
          :selectedProperties="selectedProperties"
          @go="scrollToCard"
        ></MassEditorSteps>

        <MassEditorBots
          id="mass-editor-bots"
          :bots="sortedBots"
          :selectedBots="selectedBots"
          @update="updateSelectedBots"
          @select-all="selectAllBots"
          @deselect-all="deselectAllBots"
        ></MassEditorBots>

        <MassEditorSelect
          id="mass-editor-properties"
          :loading="loading"
          :selectedProperties="selectedProperties"
          :options="fields"
          @select="selectProperty"
          @remove="removeProperty"
          @update="updateModel"
        ></MassEditorSelect>

        <MassEditorValue
          id="mass-editor-values"
          ref="values"
          :selectedProperties="selectedProperties"
          :selectedBots="selectedBots"
          :categories="categories"
          :config="config"
          @change="dirty = true"
        ></MassEditorValue>

        <MassEditorCheck
          id="mass-editor-check"
          :config="config"
          :selectedBots="selectedBots"
          :selectedProperties="selectedProperties"
          :totalBots="bots.length"
        ></MassEditorCheck>
      </template>

      <!-- Inside .mass-editor-page on purpose: the --mass-* and
           --cfg-* variables are scoped to it, and the fixed pills
           rendered transparent when this bar sat outside it. -->
      <div v-if="!loading && !loadError && !noBotsFound" class="mass-editor__applybar">
        <button type="button" class="mass-editor__back" @click="scrollToCard('mass-editor-bots')">
          {{ $t('back') }}
        </button>
        <div v-tooltip.top="saveTitle">
          <button
            type="button"
            class="mass-editor__save"
            :class="{ 'mass-editor__save--saving': saving }"
            :disabled="isSaveDisabled"
            @click="onSave"
          >
            <FontAwesomeIcon v-if="saving" icon="spinner" spin></FontAwesomeIcon>
            <span>{{ saving ? savingText : saveText }}</span>
          </button>
        </div>
      </div>
    </div>
  </main>
</template>

<script>
  import Vue from 'vue';
  import { mapGetters } from 'vuex';
  import MassEditorSteps from '../components/MassEditor/Steps.vue';
  import MassEditorBots from '../components/MassEditor/Bots.vue';
  import MassEditorValue from '../components/MassEditor/Value.vue';
  import MassEditorCheck from '../components/MassEditor/Check.vue';
  import MassEditorSelect from '../components/MassEditor/Select.vue';
  import fetchConfigSchema from '../utils/fetchConfigSchema';
  import loadParameterDescriptions from '../utils/loadParameterDescriptions';
  import isSameConfig from '../utils/isSameConfig';
  import { botCategories } from '../utils/configCategories';
  import { BotStatus } from '../models/Bot';
  import stripNumericUint64Twins from '../utils/uint64';

  // One scrolling page (approved preview 2026-12-12): the four
  // wizard steps are stacked cards and everything stays mounted,
  // so selection, schema-default initial values, keep-unchanged
  // placeholders, validation, and the bot-by-bot save with
  // identical-config skipping behave exactly as the wizard did.
  export default {
    name: 'MassEditor',
    metaInfo() {
      return {
        title: this.$t('mass-editor'),
      };
    },
    components: {
      MassEditorSteps,
      MassEditorBots,
      MassEditorCheck,
      MassEditorSelect,
      MassEditorValue,
    },
    beforeRouteLeave(to, from, next) {
      if (this.hasUnsavedChanges()) {
        // eslint-disable-next-line no-alert
        if (!window.confirm(this.$t('config-unsaved-leave'))) {
          next(false);
          return;
        }
      }
      next();
    },
    data() {
      return {
        loading: true,
        fields: [],
        model: {},
        descriptions: {},
        categories: botCategories,
        config: {},
        selectedBots: [],
        selectedProperties: [],
        noBotsFound: false,
        loadError: '',
        loadStarted: false,
        loadAttempts: 0,
        loadRetryTimer: null,
        deletedLoadRetries: 0,
        saving: false,
        savingCount: 0,
        savedConfig: false,
        dirty: false,
      };
    },
    computed: {
      ...mapGetters({
        version: 'xrf/version',
        bots: 'bots/bots',
        orderDisabledBotsLast: 'settings/orderDisabledBotsLast',
        orderBotsNumeric: 'settings/orderBotsNumeric',
      }),
      sortedBots() {
        const bots = [...this.bots].sort(this.sortDefault());
        if (this.orderDisabledBotsLast) return bots.sort(this.sortByStatus());
        return bots;
      },
      isSaveDisabled() {
        return this.saving || this.selectedBots.length === 0 || this.selectedProperties.length === 0;
      },
      saveTitle() {
        if (this.selectedBots.length === 0) return this.$t('mass-editor-bots-disabled');
        if (this.selectedProperties.length === 0) return this.$t('mass-editor-properties-disabled');
        return null;
      },
      saveText() {
        return this.$t('mass-editor-save-to', { n: this.selectedBots.length });
      },
      savingText() {
        return this.$t('mass-editor-check-saving', { current: this.savingCount, all: this.selectedBots.length });
      },
    },
    watch: {
      // immediate: navigating here after the first poll has landed
      // must load at once. Polls that change nothing no longer
      // commit to the store, so waiting for the next bots change
      // could leave the spinner up forever.
      bots: {
        immediate: true,
        async handler() {
          // Keep the selection pointing at live bot objects: polls
          // replace them, and a deleted bot used to stay selected
          // (and get saved to) forever.
          const byName = new Map(this.bots.map(bot => [bot.name, bot]));
          const refreshed = this.selectedBots.filter(bot => byName.has(bot.name)).map(bot => byName.get(bot.name));
          if (refreshed.length !== this.selectedBots.length
            || refreshed.some((bot, index) => bot !== this.selectedBots[index])) {
            this.selectedBots = refreshed;
          }

          // 'this.bots' is sometimes empty after reload, then fills
          // in on the first poll. Load once bots exist; the old
          // loading-flag check never loaded if the empty state had
          // already been shown.
          if (!this.bots.length) {
            // Every bot went away (possibly the one the load is
            // reading): cancel any pending error retry and show
            // the empty state instead of spinning / erroring over
            // bots that no longer exist. An in-flight load checks
            // for its bot again when it settles (below) and
            // discards itself; the next bot to appear loads fresh
            // because loadStarted is cleared there / here when no
            // load is running.
            if (this.loadRetryTimer) clearTimeout(this.loadRetryTimer);
            this.loadRetryTimer = null;
            this.loadError = '';
            this.loadAttempts = 0;
            this.noBotsFound = true;
            this.loading = false;
          } else if (this.loadError) {
            // Bounded backoff/manual retry own recovery now; the
            // 2.5s bots poll must not hammer a failing load.
            this.noBotsFound = false;
          } else if (this.loadStarted) {
            this.noBotsFound = false;
          } else {
            this.noBotsFound = false;
            this.loading = true;
            await this.loadBotConfig();
          }
        },
      },
      selectedBots() {
        this.syncGamesPickerBot();
      },
    },
    created() {
      if (typeof window !== 'undefined') window.addEventListener('beforeunload', this.onBeforeUnload);
    },
    beforeDestroy() {
      if (typeof window !== 'undefined') window.removeEventListener('beforeunload', this.onBeforeUnload);
      if (this.loadRetryTimer) clearTimeout(this.loadRetryTimer);
    },
    methods: {
      sortDefault() {
        if (!this.orderBotsNumeric) return undefined;

        // eslint-disable-next-line func-names
        return function(a, b) {
          return a.name - b.name;
        };
      },
      sortByStatus() {
        // Order: farming -> online -> offline -> disabled
        // eslint-disable-next-line func-names
        return function(a, b) {
          if (a.status === b.status) return 0;

          if (a.status === BotStatus.DISABLED) return 1;
          if (b.status === BotStatus.DISABLED) return -1;

          if (a.status === BotStatus.FARMING) return -1;
          if (b.status === BotStatus.FARMING) return 1;

          if (a.status === BotStatus.ONLINE) return -1;

          return 1;
        };
      },
      retryLoad() {
        if (this.loadRetryTimer) clearTimeout(this.loadRetryTimer);
        this.loadRetryTimer = null;
        this.loadAttempts = 0;
        this.deletedLoadRetries = 0;
        this.loadError = '';
        this.loadStarted = false;
        if (!this.bots.length) {
          this.noBotsFound = true;
          this.loading = false;
          return;
        }
        this.loading = true;
        this.loadBotConfig();
      },
      scheduleLoadRetry() {
        // At most three automatic retries with backoff, then the
        // error stays up for a manual retry.
        if (this.loadAttempts > 3) return;
        const delay = [5000, 10000, 20000][this.loadAttempts - 1] || 20000;
        this.loadRetryTimer = setTimeout(() => {
          this.loadRetryTimer = null;
          this.loadError = '';
          if (!this.bots.length) {
            this.loadStarted = false;
            this.noBotsFound = true;
            this.loading = false;
            return;
          }
          this.loading = true;
          this.loadBotConfig();
        }, delay);
      },
      async loadBotConfig() {
        if (this.loadStarted) return;
        this.loadStarted = true;
        const firstBot = this.bots[0];
        if (!firstBot) {
          this.loadStarted = false;
          this.noBotsFound = true;
          this.loading = false;
          return;
        }

        let model;
        let fields;
        let descriptions;
        try {
          [
            { [firstBot.name]: { BotConfig: model } },
            { body: fields },
            descriptions,
          ] = await Promise.all([
            this.$http.get(`bot/${encodeURIComponent(firstBot.name)}`),
            fetchConfigSchema('XRF.Steam.Storage.BotConfig'),
            loadParameterDescriptions(this.version, this.$i18n.locale),
          ]);
        } catch (err) {
          this.loadStarted = false;
          // The bot this load was reading was deleted mid-fetch:
          // that is not a load failure to back off from, the next
          // bot in the poll is a perfectly good schema source.
          // Retry from it at once (bounded, so a farm being
          // emptied bot by bot cannot loop this forever) instead
          // of sitting on the error/spinner until the backoff
          // retries happen to land on a live bot.
          if (!this.bots.some(bot => bot.name === firstBot.name)) {
            if (this.bots.length && this.deletedLoadRetries < 5) {
              this.deletedLoadRetries += 1;
              this.loading = true;
              await this.loadBotConfig();
              return;
            }
            if (!this.bots.length) {
              this.noBotsFound = true;
              this.loading = false;
              return;
            }
          }
          this.loading = false;
          this.loadAttempts += 1;
          this.loadError = err.message;
          this.scheduleLoadRetry();
          return;
        }

        if (!model || typeof model !== 'object' || !fields || typeof fields !== 'object') {
          this.loadStarted = false;
          this.loading = false;
          this.loadAttempts += 1;
          this.loadError = this.$t('mass-editor-load-error');
          this.scheduleLoadRetry();
          return;
        }

        // Deleted while the fetch was in flight but it still
        // resolved: its model is not a live bot's defaults any
        // more. Reload from a bot that exists, or show the empty
        // state (clearing loadStarted so the next bot to appear
        // triggers a fresh load instead of a stuck editor).
        if (!this.bots.some(bot => bot.name === firstBot.name)) {
          this.loadStarted = false;
          if (this.bots.length && this.deletedLoadRetries < 5) {
            this.deletedLoadRetries += 1;
            this.loading = true;
            await this.loadBotConfig();
          } else if (!this.bots.length) {
            this.noBotsFound = true;
            this.loading = false;
          } else {
            this.loading = false;
            this.loadError = this.$t('mass-editor-load-error');
            this.scheduleLoadRetry();
          }
          return;
        }

        Object.keys(model).forEach(key => {
          if (key.startsWith('s_')) delete model[key.substr(2)];
        });

        this.model = model;

        const extendedFields = {
          SteamLogin: { placeholder: this.$t('keep-unchanged') },
          SteamPassword: { placeholder: this.$t('keep-unchanged') },
          SteamParentalCode: { placeholder: this.$t('keep-unchanged') },
        };

        // Identity fields are never mass-assignable: writing one
        // Name/SteamLogin to several bots renames them onto each
        // other / puts them all on one Steam account. They are
        // not offered, and select/save below refuse them again.
        this.fields = Object.keys(fields)
          .filter(key => !['Name', 'SteamLogin'].includes(key))
          .map(key => {
            const description = (!descriptions[key])
              ? this.$t('description-not-found')
              : descriptions[key].replace(/<a href="/g, '<a target="_blank" rel="noreferrer noopener" href="');

            return { description, ...fields[key], ...(extendedFields[key] || []) };
          });

        this.syncGamesPickerBot();
        this.noBotsFound = false;
        this.loadAttempts = 0;
        this.deletedLoadRetries = 0;
        this.loadError = '';
        this.loading = false;
      },
      // The idle-games picker searches through one bot (playable
      // rule, max 10): the first selected bot, else the first bot
      // the schema came from. Without a botName the editor falls
      // back to a plain tag input, as the old wizard did.
      syncGamesPickerBot() {
        const field = this.fields.find(field => field.param === 'GamesPlayedWhileIdle');
        if (!field) return;
        const bot = this.selectedBots[0] || this.bots[0];
        if (bot) Vue.set(field, 'botName', bot.name);
      },
      updateSelectedBots(bot) {
        const selectedBotNames = this.selectedBots.map(bot => bot.name);
        if (selectedBotNames.includes(bot.name)) {
          this.selectedBots = this.selectedBots.filter(selectedBot => selectedBot.name !== bot.name);
        } else {
          this.selectedBots.push(bot);
        }
      },
      // Scoped to the current search filter: "select all" while
      // filtering used to select every bot in the farm, including
      // the ones the search had hidden. Existing selections
      // outside the filter are kept.
      selectAllBots(filtered) {
        // An empty filter result is a real (empty) scope: select
        // none. Only a missing/non-array argument means "all".
        const pool = Array.isArray(filtered) ? filtered : this.bots;
        const names = new Set(this.selectedBots.map(bot => bot.name));
        this.selectedBots = [
          ...this.selectedBots,
          ...pool.filter(bot => !names.has(bot.name)),
        ];
      },
      deselectAllBots(filtered) {
        // Same empty-scope rule as select: deselecting an empty
        // filter removes none, never the whole selection.
        if (!Array.isArray(filtered)) {
          this.selectedBots = [];
          return;
        }
        const names = new Set(filtered.map(bot => bot.name));
        this.selectedBots = this.selectedBots.filter(bot => !names.has(bot.name));
      },
      hasUnsavedChanges() {
        if (!this.selectedProperties.length) return false;
        if (this.dirty) return true;
        // A pending (typed but uncommitted) value emits no
        // change, so the dirty flag alone missed it - notably
        // right after a save cleared dirty, leaving the page
        // silently discarded the half-typed entry.
        return !!(this.$refs.values && this.$refs.values.hasPendingChanges());
      },
      onBeforeUnload(event) {
        if (this.hasUnsavedChanges()) {
          event.preventDefault();
          event.returnValue = '';
        }
      },
      selectProperty(property) {
        if (['Name', 'SteamLogin'].includes(property.param)) return;
        this.dirty = true;
        // Initialize under paramName (the exact s_ twin for 64-bit
        // fields), reactively, with a cloned default. Keying by
        // param wrote the numeric SteamMasterClanID default 0 into
        // the save and zeroed the clan ID on every mass edit that
        // selected it; the editor binds paramName, so the numeric
        // key was never even shown.
        let value = (typeof property.defaultValue === 'object' && property.defaultValue !== null)
          ? JSON.parse(JSON.stringify(property.defaultValue))
          : property.defaultValue;
        if (property.type === 'uint64' && typeof value !== 'undefined' && value !== null) value = `${value}`;
        Vue.set(this.config, property.paramName, value);
      },
      removeProperty(property) {
        this.dirty = true;
        // Remove both keys: leaving the s_ twin behind meant a
        // deselected property was still written on save.
        Vue.delete(this.config, property.paramName);
        Vue.delete(this.config, property.param);
      },
      updateModel(model) {
        // Refuse identity fields even if a stale selection or a
        // crafted emit carries them.
        this.selectedProperties = model.filter(property => !['Name', 'SteamLogin'].includes(property.param));
        if (this.selectedProperties.length) this.dirty = true;
      },
      scrollToCard(id) {
        const el = document.getElementById(id);
        if (!el) return;

        // Scroll ONLY the inner container, never scrollIntoView:
        // that scrolls every scrollable ancestor and drags the
        // scrollport up under the fixed header (see Config/Tabs).
        const margin = parseFloat(window.getComputedStyle(el).scrollMarginTop) || 0;
        let scroller = el.parentElement;
        while (scroller && scroller !== document.body) {
          const style = window.getComputedStyle(scroller);
          if (/(auto|scroll)/.test(style.overflowY) && scroller.scrollHeight > scroller.clientHeight) break;
          scroller = scroller.parentElement;
        }

        if (!scroller || scroller === document.body) {
          const y = el.getBoundingClientRect().top + window.scrollY - margin;
          window.scrollTo({ top: Math.max(0, y), behavior: window.matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });
          return;
        }

        const top = scroller.scrollTop
          + (el.getBoundingClientRect().top - scroller.getBoundingClientRect().top)
          - margin;
        scroller.scrollTo({ top: Math.max(0, top), behavior: window.matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });
      },
      async onSave() {
        if (this.isSaveDisabled) return;

        if (this.$refs.values && !this.$refs.values.flushPending()) {
          this.$error(this.$t('config-invalid-values'));
          this.scrollToCard('mass-editor-values');
          return;
        }

        if (this.$refs.values && !this.$refs.values.validate()) {
          this.$error(this.$t('config-invalid-values'));
          this.scrollToCard('mass-editor-values');
          return;
        }

        // One SteamPassword written to many bots is almost never
        // intended (and breaks per-account passwords): confirm
        // explicitly before mass-assigning a non-empty one.
        const passwordField = this.selectedProperties.find(property => property.param === 'SteamPassword');
        if (passwordField && this.selectedBots.length > 1
          && this.config[passwordField.paramName]) {
          // eslint-disable-next-line no-alert
          if (!window.confirm(this.$t('mass-editor-password-confirm', { n: this.selectedBots.length }))) return;
        }

        // Snapshot: toggling bots/properties mid-save must not
        // change what this save writes or how it reports.
        const bots = [...this.selectedBots];
        const config = JSON.parse(JSON.stringify(this.config));
        const configText = JSON.stringify(config);
        const botNamesText = JSON.stringify(bots.map(bot => bot.name));
        const propertyNamesText = JSON.stringify(this.selectedProperties.map(property => property.paramName));
        const propertyCount = this.selectedProperties.length;

        this.saving = true;
        this.savedConfig = false;
        let failures = 0;

        try {
          // Bounded parallelism: each bot still does its own
          // fetch-compare-post (identical-config skipping,
          // keep-unchanged secrets and 64-bit twin stripping are
          // per-bot and unchanged), but 50 bots no longer queue
          // 100 sequential requests. Four at a time keeps the
          // server load and error toasts manageable; progress
          // counts bots started, as the sequential loop did.
          let nextIndex = 0;
          const worker = async () => {
            while (nextIndex < bots.length) {
              const bot = bots[nextIndex];
              nextIndex += 1;
              this.savingCount += 1;
              // eslint-disable-next-line no-await-in-loop
              if (!await this.saveConfigForBot(config, bot)) failures += 1;
            }
          };
          await Promise.all(
            Array.from({ length: Math.min(4, bots.length) }, () => worker()),
          );
        } finally {
          this.saving = false;
          this.savingCount = 0;
        }

        if (failures) this.$error(this.$t('mass-editor-check-partial', { n: failures, m: bots.length }));
        else if (this.savedConfig) this.$success(this.$t('mass-editor-check-saved', { n: bots.length }));
        else this.$info(this.$t('mass-editor-check-not-saved', { n: propertyCount, m: bots.length }));
        // Edits made while the save was in flight were not part
        // of the snapshot it wrote: they stay dirty (and keep the
        // leave guard armed) instead of being marked saved.
        if (!failures) {
          this.dirty = JSON.stringify(this.config) !== configText
            || JSON.stringify(this.selectedBots.map(bot => bot.name)) !== botNamesText
            || JSON.stringify(this.selectedProperties.map(property => property.paramName)) !== propertyNamesText
            // Typed into a field while the save ran but not yet
            // committed into the config snapshot it wrote.
            || !!(this.$refs.values && this.$refs.values.hasPendingChanges());
        }

        this.savedConfig = false;
      },
      async saveConfigForBot(config, bot) {
        try {
          // fetch current bot config
          const { [bot.name]: { BotConfig: oldConfig } } = await this.$http.get(`bot/${encodeURIComponent(bot.name)}`);

          const changes = { ...config };
          // Last line of defence: identity fields never mass-write.
          delete changes.Name;
          delete changes.SteamLogin;
          // Keep-unchanged fields: an empty value means "leave each
          // bot's own login/password/PIN alone", never overwrite
          // them with empty strings.
          ['SteamLogin', 'SteamPassword', 'SteamParentalCode'].forEach(field => {
            if (changes[field] === '' || changes[field] === null || typeof changes[field] === 'undefined') delete changes[field];
          });

          // we do not want to save identical config
          if (isSameConfig(changes, oldConfig)) return true;

          // Merge over the bot's own config, then strip the rounded
          // numeric 64-bit twins: only the exact s_ string may be
          // posted, so an unrelated mass edit can never corrupt or
          // zero SteamMasterClanID.
          const botConfig = stripNumericUint64Twins({ ...oldConfig, ...changes });

          await this.$http.post(`bot/${encodeURIComponent(bot.name)}`, { botConfig });

          this.savedConfig = true;
          return true;
        } catch (err) {
          this.$error(err.message);
          return false;
        }
      },
    },
  };
</script>

<template>
  <main v-if="bot" class="main-container main-container--bot-copy">
    <h2 class="title">{{ $t('bot-new') }}</h2>

    <div v-if="creating" class="container bot-create-progress">
      <div class="bot-create-progress__spinner">
        <FontAwesomeIcon icon="spinner" size="3x" spin></FontAwesomeIcon>
      </div>

      <p class="bot-create-progress__status" role="status" aria-live="polite">{{ statusText }}</p>

      <div class="form-item">
        <label class="form-item__label" for="guard-code">{{ $t('bot-create-code-label') }}</label>
        <input id="guard-code" v-model="guardCode" class="form-item__input" type="text" autocomplete="one-time-code" @keyup.enter="submitCode">
      </div>

      <div class="form-item">
        <div class="form-item__buttons">
          <button class="button button--confirm" :disabled="!guardCode || codeSubmitting" @click="submitCode">
            <FontAwesomeIcon v-if="codeSubmitting" icon="spinner" spin></FontAwesomeIcon>
            <span v-else>{{ $t('bot-create-code-submit') }}</span>
          </button>

          <button class="button button--cancel pull-right" :disabled="cancelling" @click="cancelCreate">{{ $t('cancel') }}</button>
        </div>
      </div>

      <p v-if="cancelError" class="bot-create-progress__error">{{ cancelError }}</p>
      <p v-else-if="codeRejected" class="bot-create-progress__error">{{ $t('bot-create-code-incorrect') }}</p>
      <p v-else-if="codeSent" class="bot-create-progress__info">{{ $t('bot-create-code-sent') }}</p>
      <p v-else-if="awaitingApproval" class="bot-create-progress__info">{{ $t('bot-create-approval-or-code') }}</p>
    </div>

    <div v-else-if="createError" class="container bot-create-progress">
      <p class="bot-create-progress__status">{{ $t('bot-create-failed') }}</p>
      <p class="bot-create-progress__error" role="alert">{{ createError }}</p>

      <div class="form-item">
        <div class="form-item__buttons form-item__buttons--center">
          <button class="button button--confirm" @click="retryCreate">{{ $t('retry') }}</button>
          <button class="button" @click="editCreate">{{ $t('back') }}</button>
          <button class="button" @click="$parent.close(false, true)">{{ $t('bot-create-close') }}</button>
        </div>
      </div>
    </div>

    <div v-if="!creating && !createError" class="container">
      <p class="container-description">{{ $t('bot-new-copy', {name: bot.name}) }}</p>

      <p v-if="sameAccountBot" class="bot-copy-warning">{{ $t('bot-copy-same-account', { name: sameAccountBot }) }}</p>

      <ConfigEditor ref="editor" :fields="fields" :model="model" :categories="displayCategories ? categories : null"></ConfigEditor>

      <div class="form-item">
        <div class="form-item__buttons">
          <button class="button button--confirm" @click="onCreate">{{ $t('create') }}</button>

          <router-link v-slot="{ navigate }" custom :to="{ name: 'bot-config', params: { bot: bot.name } }">
            <button class="button button--cancel" @click="_leaveConfirmed = true; navigate($event)">{{ $t('cancel') }}</button>
          </router-link>
        </div>
      </div>
    </div>
  </main>
</template>

<script>
  import { mapGetters } from 'vuex';
  import ConfigEditor from '../../components/Config/Editor.vue';
  import botExists from '../../utils/botExists';
  import botNameError from '../../utils/botName';
  import botCreation from '../../utils/botCreation';
  import parameterDescriptions from '../../utils/parameterDescriptions';
  import { newBotCategories } from '../../utils/configCategories';
  import stripNumericUint64Twins from '../../utils/uint64';
  import botModal from '../../utils/botModal';

  export default {
    name: 'BotCopy',
    components: { ConfigEditor },
    mixins: [botCreation, botModal],
    beforeRouteLeave(to, from, next) {
      if (!this._leaveConfirmed && !this.creating && this.hasUnsavedChanges()) {
        // eslint-disable-next-line no-alert
        if (!window.confirm(this.$t('config-unsaved-leave'))) {
          next(false);
          return;
        }
      }
      this._leaveConfirmed = false;
      next();
    },
    data() {
      const fields = [
        {
          defaultValue: '',
          param: 'Name',
          paramName: 'Name',
          type: 'string',
          description: this.$t('name-description'),
        },
        {
          defaultValue: '',
          param: 'SteamLogin',
          paramName: 'SteamLogin',
          type: 'string',
          description: parameterDescriptions.SteamLogin,
        },
        {
          defaultValue: '',
          param: 'SteamPassword',
          paramName: 'SteamPassword',
          type: 'string',
          description: parameterDescriptions.SteamPassword,
        },
      ];

      return {
        categories: newBotCategories,
        fields,
        model: {},
        sourceBotName: null,
      };
    },
    computed: {
      ...mapGetters({
        displayCategories: 'settings/displayCategories',
        bots: 'bots/bots',
      }),
      // The copy starts as a clone of the source, SteamLogin
      // included: creating it unchanged puts two bots on one
      // Steam account, which fight over the login. Warn while
      // the login matches any existing bot's, and confirm on
      // create if it still does.
      sameAccountBot() {
        const login = `${this.model.SteamLogin || ''}`.trim().toLowerCase();
        if (!login) return null;
        const match = this.bots.find(bot => bot.config
          && `${bot.config.SteamLogin || ''}`.trim().toLowerCase() === login);
        return match ? match.name : null;
      },
      bot() {
        return this.$store.getters['bots/bot'](this.$route.params.bot);
      },
      botName() {
        return this.bot ? this.bot.name : null;
      },
    },
    watch: {
      // Watch the bot name, not the route: a deep link/refresh can
      // create this modal before the first bots poll lands, and a
      // route watcher that returned early then never fired again
      // (the form stayed empty). The name only changes on a real
      // source switch, so polls never overwrite edits.
      botName: {
        immediate: true,
        handler(botName) {
          if (!botName || !this.bot) return;
          this.sourceBotName = botName;
          // Deep copy: assigning the source bot's config object by
          // reference made every edit in this form mutate the source
          // bot's stored config (and Name/Login/Password overwrote it).
          // Strip the rounded numeric 64-bit twin so the copy posts
          // only the exact s_ string.
          this.model = stripNumericUint64Twins(JSON.parse(JSON.stringify(this.bot.config || {})));
          delete this.model.Name;
        },
      },
    },
    methods: {
      hasUnsavedChanges() {
        if (this.creating) return false;
        // Any typed name or a login/password diverging from the
        // source clone is work that closing would discard.
        if (this.model.Name) return true;
        if (this.$refs.editor && this.$refs.editor.hasPendingChanges()) return true;
        const source = (this.bot && this.bot.config) || {};
        return ['SteamLogin', 'SteamPassword'].some(field => this.model[field] !== source[field]);
      },
      async onCreate() {
        if (this.creating) return;
        // Only create from the source this form was loaded for.
        if (!this.bot || this.sourceBotName !== this.bot.name) return;

        if (this.$refs.editor && !this.$refs.editor.flushPending()) {
          this.$error(this.$t('config-invalid-values'));
          return;
        }

        if (this.$refs.editor && !this.$refs.editor.isValid) {
          this.$error(this.$t('config-invalid-values'));
          return;
        }

        const config = stripNumericUint64Twins(JSON.parse(JSON.stringify(this.model)));
        delete config.Name;
        const name = this.model.Name;

        if (!name) {
          this.$error(this.$t('bot-create-name'));
          return;
        }

        const nameError = botNameError(name);
        if (nameError === 'reserved') {
          this.$error(this.$t('bot-create-name-reserved', { name }));
          return;
        }
        if (nameError) {
          this.$error(this.$t('bot-create-name-invalid'));
          return;
        }

        if (botExists(this.bots, name)) {
          this.$error(this.$t('bot-create-name-exist', { name }));
          return;
        }

        if (!config.SteamLogin || !`${config.SteamLogin}`.trim()) {
          this.$error(this.$t('bot-create-login'));
          return;
        }

        if (!config.SteamPassword) {
          this.$error(this.$t('bot-create-password'));
          return;
        }

        if (this.sameAccountBot) {
          // eslint-disable-next-line no-alert
          if (!window.confirm(this.$t('bot-copy-same-account-confirm', { name: this.sameAccountBot }))) return;
        }

        this.beginCreation(name);

        try {
          await this.$http.post(`bot/${encodeURIComponent(name)}`, { botConfig: config }, { timeout: 120000 });
          this.creationPostResolved();
        } catch (err) {
          this.creationPostFailed(err);
        }
      },
    },
  };
</script>

<style lang="scss">
  .main-container--bot-copy {
    max-width: 1000px;
  }

  .container-description {
    text-align: center;
    margin-bottom: 2em;
  }

  .bot-copy-warning {
    background: rgba(var(--accent-rgb), 0.12);
    border: 1.5px dashed rgba(var(--accent-rgb), 0.55);
    border-radius: 14px;
    font-size: 0.9em;
    line-height: 1.55;
    margin: -1em 0 1.4em;
    padding: 0.9rem 1rem;
    text-align: center;
  }

  .bot-create-progress {
    text-align: center;
  }

  .bot-create-progress__spinner {
    margin: 1em 0;
  }

  .bot-create-progress__status {
    margin-bottom: 1.5em;
  }

  .bot-create-progress__error {
    margin-bottom: 1.5em;
    word-break: break-word;
  }

</style>

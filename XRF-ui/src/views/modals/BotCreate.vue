<template>
  <main class="main-container main-container--bot-create">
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

    <div v-else class="container">
      <p class="bot-create-subtitle">{{ $t('bot-create-subtitle') }}</p>

      <ConfigEditor ref="editor" bare :fields="fields" :model="model"></ConfigEditor>

      <p class="bot-create-note">
        <span class="bot-create-note__dot"></span>
        <span>{{ $t('bot-create-note') }}</span>
      </p>

      <div class="form-item">
        <div class="form-item__buttons bot-create-actions">
          <button class="button button--confirm" @click="onCreate">{{ $t('bot-create-button') }}</button>
          <button class="button button--cancel" @click="$parent.close(false, true)">{{ $t('cancel') }}</button>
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

  export default {
    name: 'BotCreate',
    components: { ConfigEditor },
    mixins: [botCreation],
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
      // Slim create form (user request 2026-12-19): only what is
      // needed to connect. Everything else takes schema defaults
      // and is set afterwards in the bot config, same field set
      // BotCopy already used.
      const fields = [
        {
          defaultValue: '',
          label: 'Bot name',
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
        fields,
        model: {},
      };
    },
    computed: {
      ...mapGetters({
        bots: 'bots/bots',
      }),
    },
    mounted() {
      const botNameField = document.getElementById('Name');
      if (botNameField) botNameField.focus();
    },
    methods: {
      hasUnsavedChanges() {
        if (this.creating) return false;
        if (this.model.Name || this.model.SteamLogin || this.model.SteamPassword) return true;
        return !!(this.$refs.editor && this.$refs.editor.hasPendingChanges());
      },
      async onCreate() {
        if (this.creating) return;

        if (this.$refs.editor && !this.$refs.editor.flushPending()) {
          this.$error(this.$t('config-invalid-values'));
          return;
        }

        if (this.$refs.editor && !this.$refs.editor.isValid) {
          this.$error(this.$t('config-invalid-values'));
          return;
        }

        const { Name: name, ...config } = JSON.parse(JSON.stringify(this.model));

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

        if (!config.SteamLogin) {
          this.$error(this.$t('bot-create-login'));
          return;
        }

        if (!config.SteamPassword) {
          this.$error(this.$t('bot-create-password'));
          return;
        }

        // The schema default for Enabled is false, which would
        // create a disabled bot that never connects. A new bot is
        // created enabled and connects right away (user rule: it
        // must connect first); disabling happens in bot config.
        config.Enabled = true;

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
  /* Slim create form: narrow modal like the preview, not the wide
     720px config width the full-schema form needed. */
  .modal__main:has(.main-container--bot-create) {
    width: min(92vw, 520px);
  }

  .main-container--bot-create {
    max-width: 100%;
  }

  .bot-create-subtitle {
    color: var(--color-text-secondary);
    font-size: 0.95rem;
    line-height: 1.5;
    margin: -0.4rem 0 1.4rem;
    text-align: center;
  }

  .bot-create-note {
    align-items: flex-start;
    background: var(--color-background-light);
    border-radius: 14px;
    display: flex;
    font-size: 0.9rem;
    gap: 0.65rem;
    line-height: 1.55;
    margin: 1.2rem 0 0;
    padding: 0.9rem 1rem;
    text-align: left;
  }

  .bot-create-note__dot {
    background: #22c55e;
    border-radius: 50%;
    flex: none;
    height: 8px;
    margin-top: 0.45rem;
    width: 8px;
  }

  .bot-create-actions {
    justify-content: center;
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

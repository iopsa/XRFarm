<template>
  <main v-if="bot" class="main-container">
    <h2 v-tooltip="bot.name" class="title">{{ bot.viewableName }}</h2>

    <div class="form-item">
      <div class="form-item__info">{{ $t(`input-info-${inputType}`) }}</div>
      <div v-if="!typeMatches" class="form-item__info">{{ $t('input-type-mismatch') }}</div>
      <div class="form-item__code">
        <div>
          <label for="input" class="form-item__label">{{ $t(`input-label-${inputType}`) }}</label>
          <input id="input" v-model="code" class="form-item__input" type="password" autocomplete="new-password" @keydown.enter="submit">
        </div>
        <div class="form-item__buttons form-item__buttons--column">
          <button v-tooltip="tooltip" type="button" class="button button--helper" :aria-label="tooltip" @click="switchInputType">
            <FontAwesomeIcon v-if="inputHidden" icon="eye" size="lg"></FontAwesomeIcon>
            <FontAwesomeIcon v-else icon="eye-slash" size="lg"></FontAwesomeIcon>
          </button>
        </div>
      </div>
      <div class="form-item__buttons form-item__buttons--center">
        <button class="button button--confirm" :disabled="submitting || !typeMatches" @click="submit">
          <FontAwesomeIcon v-if="submitting" icon="spinner" spin></FontAwesomeIcon>
          <span v-else>{{ $t('input-submit') }}</span>
        </button>
      </div>
    </div>
  </main>
</template>

<script>
  import getUserInputType from '../../utils/getUserInputType';
  import botModal from '../../utils/botModal';

  export default {
    name: 'BotInput',
    mixins: [botModal],
    data() {
      return {
        submitting: false,
        code: '',
        inputHidden: true,
      };
    },
    computed: {
      bot() {
        return this.$store.getters['bots/bot'](this.$route.params.bot);
      },
      inputType() {
        return (this.$route.params.type || '').toLowerCase();
      },
      // The route type must still be what the bot is waiting
      // for. A stale link / changed requirement used to skip the
      // input post and still start the bot, as if the code had
      // been accepted.
      typeMatches() {
        return !!this.bot
          && getUserInputType(this.bot.requiredInput) === this.$route.params.type;
      },
      tooltip() {
        return this.inputHidden ? this.$t('input-switch-show') : this.$t('input-switch-hide');
      },
    },
    created() {
      const known = ['Login', 'Password', 'SteamGuard', 'SteamParentalCode', 'TwoFactorAuthentication'];
      if (!known.includes(this.$route.params.type)) this.$router.replace({ name: 'bots' });
    },
    mounted() {
      // On a deep link the bot (and its form) may not be rendered
      // yet; focus once it appears instead of throwing on null.
      const field = document.getElementById('input');
      if (field) field.focus();
    },
    methods: {
      switchInputType() {
        this.inputHidden = !this.inputHidden;
        const field = document.getElementById('input');
        if (!field) return;

        if (field.getAttribute('type') === 'password') field.setAttribute('type', 'text');
        else field.setAttribute('type', 'password');
      },
      async submit() {
        // Enter is bound on the input itself: a document-level
        // listener also fired when Enter was pressed on the eye
        // toggle, the modal close button, or anywhere else.
        if (this.submitting || !this.bot) return;

        if (!this.typeMatches) {
          this.$error(this.$t('input-type-mismatch'));
          return;
        }

        if (this.code === '') {
          this.$error(this.$t(`input-no-code-${this.inputType}`));
          return;
        }

        this.submitting = true;
        const botName = this.bot.name;
        const { requiredInput } = this.bot;

        try {
          await this.$http.post(`bot/${encodeURIComponent(botName)}/input`, { type: requiredInput, value: this.code });
          await this.$http.botAction(botName, 'start');
          await this.$store.dispatch('bots/updateBot', { name: botName, active: true });

          // Explicit target: router.back() on a deep link
          // leaves the panel instead of returning to the bot.
          this.$router.push({ name: 'bot', params: { bot: botName } });
        } catch (err) {
          this.$error(err.message);
        } finally {
          this.submitting = false;
        }
      },
    },
  };
</script>

<style lang="scss">
  .form-item__info {
    padding-bottom: 1em;
  }

  .button--helper {
    max-width: 2em;
  }
</style>

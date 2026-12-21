<template>
  <main v-if="bot" class="main-container main-container--bot-profile">
    <h2 v-tooltip="bot.name" class="title">{{ $t('confirmation-title') }}</h2>

    <p class="info" v-html="$t('bot-delete-warning', { name: escapedName })"></p>

    <div class="form-item">
      <div class="form-item__confirmation">
        <label for="input" class="form-item__label" v-html="$t('confirmation', { name: escapedName })"></label>
        <input id="input" v-model="confirmationText" class="form-item__input" type="text" autocomplete="off">
      </div>

      <div class="form-item__buttons form-item__buttons--center">
        <button class="button button--cancel" :disabled="!confirmed || deleting" @click="onDelete">
          <FontAwesomeIcon v-if="deleting" icon="spinner" spin></FontAwesomeIcon>
          <span v-else>{{ $t('delete') }}</span>
        </button>

        <button class="button button--confirm" @click="$parent.back()">
          {{ $t('cancel') }}
        </button>
      </div>
    </div>
  </main>
</template>

<script>
  import escapeHtml from '../../utils/escapeHtml';
  import { clearDraft } from '../../utils/configDraft';
  import botModal from '../../utils/botModal';

  export default {
    name: 'BotDelete',
    mixins: [botModal],
    data() {
      return {
        deleting: false,
        confirmationText: '',
      };
    },
    computed: {
      bot() {
        return this.$store.getters['bots/bot'](this.$route.params.bot);
      },
      // Confirm against the bot's real name, not the nickname:
      // with nicknames on, viewableName is the Steam persona
      // name, so the user had to type a name that is not the
      // bot being deleted (and may not be unique). Escape it
      // before interpolating into the v-html warning.
      escapedName() {
        return escapeHtml(this.bot.name);
      },
      confirmed() {
        return this.confirmationText === this.bot.name;
      },
    },
    methods: {
      async onDelete() {
        if (this.deleting || !this.confirmed) return;
        const botName = this.bot.name;
        this.deleting = true;

        try {
          await this.$http.del(`bot/${encodeURIComponent(botName)}`);
          // Remove locally at once (tombstoned against stale
          // in-flight polls) instead of re-fetching the deleted
          // bot and hoping the empty answer lands last; also
          // drop any stashed config draft for it.
          clearDraft(`bot:${botName}`);
          await this.$store.dispatch('bots/removeBot', botName);
          this.$router.push({ name: 'bots' });
        } catch (err) {
          this.$error(err.message);
        } finally {
          this.deleting = false;
        }
      },
    },
  };
</script>

<style lang="scss" scoped>
  .form-item__label ::v-deep {
    font-weight: 400;
    display: block;
    margin-bottom: 4px;
    height: inherit;
    font-size: inherit;

    strong {
      color: var(--color-theme);
    }
  }
</style>

<template>
  <main v-if="bot" class="main-container">
    <h2 v-tooltip="bot.name" class="title">{{ bot.viewableName }}</h2>

    <h3 v-if="loading" class="subtitle">
      <FontAwesomeIcon icon="spinner" size="lg" spin></FontAwesomeIcon>
    </h3>

    <BgrStatus v-if="!loading && isLoadedForBot && state === 'input'" :usedKeys="usedKeys" :unusedKeys="unusedKeys" @reset="showReset" @show-unused="state = 'unusedKeys'" @show-used="state = 'usedKeys'"></BgrStatus>

    <div v-if="!loading && state === 'input' && bot.bgrCount !== 0" class="bgr__info">
      <div v-if="bot.isConnected" class="bgr__info-icon">
        <FontAwesomeLayers class="hourglass-spin">
          <FontAwesomeIcon icon="hourglass-start"></FontAwesomeIcon>
          <FontAwesomeIcon icon="hourglass-half"></FontAwesomeIcon>
          <FontAwesomeIcon icon="hourglass-end"></FontAwesomeIcon>
          <FontAwesomeIcon icon="hourglass-end" spin></FontAwesomeIcon>
        </FontAwesomeLayers>
      </div>
      <p class="subtitle">{{ backgroundQueueText }}</p>
    </div>

    <keep-alive>
      <BgrInput v-if="state === 'input'" ref="bgrInput" @check="onCheck"></BgrInput>
      <BgrCheck v-if="state === 'check'" :keys="keys" :title="$t('bgr-check', { n: foundKeysCount })" :bot="bot" :confirming="confirming" @confirm="onConfirm" @cancel="onCancel"></BgrCheck>
      <BgrReset v-if="state === 'reset'" :title="$t('bgr-reset')" :resetting="resetting" @reset="onReset" @cancel="onCancel"></BgrReset>
      <BgrSummary v-if="state === 'summary'" :keys="summaryKeys" :title="$t('bgr-summary-success', { n: addedKeysCount })" @back="$parent.back()"></BgrSummary>
      <BgrSummary v-if="state === 'usedKeys'" :keys="usedKeys" :title="$t('bgr-used-keys')" @back="state = 'input'"></BgrSummary>
      <BgrSummary v-if="state === 'unusedKeys'" :keys="unusedKeys" :title="$t('bgr-unused-keys')" @back="state = 'input'"></BgrSummary>
    </keep-alive>
  </main>
</template>

<script>
  import BgrCheck from '../../components/BGR/Check.vue';
  import BgrInput from '../../components/BGR/Input.vue';
  import BgrReset from '../../components/BGR/Reset.vue';
  import BgrStatus from '../../components/BGR/Status.vue';
  import BgrSummary from '../../components/BGR/Summary.vue';
  import botModal from '../../utils/botModal';

  export default {
    name: 'BotBgr',
    components: {
      BgrCheck, BgrInput, BgrReset, BgrStatus, BgrSummary,
    },
    mixins: [botModal],
    beforeRouteLeave(to, from, next) {
      if (!this._leaveConfirmed && this.hasUnsavedChanges()) {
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
      return {
        loading: true,
        confirming: false,
        resetting: false,
        loadSequence: 0,
        loadedBotName: null,
        checkedBotName: null,
        state: 'input',
        unusedKeys: {},
        usedKeys: {},
        keys: {},
        summaryKeys: {},
      };
    },
    computed: {
      bot() {
        return this.$store.getters['bots/bot'](this.$route.params.bot);
      },
      botName() {
        return this.bot ? this.bot.name : null;
      },
      isLoadedForBot() {
        return !!this.bot && this.loadedBotName === this.bot.name;
      },
      foundKeysCount() {
        return Object.keys(this.keys).length;
      },
      addedKeysCount() {
        return Object.keys(this.summaryKeys).length;
      },
      backgroundQueueText() {
        const text = this.$t('bgr-background-queue', { n: this.bot.bgrCount });
        return (this.bot.isConnected) ? `${text}..` : text;
      },
    },
    watch: {
      // Watch the bot name, not the route: a deep link/refresh can
      // create this modal before the first bots poll lands, and a
      // route watcher that returned early then never fired again
      // (spinner forever). The name only changes on a real switch,
      // so polls replacing the bot object never reload.
      botName: {
        immediate: true,
        async handler(botName) {
          if (!botName) return;
          this._leaveConfirmed = false;
          // Arrows can switch bots mid-load: discard stale results
          // so one bot's keys never show (or confirm) under another.
          this.loadSequence += 1;
          const sequence = this.loadSequence;
          this.loading = true;
          this.state = 'input';
          this.keys = {};
          this.summaryKeys = {};
          this.checkedBotName = null;
          // Clear the previous bot's keys up front: after a switch
          // whose load then failed, the stale counts stayed on
          // screen and Reset deleted the NEW bot's keys.
          this.unusedKeys = {};
          this.usedKeys = {};
          this.loadedBotName = null;
          // Pasted keys belong to the previous bot: never carry
          // them across a switch.
          this.$nextTick(() => {
            if (this.$refs.bgrInput) this.$refs.bgrInput.userInput = '';
          });
          try {
            const { UnusedKeys, UsedKeys } = await this.loadBGR(botName);
            if (sequence !== this.loadSequence || this.botName !== botName) return;
            this.unusedKeys = UnusedKeys || {};
            this.usedKeys = UsedKeys || {};
            this.loadedBotName = botName;
          } catch (err) {
            if (sequence === this.loadSequence) {
              this.unusedKeys = {};
              this.usedKeys = {};
              this.loadedBotName = null;
              this.$error(err.message);
            }
          } finally {
            if (sequence === this.loadSequence) this.loading = false;
          }
        },
      },
    },
    methods: {
      hasUnsavedChanges() {
        if (['check', 'reset'].includes(this.state)) return true;
        const input = this.$refs.bgrInput;
        return !!(input && input.userInput && input.userInput.trim());
      },
      // Escape steps back from a confirm/summary sub-state to the
      // input instead of closing the whole modal (Modal asks the
      // child first). Returns true when handled.
      onEscape() {
        if (this.state === 'input') return false;
        if (this.confirming || this.resetting) return true;
        this.state = 'input';
        return true;
      },
      async loadBGR(botName) {
        return (await this.$http.get(`bot/${encodeURIComponent(botName)}/gamesToRedeemInBackground`))[botName];
      },
      onCheck(keys) {
        this.keys = keys;
        this.checkedBotName = this.botName;
        this.state = 'check';
      },
      async onConfirm() {
        if (this.confirming || !this.bot) return;
        // Confirm only the keys checked for this bot.
        if (this.checkedBotName !== this.bot.name) return;
        const botName = this.bot.name;
        this.confirming = true;

        try {
          const activatedKeys = await this.$http.post(`bot/${encodeURIComponent(botName)}/gamesToRedeemInBackground`, { gamesToRedeemInBackground: this.keys }, { timeout: 120000 });
          if (!this.bot || this.bot.name !== botName) return;
          this.state = 'summary';
          this.summaryKeys = activatedKeys[botName];
        } catch (err) {
          this.$error(err.message);
        } finally {
          this.confirming = false;
        }
      },
      onCancel() {
        this.state = 'input';
      },
      showReset() {
        // Reset is only reachable from counts loaded for this bot.
        if (!this.isLoadedForBot) return;
        this.state = 'reset';
      },
      async onReset() {
        if (this.resetting || !this.bot) return;
        if (!this.isLoadedForBot) return;
        const botName = this.bot.name;
        this.resetting = true;

        try {
          await this.$http.del(`bot/${encodeURIComponent(botName)}/gamesToRedeemInBackground`);
          if (!this.bot || this.bot.name !== botName) return;
          this.unusedKeys = {};
          this.usedKeys = {};
        } catch (err) {
          this.$error(err.message);
        } finally {
          this.resetting = false;
          this.state = 'input';
        }
      },
    },
  };
</script>

<style lang="scss">
  .bgr__info {
    align-items: center;
    display: flex;
    justify-content: center;
  }

  .bgr__info-icon {
    padding-right: 0.5em;
  }

  .hourglass-spin {
    [class*="fa-hourglass"] {
      animation: showHide 4s steps(1) infinite;
      opacity: 0;
    }

    .fa-hourglass-half {
      animation-delay: 1s;
    }
    .fa-hourglass-start {
      animation-delay: 0s;
    }
    .fa-hourglass-end {
      animation-delay: 2s;
    }

    .fa-hourglass-end.fa-spin {
      animation: showHideSpin 4s linear infinite;
    }
  }

  @keyframes showHide {
    0% { opacity: 1 }
    25% { opacity: 0 }
  }

  @keyframes showHideSpin {
    0% { opacity: 0 }
    74.99% { opacity: 0 }
    75% { opacity: 1; transform: rotate(0deg); }
    100% { opacity: 1; transform: rotate(180deg); }
  }
</style>

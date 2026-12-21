// Shared create/copy progress state: the bot must connect first
// (user rule), so both flows poll the registry while Steam Guard
// approval/code entry is pending, and cancelling deletes the
// half-created bot server-side instead of abandoning it.
const CREATION_TIMEOUT_MS = 10 * 60 * 1000;

export default {
  data() {
    return {
      creating: false,
      createError: '',
      pendingName: '',
      guardCode: '',
      codeSubmitting: false,
      codeSent: false,
      codeRejected: false,
      rejectionsAtSubmit: null,
      cancelled: false,
      cancelling: false,
      cancelError: '',
      cancelPostResolved: false,
      finished: false,
      postResolvedAt: null,
      creationStartedAt: null,
      seenPendingBot: false,
      pollTimer: null,
    };
  },
  computed: {
    pendingBot() {
      if (!this.pendingName) return null;
      return this.$store.getters['bots/bot'](this.pendingName) || null;
    },
    awaitingApproval() {
      return !!(this.pendingBot && this.pendingBot.awaitingDeviceConfirmation);
    },
    statusText() {
      if (this.pendingBot && this.pendingBot.awaitingDeviceConfirmation) return this.$t('bot-create-waiting-approval');
      const required = this.pendingBot ? this.pendingBot.requiredInput : 0;
      if (required === 3 || required === 5) return this.$t('bot-create-waiting-code');
      return this.$t('bot-create-connecting');
    },
  },
  beforeDestroy() {
    this.stopPolling();
    this.abandonCreate();
  },
  methods: {
    beginCreation(name) {
      this.creating = true;
      this.createError = '';
      this.cancelled = false;
      this.cancelling = false;
      this.cancelError = '';
      this.cancelPostResolved = false;
      this.finished = false;
      this.postResolvedAt = null;
      this.creationStartedAt = Date.now();
      this.seenPendingBot = false;
      this.codeSent = false;
      this.codeRejected = false;
      this.rejectionsAtSubmit = null;
      this.guardCode = '';
      this.pendingName = name;
      this.pollTimer = setInterval(() => this.pollCreation(), 2000);
    },
    creationPostResolved() {
      this.postResolvedAt = Date.now();
      if (this.cancelled) {
        // Cancel raced the creation POST and the POST won: delete
        // the bot the cancel already tried to remove. While the
        // cancel's own delete is in flight, let it re-delete
        // after it lands instead of firing a duplicate.
        if (this.cancelling) {
          this.cancelPostResolved = true;
          return;
        }
        this.deletePendingBot();
        return;
      }
      this.pollCreation();
    },
    // Fire-and-forget deletes used to swallow failures whole: the
    // modal closed as if cancelled while the half-created bot
    // stayed on the server. Surface the failure instead.
    deletePendingBot() {
      const name = this.pendingName;
      return this.$http.del(`bot/${encodeURIComponent(name)}`).catch(err => {
        this.$error(`${this.$t('bot-create-cancel-failed', { name })} ${err.message}`);
        throw err;
      });
    },
    creationPostFailed(err) {
      if (!this.cancelled) {
        this.stopPolling();
        this.creating = false;
        this.createError = err.message;
      }
    },
    // A failed creation keeps the typed form: Retry re-runs it
    // as-is, Back returns to edit it. The error view used to
    // offer only Close, discarding the login/password typed.
    retryCreate() {
      this.createError = '';
      this.$nextTick(() => this.onCreate());
    },
    editCreate() {
      this.createError = '';
    },
    failCreation(message) {
      this.stopPolling();
      this.creating = false;
      this.createError = message;
    },
    pollCreation() {
      if (this.cancelled) return;
      if (this.pendingBot) this.seenPendingBot = true;

      // Connected, or created disabled (no logon to wait for):
      // the creation succeeded - close instead of polling forever.
      if (this.creationComplete()) {
        this.finishCreate();
        return;
      }

      // A code submitted since the last poll was rejected by
      // Steam: the rejection counter advanced past the value
      // captured when the code was sent.
      if (this.codeSent && this.rejectionsAtSubmit !== null && this.pendingBot
        && this.pendingBot.guardCodeRejected > this.rejectionsAtSubmit) {
        this.codeSent = false;
        this.codeRejected = true;
        this.rejectionsAtSubmit = null;
      }

      // The bot appeared, then vanished without connecting: the
      // server rolled the creation back (wrong password, Guard
      // failure). Say so promptly instead of spinning.
      if (this.seenPendingBot && !this.pendingBot && this.postResolvedAt) {
        this.failCreation(this.$t('bot-create-rolled-back'));
        return;
      }

      // The creation POST succeeded but the bot never appeared.
      if (this.postResolvedAt && !this.pendingBot && Date.now() - this.postResolvedAt > 60000) {
        this.failCreation(this.$t('bot-create-timeout'));
        return;
      }

      // Overall bound: a Guard wait the user never completes (or a
      // logon that never answers) must not spin forever. Cancel
      // server-side so no half-created bot is left behind.
      if (this.creationStartedAt && Date.now() - this.creationStartedAt > CREATION_TIMEOUT_MS) {
        this.cancelled = true;
        this.deletePendingBot().catch(() => {});
        this.failCreation(this.$t('bot-create-timeout'));
        return;
      }

      this.$store.dispatch('bots/updateBots');
    },
    creationComplete() {
      if (!this.pendingBot) return false;
      if (this.pendingBot.isConnected) return true;
      // Created disabled: there is no logon to wait for.
      return !this.pendingBot.active
        && this.pendingBot.requiredInput === 0
        && !this.pendingBot.awaitingDeviceConfirmation;
    },
    async finishCreate() {
      this.finished = true;
      this.creating = false;
      this.stopPolling();
      await this.$store.dispatch('bots/updateBot', { name: this.pendingName });
      this.$parent.close(true);
    },
    // Closing the modal (X, background, Escape) or navigating away
    // while creation is in progress must not silently abandon a
    // Guard-waiting bot: cancel it server-side, exactly like the
    // Cancel button. A bot that already finished connecting (or
    // was created disabled) is never deleted here.
    abandonCreate() {
      if (!this.creating || this.cancelled || this.finished || !this.pendingName) return;
      if (this.creationComplete()) return;
      this.cancelled = true;
      this.stopPolling();
      this.deletePendingBot().catch(() => {});
    },
    async submitCode() {
      if (!this.guardCode || this.codeSubmitting || !this.pendingName) return;

      this.codeSubmitting = true;

      try {
        const required = this.pendingBot ? this.pendingBot.requiredInput : 0;
        const type = (required === 3 || required === 5) ? required : 5;
        await this.$http.post(`bot/${encodeURIComponent(this.pendingName)}/input`, { type, value: this.guardCode });
        this.rejectionsAtSubmit = this.pendingBot ? this.pendingBot.guardCodeRejected : 0;
        this.codeSent = true;
        this.codeRejected = false;
        this.guardCode = '';
      } catch (err) {
        this.$error(err.message);
      } finally {
        this.codeSubmitting = false;
      }
    },
    async cancelCreate() {
      // Deleting the bot server-side aborts the creation, so the
      // bot is simply never added. Await the delete (it can take
      // a while while a Guard-waiting logon unwinds, hence the
      // cancelling state) instead of closing on a fire-and-forget
      // call whose failure left the bot behind with no sign.
      if (this.cancelling) return;
      if (this.creationComplete()) {
        this.finishCreate();
        return;
      }
      this.cancelling = true;
      this.cancelError = '';
      this.cancelled = true;
      this.stopPolling();
      try {
        await this.$http.del(`bot/${encodeURIComponent(this.pendingName)}`);
        if (this.cancelPostResolved) {
          // The creation POST landed after our delete started:
          // delete again so the bot it created does not survive.
          this.cancelPostResolved = false;
          await this.$http.del(`bot/${encodeURIComponent(this.pendingName)}`);
        }
        this.$parent.close(true);
      } catch (err) {
        // Still connecting on the server: stay in the progress
        // view, say so, and resume polling so the Guard flow (or
        // a second Cancel) can continue.
        this.cancelled = false;
        this.cancelling = false;
        this.cancelPostResolved = false;
        this.cancelError = `${this.$t('bot-create-cancel-failed', { name: this.pendingName })} ${err.message}`;
        if (this.creating && !this.pollTimer) {
          this.pollTimer = setInterval(() => this.pollCreation(), 2000);
        }
        this.pollCreation();
      }
    },
    stopPolling() {
      if (this.pollTimer) {
        clearInterval(this.pollTimer);
        this.pollTimer = null;
      }
    },
  },
};

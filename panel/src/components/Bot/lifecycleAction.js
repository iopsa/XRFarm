// Shared Start/Stop button state for the dashboard card and the bot
// page. A click keeps the spinner up until the server-reported
// lifecycle actually reaches the target state (running after Start,
// stopped after Stop): clearing the pending flag as soon as the HTTP
// request returned let a stale poll response flash the old icon
// (hand) between the spinner and the new one (rocket). Transitional
// states from any other trigger (boot queue, reconnect) still come
// purely from the server lifecycle.
export default {
  data() {
    return {
      actionPending: false,
      pendingTarget: null,
      pendingBotName: null,
      pendingTimer: null,
    };
  },
  computed: {
    lifecycleTransitional() {
      // The pending spinner belongs to the bot the action was
      // started on: arrow-switching mid-action must not stick it
      // (or its target state) onto the bot now on screen.
      const pendingHere = this.actionPending
        && (!this.pendingBotName || (this.bot && this.bot.name === this.pendingBotName));
      return pendingHere || this.bot.lifecycleTransitional;
    },
  },
  watch: {
    'bot.lifecycleState': function lifecycleStateChanged(state) {
      if (!this.pendingTarget || state !== this.pendingTarget) return;
      if (this.pendingBotName && (!this.bot || this.bot.name !== this.pendingBotName)) return;
      this.clearPending();
    },
  },
  beforeDestroy() {
    if (this.pendingTimer) clearTimeout(this.pendingTimer);
  },
  methods: {
    beginPending(target, botName) {
      this.actionPending = true;
      this.pendingTarget = target;
      this.pendingBotName = botName || (this.bot && this.bot.name) || null;
      if (this.pendingTimer) clearTimeout(this.pendingTimer);
      // Absolute fallback so a hung request cannot lock the button
      // forever; the server lifecycle drives the spinner meanwhile.
      this.pendingTimer = setTimeout(() => this.clearPending(), 120000);
    },
    finishPending(success, botName) {
      // Action finished for a bot that is no longer on screen:
      // drop the pending flag instead of judging the new bot
      // against the old bot's target state.
      if (botName && (!this.bot || this.bot.name !== botName)) {
        this.clearPending();
        return;
      }
      if (!success || this.bot.lifecycleState === this.pendingTarget) {
        this.clearPending();
        return;
      }
      // The request finished but the store has not confirmed the
      // target state yet (a poll may still be carrying the
      // pre-transition lifecycle). Keep the spinner for one poll
      // cycle instead of flashing the old icon; the watcher clears
      // it the moment the target state lands.
      if (this.pendingTimer) clearTimeout(this.pendingTimer);
      this.pendingTimer = setTimeout(() => this.clearPending(), 4000);
    },
    clearPending() {
      this.actionPending = false;
      this.pendingTarget = null;
      this.pendingBotName = null;
      if (this.pendingTimer) clearTimeout(this.pendingTimer);
      this.pendingTimer = null;
    },
  },
};

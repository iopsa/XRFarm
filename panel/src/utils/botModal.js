// Deep-link/refresh guard for bot modals: the modal route can be
// entered before the first bots poll lands (the password lives in
// memory only, so a refresh also passes through Setup first). The
// old created() check bounced straight to Bots whenever the bot
// was not in the store yet. Wait for the first loaded list; only
// then does a missing bot mean it really does not exist (or was
// just deleted).
export default {
  computed: {
    botsLoaded() {
      return this.$store.getters['bots/loaded'];
    },
  },
  watch: {
    bot() {
      this.checkBotExists();
    },
    botsLoaded() {
      this.checkBotExists();
    },
  },
  created() {
    this.checkBotExists();
  },
  methods: {
    checkBotExists() {
      if (this.botsLoaded && !this.bot) this.$router.replace({ name: 'bots' });
    },
  },
};

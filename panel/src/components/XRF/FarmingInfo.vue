<template>
  <div class="info-cards">
    <AsfFarmingInfoCard :title="$t('farming-info-games')" :value="gamesRemaining" icon="gamepad"></AsfFarmingInfoCard>
    <AsfFarmingInfoCard :title="$t('farming-info-time')" :value="timeRemainingSeconds" :format="formatDuration" icon="clock"></AsfFarmingInfoCard>
    <AsfFarmingInfoCard :title="$t('farming-info-cards')" :value="cardsRemaining" icon="clone"></AsfFarmingInfoCard>
  </div>
</template>

<script>
  import { mapGetters } from 'vuex';
  import mobileViewport from '../../utils/mobileViewport';
  import AsfFarmingInfoCard from './FarmingInfoCard.vue';

  export default {
    name: 'AsfFarmingInfo',
    components: { AsfFarmingInfoCard },
    mixins: [mobileViewport],
    computed: {
      ...mapGetters({ botsFarmingCount: 'bots/botsFarmingCount' }),
      timeRemainingSeconds() {
        if (this.botsFarmingCount === 0) return null;
        return this.$store.getters['bots/timeRemaining'];
      },
      gamesRemaining() {
        if (this.botsFarmingCount === 0) return null;
        return this.$store.getters['bots/gamesRemaining'];
      },
      cardsRemaining() {
        if (this.botsFarmingCount === 0) return null;
        return this.$store.getters['bots/cardsRemaining'];
      },
    },
    methods: {
      formatDuration(seconds) {
        return this.formatCompactDurationReactive(seconds);
      },
    },
  };
</script>

<style lang="scss">
  /* One centered summary card with the three farming totals */
  .info-cards {
    background: var(--color-background-light);
    border-radius: 20px;
    display: grid;
    gap: 1em;
    grid-template-columns: repeat(3, 1fr);
    margin: 0 auto;
    max-width: 620px;
    padding: 1.1em 1.6em;
    text-align: center;
    width: 100%;
    box-sizing: border-box;

    @media screen and (max-width: 600px) {
      gap: 0.5em;
      padding: 0.9em 0.8em;
    }
  }
</style>

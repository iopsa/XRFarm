<template>
  <main class="main-container main-container--fullheight bots-overview">
    <AsfFarmingInfo></AsfFarmingInfo>
    <div class="bots-toolbar">
      <h1 class="bots-toolbar__title">{{ $t('bots') }} <span class="bots-toolbar__count">— {{ onlineCount }} online</span></h1>
      <router-link v-slot="{ navigate }" custom :to="{ name: 'bot-create' }">
        <button v-magnetic class="button" @click="navigate">{{ $t('bot-new') }}</button>
      </router-link>
    </div>
    <AsfBots></AsfBots>
    <AsfBotsFilter></AsfBotsFilter>
  </main>
</template>

<script>
  import { mapGetters } from 'vuex';
  import AsfFarmingInfo from '../components/XRF/FarmingInfo.vue';
  import AsfBots from '../components/XRF/Bots.vue';
  import AsfBotsFilter from '../components/XRF/BotsFilter.vue';

  export default {
    name: 'BotsOverview',
    metaInfo() {
      return {
        title: this.$t('bots'),
      };
    },
    components: { AsfBots, AsfFarmingInfo, AsfBotsFilter },
    computed: {
      ...mapGetters({ bots: 'bots/bots' }),
      onlineCount() {
        return this.bots.filter(bot => bot.isConnected).length;
      },
    },
  };
</script>

<style lang="scss">
  .bots-overview {
    display: grid;
    grid-gap: 0.85rem;
    grid-template-columns: 1fr;
    grid-template-rows: min-content min-content min-content;
  }

  .bots-toolbar {
    align-items: center;
    display: flex;
    flex-wrap: wrap;
    gap: 0.6rem;
    justify-content: space-between;
    margin-top: 0.4rem;
  }

  .bots-toolbar__title {
    font-size: 1.25rem;
    font-weight: 600;
    letter-spacing: -0.025em;
    margin: 0;
  }

  .bots-toolbar__count {
    color: var(--color-text-secondary);
    font-weight: 500;
  }
</style>

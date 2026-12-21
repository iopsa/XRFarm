<template>
  <div class="bots">
    <template v-if="loading">
      <div v-for="n in 6" :key="`skel-${n}`" class="bot-skeleton">
        <span class="bot-skeleton__avatar"></span>
        <span class="bot-skeleton__lines"><i></i><i></i></span>
        <span class="bot-skeleton__chip"></span>
      </div>
    </template>
    <BotCard v-for="(bot, index) in visibleBots" v-else :key="bot.name" :bot="bot" :style="{ '--i': index }"></BotCard>
  </div>
</template>

<script>
  import { mapGetters } from 'vuex';
  import BotCard from '../Bot/Card.vue';
  import { BotStatus } from '../../models/Bot';

  export default {
    name: 'AsfBots',
    components: { BotCard },
    data() {
      return { waited: false, skeletonTimer: null };
    },
    computed: {
      ...mapGetters({
        bots: 'bots/bots',
        botsLoaded: 'bots/loaded',
        selectedBots: 'settings/selectedBots',
        orderDisabledBotsLast: 'settings/orderDisabledBotsLast',
        orderBotsNumeric: 'settings/orderBotsNumeric',
      }),
      loading() {
        // Only before the first list has ever arrived: remounting
        // with a known-empty farm used to replay the skeleton for
        // 2.5s every time. The timer remains the fallback for a
        // first fetch that fails (loaded never flips).
        return !this.botsLoaded && !this.waited && this.bots.length === 0;
      },
      visibleBots() {
        const visibleBots = this.bots.filter(bot => bot.isVisible(this.selectedBots)).sort(this.sortDefault());
        if (this.orderDisabledBotsLast) return visibleBots.sort(this.sortByStatus());
        return visibleBots;
      },
    },
    mounted() {
      // Skeleton shimmer only while the first bot fetch is in flight;
      // after 2.5s an empty list is a real empty list, not loading.
      this.skeletonTimer = setTimeout(() => {
        this.skeletonTimer = null;
        this.waited = true;
      }, 2500);
    },
    beforeDestroy() {
      if (this.skeletonTimer) clearTimeout(this.skeletonTimer);
      this.skeletonTimer = null;
    },
    methods: {
      sortDefault() {
        if (!this.orderBotsNumeric) return undefined;

        return function compareNumeric(a, b) {
          return a.name - b.name;
        };
      },
      sortByStatus() {
        // Order: farming -> online -> offline -> disabled
        // eslint-disable-next-line func-names
        return function(a, b) {
          if (a.status === b.status) return 0;

          if (a.status === BotStatus.DISABLED) return 1;
          if (b.status === BotStatus.DISABLED) return -1;

          if (a.status === BotStatus.FARMING) return -1;
          if (b.status === BotStatus.FARMING) return 1;

          if (a.status === BotStatus.ONLINE) return -1;

          return 1;
        };
      },
    },
  };
</script>

<style lang="scss">
  .bots {
    display: grid;
    align-content: start;
    grid-gap: 0.75em;
    grid-template-columns: repeat(auto-fill, minmax(228px, 1fr));
    min-height: 0;

    @media screen and (max-width: 400px) {
      grid-template-columns: 1fr;
    }
  }

  /* Skeleton shimmer while bots load (user-approved preview 2026-12-13) */
  .bot-skeleton {
    align-items: center;
    background: var(--color-background-light);
    border-radius: 16px;
    display: grid;
    gap: 0.65em;
    grid-template-columns: min-content 1fr auto;
    padding: 0.8em;

    span, i {
      background: var(--color-input);
      border-radius: 999px;
      display: block;
      overflow: hidden;
      position: relative;
    }

    span::after, i::after {
      animation: bot-skeleton-shimmer 1.25s infinite;
      background: linear-gradient(100deg, transparent 20%, rgba(255, 255, 255, 0.55) 50%, transparent 80%);
      content: '';
      inset: 0;
      position: absolute;
      transform: translateX(-100%);
    }

    &__avatar {
      border-radius: 50%;
      height: 2.4em;
      width: 2.4em;
    }

    &__lines {
      background: transparent;
      overflow: visible;

      &::after {
        display: none;
      }

      i:first-child {
        height: 0.85em;
        margin-bottom: 0.45em;
        width: 55%;
      }

      i:last-child {
        height: 0.7em;
        width: 75%;
      }
    }

    &__chip {
      height: 1.4em;
      width: 4.2em;
    }
  }

  @keyframes bot-skeleton-shimmer {
    to { transform: translateX(100%); }
  }

  @media (prefers-reduced-motion: reduce) {
    .bot-skeleton span::after, .bot-skeleton i::after {
      animation: none;
    }
  }
</style>

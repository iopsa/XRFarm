<template>
  <main v-if="bot" class="main-container main-container--bot-profile">
    <div class="bot-profile" :class="[`status--${bot.status}`]">
      <div class="bot-profile__avatar-wrapper">
        <a v-if="bot.steamid !== '0'" target="_blank" rel="noreferrer noopener" :href="bot.profileURL">
          <img class="bot-profile__avatar" :src="bot.avatarURL" :alt="bot.name">
        </a>
        <img v-else class="bot-profile__avatar" :src="bot.avatarURL" :alt="bot.name">
      </div>

      <div class="bot-profile__meta">
        <div class="bot-profile__info">
          <div class="bot-profile__name">
            <h3 v-tooltip.bottom-start="bot.name" class="bot-profile__name">{{ bot.viewableName }}</h3>
          </div>
          <div v-if="bot.walletInfo" class="bot-profile__wallet pull-right">{{ bot.walletInfo }}</div>
        </div>
        <p class="bot-profile__status">{{ bot.statusText }}</p>
        <p v-if="bot.badgeDiscoveryText" class="bot-profile__badge-blocked">{{ bot.badgeDiscoveryText }}</p>
      </div>
    </div>

    <div class="bot-profile__actions">
      <BotLink v-tooltip="$t('bot-fav-buttons-config')" :label="$t('bot-fav-buttons-config')" icon="wrench" :link="{ name: 'bot-config', params: { bot: bot.name } }"></BotLink>
      <BotLink v-tooltip="$t('bot-fav-buttons-bgr')" :label="$t('bot-fav-buttons-bgr')" icon="key" :link="{ name: 'bot-bgr', params: { bot: bot.name } }"></BotLink>

      <BotAction v-if="bot.paused && bot.lifecycleRunning && !lifecycleTransitional" v-tooltip="$t('bot-title-resume', { bot: bot.name })" icon="play" :label="$t('bot-title-resume', { bot: bot.name })" @click="resume"></BotAction>
      <BotAction v-if="!bot.paused && bot.lifecycleRunning && !lifecycleTransitional" v-tooltip="$t('bot-title-pause', { bot: bot.name })" icon="pause" :label="$t('bot-title-pause', { bot: bot.name })" @click="pause"></BotAction>

      <BotAction v-if="lifecycleTransitional" v-tooltip="bot.statusText" icon="spinner" spin disabled :label="bot.statusText"></BotAction>
      <BotAction v-else-if="bot.lifecycleStopped" v-tooltip="$t('bot-title-start', { bot: bot.name })" icon="rocket" :label="$t('bot-title-start', { bot: bot.name })" @click="start"></BotAction>
      <BotAction v-else-if="bot.lifecycleRunning" v-tooltip="$t('bot-title-stop', { bot: bot.name })" icon="hand" :label="$t('bot-title-stop', { bot: bot.name })" @click="stop"></BotAction>

      <BotLink v-tooltip="$t('bot-title-delete', { bot: bot.name })" :label="$t('bot-title-delete', { bot: bot.name })" icon="trash" :link="{ name: 'bot-delete', params: { bot: bot.name } }" class="bot-profile__delete"></BotLink>
    </div>

    <div class="bot-farming-info">
      <BotFarmingInfo :value="gamesRemaining" :title="$t('farming-info-games')" icon="gamepad"></BotFarmingInfo>
      <BotFarmingInfo :value="timeRemaining" :title="$t('farming-info-time')" icon="clock"></BotFarmingInfo>
      <BotFarmingInfo :value="cardsRemaining" :title="$t('farming-info-cards')" icon="clone"></BotFarmingInfo>
    </div>

    <BotGames :bot="bot"></BotGames>
  </main>
</template>

<script>
  import { mapGetters } from 'vuex';
  import mobileViewport from '../../utils/mobileViewport';
  import BotAction from '../../components/Bot/Action.vue';
  import BotFarmingInfo from '../../components/Bot/FarmingInfo.vue';
  import BotGames from '../../components/Bot/Games.vue';
  import BotLink from '../../components/Bot/Link.vue';
  import lifecycleAction from '../../components/Bot/lifecycleAction';
  import botModal from '../../utils/botModal';
  import getUserInputType from '../../utils/getUserInputType';

  export default {
    name: 'Bot',
    components: {
      BotAction, BotFarmingInfo, BotGames, BotLink,
    },
    mixins: [lifecycleAction, botModal, mobileViewport],
    computed: {
      ...mapGetters({
        isRunningHeadless: 'xrf/isRunningHeadless',
      }),
      bot() {
        return this.$store.getters['bots/bot'](this.$route.params.bot);
      },
      timeRemaining() {
        if (this.bot.status !== 'farming') return '-';
        return this.formatCompactDurationReactive(this.bot.timeRemainingSeconds);
      },
      gamesRemaining() {
        if (this.bot.status !== 'farming') return '-';
        return this.bot.gamesToFarm.length;
      },
      cardsRemaining() {
        if (this.bot.status !== 'farming') return '-';
        return this.bot.cardsRemaining;
      },
    },
    methods: {
      // Every action captures the bot it was started on. The arrow
      // keys can switch the route while a request is in flight;
      // re-reading this.bot after the await applied the optimistic
      // paused/resumed state (and the refresh) to the wrong bot.
      async action(botName, name, params = {}) {
        try {
          return await this.$http.botAction(botName, name, params);
        } catch (err) {
          this.$error(err.message);
        }
      },
      async update(botName, params = {}) {
        return this.$store.dispatch('bots/updateBot', { name: botName, ...params });
      },
      async pause() {
        const botName = this.bot.name;
        // Only flip the local state when the server accepted the
        // pause; a failed request used to leave the bot showing
        // paused (optimistic state with no rollback).
        const result = await this.action(botName, 'pause', { permanent: true });
        if (result === undefined) {
          await this.update(botName);
          return;
        }
        await this.update(botName, { paused: true });
      },
      async resume() {
        const botName = this.bot.name;
        const result = await this.action(botName, 'resume');
        if (result === undefined) {
          await this.update(botName);
          return;
        }
        await this.update(botName, { paused: false });
      },
      async start() {
        if (this.lifecycleTransitional) return;
        const botName = this.bot.name;

        const inputType = getUserInputType(this.bot.requiredInput);

        if (this.isRunningHeadless && inputType !== 'None') {
          this.$router.push({ name: 'bot-input', params: { bot: botName, type: inputType } });
          return;
        }

        this.beginPending('running', botName);
        const result = await this.action(botName, 'start');
        await this.update(botName);
        this.finishPending(result !== undefined, botName);
      },
      async stop() {
        if (this.lifecycleTransitional) return;
        const botName = this.bot.name;

        this.beginPending('stopped', botName);
        const result = await this.action(botName, 'stop');
        await this.update(botName);
        this.finishPending(result !== undefined, botName);
      },
    },
  };
</script>

<style lang="scss">
  .bot-profile {
    align-items: center;
    display: grid;
    gap: 0.8em;
    grid-template-columns: auto 1fr;
    padding-right: 2.2em;
  }

  .bot-profile__avatar-wrapper {
    height: 52px;
    width: 52px;
  }

  .bot-profile__avatar {
    border-radius: 50%;
    height: 100%;
    object-fit: cover;
    width: 100%;
  }

  .bot-profile__meta {
    min-width: 0;
  }

  .bot-profile__info {
    align-items: center;
    display: flex;
  }

  .bot-profile__wallet {
    color: var(--color-text-secondary);
    font-size: 0.85em;
    text-align: right;
    white-space: nowrap;
  }

  .bot-profile__name {
    font-size: 1.15em;
    font-weight: 600;
    letter-spacing: -0.025em;
    margin: 0;
  }

  .bot-profile__status {
    color: var(--color-text-secondary);
    font-size: 0.85em;
    margin: 0.15em 0 0;
  }

  .bot-profile__badge-blocked {
    color: var(--color-text-secondary);
    font-size: 0.8em;
    margin: 0.15em 0 0;
  }

  .bot-profile__name,
  .bot-profile__status {
    display: inline-block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    width: 100%;
  }

  .bot-profile__actions {
    align-items: center;
    box-sizing: border-box;
    display: flex;
    gap: 0.5em;
    margin-top: 1em;
    width: 100%;

    > * {
      flex: 0 0 auto;
    }
  }

  /* Delete stays by itself, flush with the right edge of the modal
     content (aligned with the game tiles row), while the other
     actions stay grouped left. */
  .bot-profile__delete {
    margin-left: auto;
  }

  .bot-farming-info {
    display: flex;
    flex-wrap: wrap;
    gap: 0.4em;
    justify-content: flex-start;
    margin: 0.85em 0 0;
  }
</style>

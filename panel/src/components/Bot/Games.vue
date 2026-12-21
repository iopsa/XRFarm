<template>
  <div v-if="displayGames.length" :class="[gameName ? 'bot-games-text' : 'bot-games']">
    <template v-if="gameName">
      <div>
        <template v-for="(game, i) in visibleGames">
          <a :key="game.AppID" class="text-dark" target="_blank" rel="noreferrer noopener" :href="`https://store.steampowered.com/app/${game.AppID}/`">{{ game.GameName || game.AppID }}</a><span v-if="i < visibleGames.length - 1" :key="`sep-${game.AppID}`">, </span>
        </template>
      </div>
    </template>

    <template v-else>
      <div v-for="game in visibleGames" :key="game.AppID" v-tooltip="game.GameName || game.AppID" class="bot-game" :class="[game.farming ? 'status--farming' : (game.idle ? 'status--online' : 'status--disabled')]">
        <a target="_blank" rel="noreferrer noopener" :href="`https://store.steampowered.com/app/${game.AppID}/`">
          <div class="bot-game__info">
            <span class="bot-game__name">{{ game.GameName || game.AppID }}</span>
          </div>
          <div class="bot-game__background">
            <img class="bot-game__image" loading="lazy" decoding="async" alt="" :src="game.HeaderImage || `https://steamcdn-a.akamaihd.net/steam/apps/${game.AppID}/header.jpg`" @error="artworkError($event, game)">
          </div>
        </a>
      </div>
    </template>
    <button v-if="displayGames.length > visibleLimit" type="button" class="bot-games__more" @click="visibleLimit = displayGames.length">
      {{ $t('mass-editor-more', { n: displayGames.length - visibleLimit }) }}
    </button>
  </div>
</template>

<script>
  import { mapGetters } from 'vuex';

  export default {
    name: 'BotGames',
    props: {
      bot: Object,
    },
    data() {
      return {
        // A bot farming hundreds of games rendered every tile
        // (and header image) at once; cap the first render and
        // let the user expand. Artwork is lazy either way.
        visibleLimit: 48,
      };
    },
    computed: {
      ...mapGetters({
        gameName: 'settings/gameName',
      }),
      visibleGames() {
        return this.displayGames.slice(0, this.visibleLimit);
      },
      displayGames() {
        // The queue is this bot's farming queue only while THIS
        // bot is farming. Keying it on any bot farming showed a
        // paused/online bot's queue (instead of what it is
        // playing) whenever another bot was farming.
        if (this.bot.status === 'farming' && this.bot.games.length) return this.bot.games;

        // Not farming: show what the bot is playing instead (its
        // idle/manual games), so an idling bot's page is not blank.
        if (this.bot.status === 'online' && this.bot.currentGamesPlaying && this.bot.currentGamesPlaying.length) {
          return this.bot.currentGamesPlaying.map(game => ({ ...game, farming: false, idle: true }));
        }

        return [];
      },
    },
    watch: {
      // The modal is reused across bots (arrow-key switch): an
      // expanded list on one bot must not carry its limit over.
      'bot.name': function resetLimit() {
        this.visibleLimit = 48;
      },
    },
    methods: {
      // A resolved HeaderImage that fails (stale hashed path, CDN
      // hiccup) retries the templated capsule once; a game with no
      // usable artwork at all keeps its bordered tile and name,
      // never a broken-image icon.
      artworkError(event, game) {
        const fallback = `https://steamcdn-a.akamaihd.net/steam/apps/${game.AppID}/header.jpg`;
        if (!event.target.dataset.fallbackTried && event.target.src !== fallback) {
          event.target.dataset.fallbackTried = '1';
          event.target.src = fallback;
          return;
        }
        event.target.style.display = 'none';
      },
    },
  };
</script>

<style lang="scss">
  .bot-games {
    display: grid;
    font-size: 0.85em;
    grid-gap: 0.5em;
    grid-template-columns: repeat(2, 1fr);
    margin: 1em 0 0;
    width: 100%;

    @media screen and (max-width: 530px) {
      grid-template-columns: none;
    }
  }

  .bot-game {
    border-radius: 14px;
    min-width: 0;
    overflow: hidden;
    position: relative;
    width: 100%;
  }

  .bot-game__info {
    align-items: flex-end;
    background: linear-gradient(transparent 40%, rgba(0, 0, 0, 0.55));
    box-sizing: border-box;
    display: flex;
    height: 100%;
    left: 0;
    padding: 0.7em 0.8em;
    position: absolute;
    top: 0;
    width: 100%;
    z-index: 2;
  }

  .bot-game__name {
    color: #fff;
    font-weight: 600;
    letter-spacing: -0.01em;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    width: 100%;
  }

  .bot-game__background {
    background: var(--color-input);
    box-sizing: border-box;
    line-height: 0;
    min-height: 3.2em;
    overflow: hidden;
    z-index: 1;
  }

  .bot-game__image {
    width: 100%;
  }

  .bot-games__more {
    background: var(--color-input);
    border: 0;
    border-radius: 999px;
    color: var(--color-text-dark);
    cursor: pointer;
    font: inherit;
    font-size: 0.85em;
    font-weight: 600;
    grid-column: 1 / -1;
    padding: 0.55em 1em;
  }

  .text-dark {
    color: var(--color-text-dark)
  }

  .bot-games-text {
    display: flex;
    margin: 1em 0 0;
    width: 100%;
  }
</style>

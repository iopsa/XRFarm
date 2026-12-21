<template>
  <div class="form-item">
    <input-label :label="label" :field="controlId" :hasDescription="hasDescription" :expanded="showDescription"></input-label>

    <div class="form-item__value">
      <div v-if="value.length" class="game-rows">
        <button v-for="appid in visibleValue" :key="appid" type="button" class="game-row" :aria-label="`Remove ${gameNames[appid] || appid}`" @click.prevent="removeElement(appid)">
          <span class="game-row__art">{{ gameInitials(appid) }}</span>
          <span class="game-row__meta">
            <span class="game-row__name">{{ gameNames[appid] || appid }}</span>
            <span class="game-row__id">AppID {{ appid }}</span>
          </span>
          <span class="game-row__x">✕</span>
        </button>
        <button v-if="value.length > visibleLimit" type="button" class="game-row game-row--more" @click.prevent="showAllGames">
          <span class="game-row__meta">
            <span class="game-row__name">{{ $t('mass-editor-more', { n: value.length - visibleLimit }) }}</span>
          </span>
        </button>
      </div>
      <Multiselect
        v-bind="{
          id: controlId,
          value: null,
          trackBy: 'appid',
          customLabel: resolveOption,
          options,
          optionsLimit: 100,
          internalSearch: false,
          loading,
          closeOnSelect: true,
          placeholder: $t('input-games-placeholder'),
          deselectLabel: '',
          selectLabel: '',
          selectedLabel: ''
        }"
        @search-change="onSearchChange"
        @select="addElement"
      >
        <template #noResult>{{ $t('input-games-no-result') }}</template>
        <template #noOptions>{{ search.trim() ? $t('input-games-no-result') : $t('input-games-type-to-search') }}</template>
      </Multiselect>

      <span v-if="unavailable" class="form-item__hint">{{ $t('input-games-unavailable') }}</span>
    </div>

    <input-description v-if="hasDescription" v-show="showDescription" :description="description"></input-description>
  </div>
</template>

<script>
  import Multiselect from 'vue-multiselect';
  import Input from './Input.vue';
  import { cleanGameName } from '../../../models/Bot';

  // AppID -> name, shared across every picker instance (bot
  // config, mass editor, copy) for the life of the tab: resolving
  // the same selected games in each form used to re-issue one
  // GamesSearch request per game per form (N+1). In-flight
  // lookups are shared too, so simultaneous forms dedupe.
  const nameCache = new Map();
  const inFlight = new Map();
  const MAX_VISIBLE_GAMES = 50;

  export default {
    name: 'InputGames',
    components: {
      Multiselect,
    },
    mixins: [Input],
    data() {
      return {
        games: [],
        names: {},
        search: '',
        loading: false,
        unavailable: false,
        searchTimer: null,
        searchSeq: 0,
        visibleLimit: MAX_VISIBLE_GAMES,
      };
    },
    computed: {
      visibleValue() {
        return this.value.slice(0, this.visibleLimit);
      },
      gameNames() {
        return this.names;
      },
      options() {
        // Search-driven: nothing is offered until the user types.
        // The server returns owned matches plus any other playable
        // Steam app (addable iff playable, ownership not required),
        // already capped at 10; the filter here only guards against
        // races with the current selection.
        if (!this.search.trim()) return [];

        return this.games
          .filter(game => !this.value.includes(game.appid))
          .slice(0, 10);
      },
    },
    watch: {
      // Mass Editor retargets the picker at another bot, and a
      // BotCopy source switch replaces the selection: stale
      // search results from the previous bot must not be offered.
      'schema.botName': function onBotNameChange() {
        this.search = '';
        this.games = [];
        this.unavailable = false;
        this.loading = false;
        if (this.searchTimer) clearTimeout(this.searchTimer);
        this.searchSeq += 1;
        if (this.value.length) this.resolveSelectedNames();
      },
    },
    created() {
      // Already selected games should show their names right away
      if (this.value.length) this.resolveSelectedNames();
    },
    beforeDestroy() {
      if (this.searchTimer) clearTimeout(this.searchTimer);
    },
    methods: {
      async runSearch() {
        const query = this.search.trim();
        if (!query) {
          this.games = [];
          return;
        }

        const seq = ++this.searchSeq;
        this.loading = true;

        try {
          const result = await this.$http.get(`bot/${encodeURIComponent(this.schema.botName)}/GamesSearch`, {
            q: query,
            exclude: this.value.join(','),
          });
          if (seq !== this.searchSeq) return;

          const list = (result && result[this.schema.botName]) || [];
          // Badge-page names can carry HTML entities
          // ("Tom &amp; Jerry&nbsp;"): clean like bot cards do.
          this.games = list.map(game => ({ appid: game.AppID, name: cleanGameName(game.Name) }));
          this.games.forEach(game => {
            nameCache.set(game.appid, game.name);
            this.$set(this.names, game.appid, game.name);
          });
          this.unavailable = false;
        } catch (err) {
          if (seq !== this.searchSeq) return;

          // Bot is most likely offline or unknown to the server
          this.games = [];
          this.unavailable = true;
        } finally {
          if (seq === this.searchSeq) this.loading = false;
        }
      },
      async resolveSelectedNames() {
        // Only rendered rows need names; the rest resolve when
        // the user expands the list. Cached names are free, and
        // uncached lookups run four at a time instead of one
        // request per selected game all at once.
        const missing = this.visibleValue.filter(appid => !this.names[appid]);
        const uncached = [];
        missing.forEach(appid => {
          if (nameCache.has(appid)) this.$set(this.names, appid, nameCache.get(appid));
          else uncached.push(appid);
        });
        let nextIndex = 0;
        const worker = async () => {
          while (nextIndex < uncached.length) {
            const appid = uncached[nextIndex];
            nextIndex += 1;
            // eslint-disable-next-line no-await-in-loop
            const name = await this.lookupName(appid);
            if (name) this.$set(this.names, appid, name);
          }
        };
        await Promise.all(
          Array.from({ length: Math.min(4, uncached.length) }, () => worker()),
        );
      },
      lookupName(appid) {
        if (nameCache.has(appid)) return Promise.resolve(nameCache.get(appid));
        const { botName } = this.schema;
        // Keyed by bot as well: one bot being offline must not
        // share its failed lookup with another bot's picker.
        const flightKey = `${botName}:${appid}`;
        if (inFlight.has(flightKey)) return inFlight.get(flightKey);
        const request = this.$http.get(`bot/${encodeURIComponent(botName)}/GamesSearch`, { q: `${appid}` })
          .then(result => {
            const list = (result && result[botName]) || [];
            const hit = list.find(game => game.AppID === appid);
            const name = hit ? cleanGameName(hit.Name) : null;
            if (name) nameCache.set(appid, name);
            return name;
          })
          .catch(() => null) // Best effort: an unresolvable chip shows its appID
          .finally(() => inFlight.delete(flightKey));
        inFlight.set(flightKey, request);
        return request;
      },
      showAllGames() {
        this.visibleLimit = this.value.length;
        this.resolveSelectedNames();
      },
      gameInitials(appid) {
        const name = this.gameNames[appid];
        if (!name) return `${appid}`.slice(0, 4);
        const initials = name.split(/[^A-Za-z0-9]+/)
          .filter(Boolean)
          .slice(0, 2)
          .map(word => word[0])
          .join('')
          .toUpperCase();
        return initials || '?';
      },
      resolveOption({ appid, name }) {
        if (!name) return `${appid}`;
        return `${name} (${appid})`;
      },
      onSearchChange(search) {
        this.search = search;
        if (this.searchTimer) clearTimeout(this.searchTimer);
        if (!search.trim()) {
          this.games = [];
          this.loading = false;
          this.searchSeq += 1;
          return;
        }
        // Loading from the first keystroke, not after the
        // debounce: the dropdown used to flash "no result"
        // (and keep offering the previous query's games)
        // while the search was still pending.
        this.loading = true;
        this.games = [];
        this.searchTimer = setTimeout(() => this.runSearch(), 350);
      },
      addElement({ appid, name }) {
        if (name) {
          const cleaned = cleanGameName(name);
          nameCache.set(appid, cleaned);
          this.$set(this.names, appid, cleaned);
        }
        if (this.value.includes(appid)) return;
        this.value.push(appid);
      },
      removeElement(appid) {
        this.value.splice(this.value.indexOf(appid), 1);
      },
      onResync() {
        this.search = '';
        this.games = [];
        this.visibleLimit = MAX_VISIBLE_GAMES;
        if (this.value.length) this.resolveSelectedNames();
      },
    },
  };
</script>

<style lang="scss">
  @import "../../../style/partials/multiselect";

  .form-item__hint {
    color: var(--color-text-dark);
    display: block;
    font-size: 0.85em;
    margin-top: 0.25em;
  }
</style>

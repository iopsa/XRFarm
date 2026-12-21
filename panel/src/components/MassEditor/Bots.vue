<template>
  <section class="mass-card" :aria-label="$t('mass-editor-step-bots')">
    <div class="mass-card__head">
      <div>
        <h2 class="mass-card__title">1 · {{ $t('mass-editor-step-bots') }}</h2>
        <p class="mass-card__desc">{{ $t('mass-editor-bots-desc') }}</p>
      </div>
    </div>

    <div class="mass-bots__tools">
      <input
        v-model="search"
        type="search"
        class="mass-bots__search"
        :placeholder="$t('mass-editor-search-bots', { n: bots.length })"
        :aria-label="$t('mass-editor-search-bots', { n: bots.length })"
      >
      <button type="button" class="mass-bots__ghost" @click="$emit('select-all', filteredBots)">{{ $t('mass-editor-bots-select-short') }}</button>
      <button type="button" class="mass-bots__ghost" @click="$emit('deselect-all', filteredBots)">{{ $t('mass-editor-bots-deselect-short') }}</button>
      <span class="mass-bots__count">{{ $t('mass-editor-selected-count', { n: selectedBots.length, m: bots.length }) }}</span>
    </div>

    <div v-if="filteredBots.length" class="mass-bots__scrollwrap">
      <div ref="scroll" class="mass-bots__scroll" @scroll="updateFade">
        <div class="mass-bots__grid">
          <button
            v-for="bot in visibleBots"
            :key="bot.name"
            type="button"
            class="mass-bot"
            :class="{
              'mass-bot--selected': isSelected(bot),
              'mass-bot--dim': selectedBots.length > 0 && !isSelected(bot)
            }"
            :aria-pressed="isSelected(bot) ? 'true' : 'false'"
            @click="$emit('update', bot)"
          >
            <span class="mass-bot__check">✓</span>
            <img class="mass-bot__avatar" loading="lazy" decoding="async" :src="bot.avatarURL" :alt="bot.name">
            <span class="mass-bot__name">{{ bot.viewableName }}</span>
            <span class="mass-bot__status">
              <span class="mass-bot__dot" :class="`mass-bot__dot--${bot.status}`"></span>
              <span class="mass-bot__status-text">{{ bot.statusText }}</span>
            </span>
          </button>
          <button v-if="filteredBots.length > visibleLimit" type="button" class="mass-bot mass-bot--more" @click="visibleLimit += 60">
            <span class="mass-bot__name">{{ $t('mass-editor-more', { n: filteredBots.length - visibleLimit }) }}</span>
          </button>
        </div>
      </div>
      <div v-if="showFade" class="mass-bots__fade"></div>
      <div v-if="showFade" class="mass-bots__hint">
        {{ $t('mass-editor-showing', { n: filteredBots.length, m: bots.length }) }}
      </div>
    </div>
    <p v-else class="mass-card__empty">{{ $t('mass-editor-no-bots-match') }}</p>

    <div v-if="selectedBots.length" class="mass-bots__selected">
      <span class="mass-bots__selected-label">{{ $t('mass-editor-selected') }}</span>
      <span v-for="bot in visibleSelected" :key="bot.name" class="mass-chip">
        {{ bot.name }}
        <button
          type="button"
          class="mass-chip__x"
          :aria-label="`${$t('mass-editor-bots-deselect-short')} ${bot.name}`"
          @click="$emit('update', bot)"
        >✕</button>
      </span>
      <button v-if="hiddenSelectedCount && !showAllSelected" type="button" class="mass-chip mass-chip--more" @click="showAllSelected = true">
        {{ $t('mass-editor-more', { n: hiddenSelectedCount }) }}
      </button>
      <button v-else-if="showAllSelected && selectedBots.length > 8" type="button" class="mass-chip mass-chip--more" @click="showAllSelected = false">
        {{ $t('mass-editor-show-less') }}
      </button>
    </div>
  </section>
</template>

<script>
  // Bots card: selection grid in a bounded-height scroller, so 50
  // bots scroll inside the card instead of lengthening the page
  // (approved 50-bot preview). Search filters by name; the summary
  // chips under the grid fold after the first eight.
  export default {
    name: 'MassEditorBots',
    props: {
      selectedBots: { type: Array, required: true },
      bots: { type: Array, required: true },
    },
    data() {
      return {
        search: '',
        visibleLimit: 60,
        showAllSelected: false,
        scrolledToBottom: false,
      };
    },
    computed: {
      selectedBotNames() {
        return this.selectedBots.map(bot => bot.name);
      },
      filteredBots() {
        const query = this.search.trim().toLowerCase();
        if (!query) return this.bots;
        return this.bots.filter(bot => bot.name.toLowerCase().includes(query)
          || (bot.viewableName && bot.viewableName.toLowerCase().includes(query)));
      },
      visibleBots() {
        // Cap rendered bot tiles (each with an avatar) on very
        // large farms; search still filters the full list.
        return this.filteredBots.slice(0, this.visibleLimit);
      },
      visibleSelected() {
        return (this.showAllSelected) ? this.selectedBots : this.selectedBots.slice(0, 8);
      },
      hiddenSelectedCount() {
        return Math.max(0, this.selectedBots.length - 8);
      },
      showFade() {
        return this.filteredBots.length > 15 && !this.scrolledToBottom;
      },
    },
    watch: {
      search() {
        this.visibleLimit = 60;
        this.scrolledToBottom = false;
        this.$nextTick(this.updateFade);
      },
    },
    mounted() {
      this.updateFade();
    },
    methods: {
      isSelected(bot) {
        return this.selectedBotNames.includes(bot.name);
      },
      updateFade() {
        const el = this.$refs.scroll;
        if (!el) return;
        this.scrolledToBottom = el.scrollHeight - el.scrollTop - el.clientHeight <= 4;
      },
    },
  };
</script>

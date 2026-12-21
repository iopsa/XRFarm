<template>
  <section class="mass-card" :aria-label="$t('mass-editor-step-check')">
    <h2 class="mass-card__title">4 · {{ $t('mass-editor-step-check') }}</h2>
    <p class="mass-card__desc">{{ description }}</p>

    <div class="mass-check__summary">
      <div class="mass-check__row">
        <span class="mass-check__key">{{ $t('mass-editor-step-bots') }}</span>
        <span class="mass-check__value">
          {{ botsSummary }}
          <span class="mass-check__sub">
            {{ $t('mass-editor-bots-summary', { n: selectedBots.length, m: totalBots }) }}
            <template v-if="selectedBots.length > 3">
              ·
              <button type="button" class="mass-check__showall" @click="showAllBots = !showAllBots">
                {{ showAllBots ? $t('mass-editor-show-less') : $t('mass-editor-show-all') }}
              </button>
            </template>
          </span>
        </span>
      </div>

      <div v-for="row in propertyRows" :key="row.param" class="mass-check__row">
        <span class="mass-check__key">{{ row.param }}</span>
        <span class="mass-check__value">
          {{ row.value }}
          <span v-if="row.sub" class="mass-check__sub">{{ row.sub }}</span>
        </span>
      </div>

      <div class="mass-check__row">
        <span class="mass-check__key">{{ $t('mass-editor-everything-else') }}</span>
        <span class="mass-check__value">
          {{ $t('mass-editor-unchanged') }}
          <span class="mass-check__sub">{{ $t('mass-editor-unchanged-per-bot') }}</span>
        </span>
      </div>
    </div>

    <div class="mass-check__note">
      <span aria-hidden="true">ⓘ</span>
      <div>{{ $t('mass-editor-check-note') }}</div>
    </div>
  </section>
</template>

<script>
  import { sortBy } from 'lodash-es';
  import { selectedFlagEntries } from '../../utils/flags';

  // Check card: human-readable summary of what Save will write,
  // replacing the old raw-JSON dump. Values are formatted from the
  // same config object the save path posts; secrets never render.
  const keepUnchangedFields = ['SteamLogin', 'SteamPassword', 'SteamParentalCode'];

  export default {
    name: 'MassEditorCheck',
    props: {
      config: { type: Object, required: true },
      selectedBots: { type: Array, required: true },
      selectedProperties: { type: Array, required: true },
      totalBots: { type: Number, required: true },
    },
    data() {
      return {
        showAllBots: false,
      };
    },
    computed: {
      description() {
        return this.$t('mass-editor-check-desc', {
          n: this.selectedBots.length,
          m: this.selectedProperties.length,
        });
      },
      sortedBotNames() {
        return sortBy(this.selectedBots, [bot => bot.name]).map(bot => bot.name);
      },
      botsSummary() {
        if (!this.sortedBotNames.length) return this.$t('none');
        if (this.showAllBots || this.sortedBotNames.length <= 3) return this.sortedBotNames.join(', ');
        const shown = this.sortedBotNames.slice(0, 3).join(', ');
        return `${shown}, ${this.$t('mass-editor-more', { n: this.sortedBotNames.length - 3 })}`;
      },
      propertyRows() {
        return this.selectedProperties.map(field => ({
          param: field.param,
          ...this.formatValue(field),
        }));
      },
    },
    methods: {
      rawValue(field) {
        if (typeof this.config[field.paramName] !== 'undefined') return this.config[field.paramName];
        return this.config[field.param];
      },
      isSecret(field) {
        return /password/i.test(field.param) || field.param === 'SteamParentalCode' || field.param === 'SteamTradeToken';
      },
      formatValue(field) {
        const value = this.rawValue(field);

        if (keepUnchangedFields.includes(field.param) && (value === '' || value === null || typeof value === 'undefined')) {
          return { value: this.$t('keep-unchanged'), sub: null };
        }
        if (typeof value === 'undefined' || value === null || value === '') {
          return { value: this.$t('none'), sub: null };
        }
        if (this.isSecret(field)) return { value: '••••••', sub: null };

        switch (field.type) {
          case 'boolean':
            return { value: this.$t(value ? 'mass-editor-on' : 'mass-editor-off'), sub: null };
          case 'enum': {
            const name = Object.keys(field.values || {}).find(key => field.values[key] === value);
            return { value: name || `${value}`, sub: null };
          }
          case 'flag': {
            // Composite-aware: All is listed once, not next to
            // every constituent it already covers.
            const names = selectedFlagEntries(field.values, value).map(entry => entry.name);
            if (!names.length) return { value: this.$t('none'), sub: null };
            return {
              value: names.slice(0, 2).join(', '),
              sub: (names.length > 2) ? this.$t('mass-editor-more', { n: names.length - 2 }) : null,
            };
          }
          case 'hashSet':
          case 'list': {
            const items = Array.isArray(value) ? value : [];
            if (!items.length) return { value: this.$t('none'), sub: null };
            const sub = (field.param === 'GamesPlayedWhileIdle')
              ? this.$t('mass-editor-games-count', { n: items.length })
              : this.$t('mass-editor-items-count', { n: items.length });
            return { value: items.slice(0, 4).join(', '), sub };
          }
          case 'dictionary': {
            const entries = Object.entries(value || {});
            if (!entries.length) return { value: this.$t('none'), sub: null };
            return {
              value: entries.slice(0, 2).map(([key, entryValue]) => `${key}: ${entryValue}`).join(', '),
              sub: this.$t('mass-editor-items-count', { n: entries.length }),
            };
          }
          default:
            return { value: `${value}`, sub: null };
        }
      },
    },
  };
</script>

<template>
  <div class="theme-accent">
    <h3 class="theme-accent__title">{{ $t('theme') }}</h3>
    <p class="theme-accent__hint">{{ $t('theme-accent-hint') }}</p>
    <div class="theme-accent__swatches">
      <button
        v-for="color in colors"
        :key="color.hex"
        type="button"
        class="theme-accent__swatch"
        :class="{ 'theme-accent__swatch--selected': accent === color.hex }"
        :style="{ background: color.hex }"
        :title="color.name"
        :aria-label="color.name"
        :aria-pressed="accent === color.hex ? 'true' : 'false'"
        @click="choose(color.hex)"
      >
        <span v-if="accent === color.hex">✔</span>
      </button>
      <label class="theme-accent__custom">
        <input type="color" :value="accent" @input="choose($event.target.value)">
        {{ $t('theme-accent-custom') }}
      </label>
    </div>
  </div>
</template>

<script>
  import { mapGetters } from 'vuex';

  export default {
    name: 'ThemeAccent',
    data() {
      return {
        colors: [
          { name: 'Orange', hex: '#e86a2c' },
          { name: 'Green', hex: '#22c55e' },
          { name: 'Blue', hex: '#3b82f6' },
          { name: 'Purple', hex: '#8b5cf6' },
          { name: 'Pink', hex: '#ec4899' },
          { name: 'Red', hex: '#ef4444' },
          { name: 'Teal', hex: '#14b8a6' },
          { name: 'Gold', hex: '#d97706' },
        ],
      };
    },
    computed: {
      ...mapGetters({ accent: 'storage/accent' }),
    },
    methods: {
      choose(hex) {
        this.$store.dispatch('storage/setAccent', hex);
      },
    },
  };
</script>

<style lang="scss">
  /* Theme accent picker (user-approved preview 2026-12-13): swatches
     recolor every glow/highlight effect via --accent. */
  .theme-accent {
    background: var(--color-background-light);
    border-radius: 20px;
    box-shadow: 0 8px 24px rgba(60, 48, 28, 0.08);
    margin-bottom: 1.25rem;
    padding: 1.4rem;
  }

  .theme-accent__title {
    letter-spacing: -0.02em;
    margin: 0 0 0.3rem;
  }

  .theme-accent__hint {
    color: var(--color-text-secondary);
    font-size: 0.9em;
    margin: 0 0 1.1rem;
  }

  .theme-accent__swatches {
    align-items: center;
    display: flex;
    flex-wrap: wrap;
    gap: 0.8rem;
  }

  .theme-accent__swatch {
    border: 3px solid transparent;
    border-radius: 50%;
    color: #fff;
    cursor: pointer;
    font-weight: 800;
    height: 46px;
    text-shadow: 0 1px 4px rgba(0, 0, 0, 0.4);
    transition: transform 0.25s cubic-bezier(0.34, 1.56, 0.64, 1), border-color 0.2s;
    width: 46px;

    &:hover {
      transform: scale(1.12);
    }

    &--selected {
      border-color: var(--color-text-dark);
      transform: scale(1.08);
    }
  }

  .theme-accent__custom {
    align-items: center;
    cursor: pointer;
    display: flex;
    font-size: 0.9em;
    font-weight: 600;
    gap: 0.6rem;

    input[type='color'] {
      background: none;
      border: 0;
      border-radius: 50%;
      cursor: pointer;
      height: 46px;
      padding: 0;
      width: 46px;

      &::-webkit-color-swatch-wrapper {
        padding: 0;
      }

      &::-webkit-color-swatch {
        border: 3px dashed var(--color-text-disabled);
        border-radius: 50%;
      }
    }
  }
</style>

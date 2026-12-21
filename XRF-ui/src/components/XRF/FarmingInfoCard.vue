<template>
  <div class="info-card" :aria-label="title ? `${title}: ${displayValue}` : null">
    <div class="info-card__body">
      <p class="info-card__value">
        {{ displayValue }}
      </p>
      <p class="info-card__title">
        {{ title }}
      </p>
    </div>
  </div>
</template>

<script>
  export default {
    name: 'AsfFarmingInfoCard',
    props: {
      icon: String,
      // Numeric value to count up to; null shows '-'.
      value: { type: Number, default: null },
      // Formats the animated number (e.g. seconds -> humanized duration).
      format: { type: Function, default: null },
      title: String,
    },
    data() {
      return { shown: 0 };
    },
    computed: {
      displayValue() {
        if (this.value === null || this.value === undefined) return '-';
        return this.format ? this.format(Math.round(this.shown)) : Math.round(this.shown);
      },
    },
    watch: {
      value: {
        immediate: true,
        handler(next) {
          if (next === null || next === undefined) return;
          this.animateTo(next);
        },
      },
    },
    beforeDestroy() {
      if (this._raf) cancelAnimationFrame(this._raf);
    },
    methods: {
      // Count-up (user-approved preview 2026-12-13): ease-out over 1.1s
      // from the currently shown number to the new one.
      animateTo(target) {
        if (window.matchMedia('(prefers-reduced-motion: reduce)').matches) {
          this.shown = target;
          return;
        }
        const from = this.shown;
        const start = performance.now();
        const step = now => {
          const p = Math.min(1, (now - start) / 1100);
          const eased = 1 - (1 - p) ** 3;
          this.shown = from + (target - from) * eased;
          if (p < 1) this._raf = requestAnimationFrame(step);
        };
        if (this._raf) cancelAnimationFrame(this._raf);
        this._raf = requestAnimationFrame(step);
      },
    },
  };
</script>

<style lang="scss">
  .info-card__body {
    overflow: hidden;
  }

  .info-card__value {
    font-size: clamp(1em, 4.5vw, 1.5em);
    font-variant-numeric: tabular-nums;
    font-weight: 600;
    letter-spacing: -0.03em;
    line-height: 1.1;
    margin: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .info-card__title {
    color: var(--color-text-secondary);
    font-size: 0.8em;
    margin: 0.3em 0 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;

    &::first-letter {
      text-transform: uppercase;
    }
  }
</style>

<template>
  <nav class="mass-steps" :aria-label="$t('mass-editor')">
    <template v-for="(step, i) in steps">
      <button
        :key="step.id"
        type="button"
        class="mass-steps__step"
        :class="{ 'mass-steps__step--done': step.done, 'mass-steps__step--on': step.id === currentStep }"
        @click="$emit('go', step.id)"
      >
        <span class="mass-steps__n">{{ step.done ? '✓' : i + 1 }}</span>
        {{ step.label }}
        <span v-if="step.count" class="mass-steps__count">{{ step.count }}</span>
      </button>
      <span v-if="i !== steps.length - 1" :key="`${step.id}-link`" class="mass-steps__link"></span>
    </template>
  </nav>
</template>

<script>
  // Stepper pill (Mass Editor "Modern cards" redesign, approved
  // preview 2026-12-12): the four wizard steps became four stacked
  // cards on one scrolling page, so the stepper is a progress /
  // anchor indicator - done steps get a green check, the step the
  // user still has to complete is the black pill, and clicking a
  // step scrolls its card into view.
  export default {
    name: 'MassEditorSteps',
    props: {
      selectedBots: { type: Array, required: true },
      totalBots: { type: Number, required: true },
      selectedProperties: { type: Array, required: true },
    },
    computed: {
      steps() {
        return [
          {
            id: 'mass-editor-bots',
            label: this.$t('mass-editor-step-bots'),
            done: this.selectedBots.length > 0,
            count: (this.selectedBots.length)
              ? this.$t('mass-editor-selected-count', { n: this.selectedBots.length, m: this.totalBots })
              : null,
          },
          {
            id: 'mass-editor-properties',
            label: this.$t('mass-editor-step-properties'),
            done: this.selectedProperties.length > 0,
            count: (this.selectedProperties.length)
              ? this.$t('mass-editor-chosen-count', { n: this.selectedProperties.length })
              : null,
          },
          {
            id: 'mass-editor-values',
            label: this.$t('mass-editor-step-values'),
            done: false,
            count: null,
          },
          {
            id: 'mass-editor-check',
            label: this.$t('mass-editor-step-check'),
            done: false,
            count: null,
          },
        ];
      },
      currentStep() {
        if (this.selectedBots.length === 0) return 'mass-editor-bots';
        if (this.selectedProperties.length === 0) return 'mass-editor-properties';
        return 'mass-editor-values';
      },
    },
  };
</script>

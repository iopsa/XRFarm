<template>
  <section class="mass-card" :aria-label="$t('mass-editor-step-values')">
    <h2 class="mass-card__title">3 · {{ $t('mass-editor-step-values') }}</h2>
    <p class="mass-card__desc">{{ description }}</p>

    <ConfigEditor
      v-if="selectedProperties.length"
      ref="editor"
      :fields="selectedProperties"
      :categories="displayCategories ? categories : null"
      :model="config"
      :deleteDefaultValues="false"
      idPrefix="mass-editor-values"
      bare
      @change="$emit('change')"
    ></ConfigEditor>
    <p v-else class="mass-card__empty">{{ $t('mass-editor-values-empty') }}</p>
  </section>
</template>

<script>
  import { mapGetters } from 'vuex';
  import ConfigEditor from '../Config/Editor.vue';

  // Values card: the shared config editor restricted to the chosen
  // properties, running bare inside this card (its category groups
  // become plain subsections). Same model, same schema defaults,
  // same validation as the old wizard step.
  export default {
    name: 'MassEditorValue',
    components: {
      ConfigEditor,
    },
    props: {
      config: { type: Object, required: true },
      categories: { type: Array, required: true },
      selectedProperties: { type: Array, required: true },
      selectedBots: { type: Array, required: true },
    },
    computed: {
      ...mapGetters({
        displayCategories: 'settings/displayCategories',
      }),
      description() {
        return this.$t('mass-editor-values-desc', { n: this.selectedBots.length });
      },
    },
    methods: {
      // Read at save time, not cached: the editor only exists
      // once properties are chosen.
      validate() {
        return !this.$refs.editor || this.$refs.editor.isValid;
      },
      flushPending() {
        return !this.$refs.editor || this.$refs.editor.flushPending();
      },
      // Non-mutating: a half-typed tag/number/dictionary entry
      // that has not committed into the model yet.
      hasPendingChanges() {
        return !!(this.$refs.editor && this.$refs.editor.hasPendingChanges());
      },
    },
  };
</script>

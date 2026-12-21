<template>
  <section class="mass-card" :aria-label="$t('mass-editor-step-properties')">
    <h2 class="mass-card__title">2 · {{ $t('mass-editor-step-properties') }}</h2>
    <p class="mass-card__desc">{{ $t('mass-editor-properties-desc') }}</p>

    <Multiselect
      ref="multiselect"
      v-model="selection"
      v-bind="multiselectConfig"
      @select="selectOption"
      @remove="removeOption"
      @input="updateModel"
      @open="openSelection"
      @close="closeSelection"
    >
      <span slot="noResult">
        {{ $t('mass-editor-search-not-found') }}
      </span>
    </Multiselect>

    <button type="button" class="mass-properties__add" @click="addProperty">
      {{ $t('mass-editor-add-property') }}
    </button>
  </section>
</template>

<script>
  import Multiselect from 'vue-multiselect';

  // Properties card: the same searchable multiselect as before,
  // restyled so chosen properties read as black chips; the
  // "+ Add property" pill just opens/focuses the search.
  export default {
    name: 'MassEditorSelect',
    components: {
      Multiselect,
    },
    props: {
      loading: { type: Boolean, required: true },
      options: { type: Array, required: true },
      selectedProperties: { type: Array, required: true },
    },
    data() {
      return {
        selection: this.selectedProperties,
        multiselectConfig: {
          label: 'param',
          trackBy: 'param',
          loading: this.loading,
          multiple: true,
          options: this.options,
          closeOnSelect: false,
          placeholder: '',
          deselectLabel: '',
          selectLabel: '',
          selectedLabel: '',
        },
      };
    },
    watch: {
      selectedProperties(properties) {
        if (properties !== this.selection) this.selection = properties;
      },
      options(options) {
        this.multiselectConfig.options = options;
      },
      loading(loading) {
        this.multiselectConfig.loading = loading;
      },
    },
    methods: {
      selectOption(option) {
        this.$emit('select', option);
      },
      removeOption(option) {
        this.$emit('remove', option);
      },
      updateModel(model) {
        this.$emit('update', model);
      },
      openSelection() {
        this.multiselectConfig.placeholder = this.$t('mass-editor-search');
      },
      closeSelection() {
        this.multiselectConfig.placeholder = '';
      },
      addProperty() {
        const { multiselect } = this.$refs;
        if (!multiselect) return;
        if (typeof multiselect.activate === 'function') multiselect.activate();
        const input = multiselect.$el.querySelector('input');
        if (input) input.focus();
      },
    },
  };
</script>

<style lang="scss">
  @import "../../style/partials/multiselect";
</style>

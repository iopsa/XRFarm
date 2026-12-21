<template>
  <div class="form-item">
    <input-label :label="label" :field="controlId" :hasDescription="hasDescription" :expanded="showDescription"></input-label>

    <div class="form-item__value">
      <input :id="controlId" v-model.number="value" class="form-item__input" type="number" :name="field" :placeholder="placeholder" :min="schema.minimum" :max="schema.maximum" @blur="onBlur">
      <span v-if="hasErrors" class="form-item__error">{{ errorText }}</span>
    </div>

    <input-description v-if="hasDescription" v-show="showDescription" :description="description"></input-description>
  </div>
</template>

<script>
  import Input from './Input.vue';

  export default {
    name: 'InputNumber',
    mixins: [Input],
    methods: {
      onBlur() {
        // Empty stays empty (nullable -> null) instead of
        // silently restoring the default; a non-nullable empty
        // field is flagged invalid and blocks the save visibly.
        if (this.value === '' && this.schema.nullable) this.value = null;
      },
      commitPending() {
        this._suppressUpdate = false;
        this.onBlur();
        this.update();
        return true;
      },
      pendingValue() {
        return (this.value === '' && this.schema.nullable) ? null : this.value;
      },
    },
  };
</script>

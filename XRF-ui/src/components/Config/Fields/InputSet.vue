<template>
  <div class="form-item">
    <input-label :label="label" :field="controlId" :hasDescription="hasDescription" :expanded="showDescription"></input-label>

    <div class="form-item__value">
      <EnumDropdown :id="controlId" :ariaLabel="label" :value="selectedElement" :options="options" :placeholder="$t('input-select-enum-value')" :emptyText="$t('input-all-selected')" :disabled="!availableEnumValues.length" @input="addElement"></EnumDropdown>

      <div class="input-option__items">
        <button v-for="(item, index) in value" :key="index" class="button input-option__item" @click.prevent="removeElement(item)">
          {{ resolveOption(item) }}
        </button>
      </div>
    </div>

    <input-description v-if="hasDescription" v-show="showDescription" :description="description"></input-description>
  </div>
</template>

<script>
  import EnumDropdown from './EnumDropdown.vue';
  import Input from './Input.vue';

  export default {
    name: 'InputSet',
    components: { EnumDropdown },
    mixins: [Input],
    data() {
      return {
        selectedElement: null,
      };
    },
    computed: {
      options() {
        return Object.entries(this.enumValues).map(([name, value]) => ({
          name,
          value,
          hidden: this.value.includes(value),
        }));
      },
      availableEnumValues() {
        const availableEnumValues = [];

        Object.keys(this.enumValues).forEach(key => {
          if (this.value.includes(this.enumValues[key])) return;
          availableEnumValues.push(this.enumValues[key]);
        });

        return availableEnumValues;
      },
      enumValues() {
        return this.schema.values.values;
      },
    },
    created() {
      this.value.sort();
    },
    methods: {
      addElement(input) {
        const parsedInput = (typeof (input) !== (typeof (0))) ? parseInt(input, 10) : input;

        if (this.value.includes(parsedInput)) return;

        this.value.push(parsedInput);
        this.value.sort();

        this.selectedElement = null;
      },
      removeElement(input) {
        const parsedInput = (typeof (input) !== (typeof (0))) ? parseInt(input, 10) : input;
        this.value = this.value.filter(item => item !== parsedInput);
      },
      resolveOption(value) {
        return Object.keys(this.enumValues).find(key => this.enumValues[key] === value);
      },
    },
  };
</script>

<template>
  <div class="form-item">
    <input-label :label="label" :field="controlId" :hasDescription="hasDescription" :expanded="showDescription"></input-label>

    <div class="form-item__value">
      <EnumDropdown :id="controlId" v-model="value" :options="options" :ariaLabel="label"></EnumDropdown>
      <span v-if="hasErrors" class="form-item__error">{{ errorText }}</span>
    </div>

    <input-description v-if="hasDescription" v-show="showDescription" :description="description"></input-description>
  </div>
</template>

<script>
  import EnumDropdown from './EnumDropdown.vue';
  import Input from './Input.vue';

  export default {
    name: 'InputEnum',
    components: { EnumDropdown },
    mixins: [Input],
    computed: {
      values() {
        return this.schema.values;
      },
      options() {
        return Object.entries(this.values).map(([name, value]) => ({
          name,
          value,
          hidden: name === 'Max' && this.isLastValue(value),
        }));
      },
    },
    methods: {
      isLastValue(value) {
        return value === Math.max(...Object.values(this.values));
      },
    },
  };
</script>

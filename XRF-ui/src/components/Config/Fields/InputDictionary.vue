<template>
  <div class="form-item">
    <input-label :label="label" :field="controlId" :hasDescription="hasDescription" :expanded="showDescription"></input-label>

    <div class="form-item__value">
      <div class="input-option__field input-option__field--three">
        <input v-if="keyIsString" :id="controlId" v-model="elementKey" :aria-label="label" class="form-item__input" type="text" @keydown.enter="addElement">

        <EnumDropdown v-if="valueIsEnum" v-model="elementValue" :options="valueOptions" :ariaLabel="`${label} value`"></EnumDropdown>

        <button type="button" class="button" @click.prevent="addElement">
          {{ $t('add') }}
        </button>
      </div>

      <div class="input-option__items">
        <button v-for="(keyValue, key) in value" :key="key" type="button" class="button input-option__item" :aria-label="`Remove ${key}`" @click.prevent="removeElement(key)">
          {{ key }} => {{ resolveValue(keyValue) }}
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
    name: 'InputDictionary',
    components: { EnumDropdown },
    mixins: [Input],
    data() {
      return {
        elementKey: null,
        elementValue: null,
      };
    },
    computed: {
      valueOptions() {
        return Object.entries(this.schema.value.values).map(([name, value]) => ({ name, value }));
      },
      keyIsString() {
        return ['string', 'uint64'].includes(this.schema.key.type);
      },
      valueIsEnum() {
        return this.schema.value.type === 'enum';
      },
      valueAvailableEnumValues() {
        const availableEnumValues = [];

        Object.keys(this.schema.value.values).forEach(key => {
          availableEnumValues.push(this.schema.value.values[key]);
        });

        return availableEnumValues;
      },
    },
    created() {
      this.elementKey = this.getDefaultKey();
      this.elementValue = this.getDefaultValue();
    },
    methods: {
      pendingValue() {
        if (this.elementKey === null || this.elementKey === '') return this.value;
        return { ...this.value, [this.elementKey]: this.elementValue };
      },
      onResync() {
        this.elementKey = this.getDefaultKey();
        this.elementValue = this.getDefaultValue();
      },
      commitPending() {
        this._suppressUpdate = false;
        if (this.elementKey !== null && this.elementKey !== '') {
          if (this.schema.key.type === 'uint64' && !/^[1-9][0-9]{16,17}$/.test(`${this.elementKey}`)) return false;
          this.addElement();
        }
        this.update();
        return true;
      },
      getDefaultKey() {
        return null;
      },
      getDefaultValue() {
        if (this.valueIsEnum) return this.valueAvailableEnumValues[0];
        return null;
      },
      resolveValue(value) {
        if (!this.valueIsEnum) return value;
        return Object.keys(this.schema.value.values).find(key => this.schema.value.values[key] === value);
      },
      addElement() {
        if ((!this.elementValue && this.elementValue !== 0) || (!this.elementKey && this.elementKey !== 0)) return;

        this.$set(this.value, this.elementKey, this.elementValue);
        this.elementValue = this.getDefaultValue();
        this.elementKey = this.getDefaultKey();
      },
      removeElement(key) {
        this.$delete(this.value, key);
      },
    },
  };
</script>

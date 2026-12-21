<template>
  <div class="form-item input-option">
    <input-label :label="label" :field="controlId" :hasDescription="hasDescription" :expanded="showDescription"></input-label>

    <div class="form-item__value">
      <EnumDropdown :id="controlId" :value="selectedElement" :options="options" :placeholder="$t('input-select-enum-value')" :ariaLabel="label" @input="addFlag"></EnumDropdown>

      <div class="input-option__items">
        <button v-for="entry in selectedEntries" :key="entry.name" type="button" class="button input-option__item" :aria-label="`Remove ${entry.name}`" @click.prevent="removeFlag(entry.value)">
          {{ entry.name }}
        </button>
      </div>
      <span v-if="hasErrors" class="form-item__error">{{ errorText }}</span>
    </div>

    <input-description v-if="hasDescription" v-show="showDescription" :description="description"></input-description>
  </div>
</template>

<script>
  import EnumDropdown from './EnumDropdown.vue';
  import Input from './Input.vue';
  import { hasFlagValue, addFlagValue, removeFlagValue } from '../../../utils/flags';

  export default {
    name: 'InputFlag',
    components: { EnumDropdown },
    mixins: [Input],
    data() {
      return {
        selectedElement: null,
      };
    },
    computed: {
      options() {
        return Object.entries(this.flags).map(([name, value]) => ({
          name,
          value,
          hidden: !(value === 0 || !this.hasFlag(value)),
        }));
      },
      flags() {
        return this.schema.values;
      },
      selectedEntries() {
        // Chips stay per-bit when the schema names the bits, so
        // one bit of an All selection can still be removed on its
        // own; a composite with no named constituents is a chip
        // of its own. (The Mass Editor summary lists All once.)
        const named = new Set(Object.values(this.flags));
        return Object.entries(this.flags)
          .map(([name, value]) => ({ name, value }))
          .filter(entry => entry.value > 0 && hasFlagValue(this.value, entry.value))
          .filter(entry => {
            let bit = 1;
            let hasNamedConstituent = false;
            while (bit < entry.value) {
              if (Math.floor(entry.value / bit) % 2 === 1 && named.has(bit)) hasNamedConstituent = true;
              bit *= 2;
            }
            return !hasNamedConstituent;
          });
      },
    },
    methods: {
      // Composite-aware arithmetic (see utils/flags): All = 15
      // is present only when all its bits are, adding it sets the
      // missing bits instead of double-counting present ones, and
      // flags >= 2^31 never go through signed bitwise ops.
      hasFlag(flag) {
        return hasFlagValue(this.value, flag);
      },
      getSelectedFlagValues() {
        return this.selectedEntries.map(entry => entry.value);
      },
      addFlag(input) {
        const parsedInput = (typeof (input) !== (typeof (0))) ? parseInt(input, 10) : input;

        if (!parsedInput && parsedInput !== 0) return;

        if (parsedInput === 0) {
          this.value = 0;
        } else {
          this.value = addFlagValue(this.value, parsedInput);
        }

        this.selectedElement = null;
      },
      removeFlag(value) {
        this.value = removeFlagValue(this.value, value);
      },
      resolveFlagName(value) {
        return Object.keys(this.flags).find(key => this.flags[key] === value);
      },
    },
  };
</script>

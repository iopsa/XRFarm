<template>
  <div class="form-item">
    <input-label :label="label" :field="controlId" :hasDescription="hasDescription" :expanded="showDescription"></input-label>

    <div class="form-item__value">
      <div class="input-option__field input-option__field--three">
        <Multiselect
          v-model="elementKey"
          v-bind="{
            id: controlId,
            label: 'label',
            trackBy: 'key',
            multiple: false,
            options: botOptions,
            closeOnSelect: true,
            taggable: true,
            placeholder: '',
            deselectLabel: '',
            selectLabel: '',
            selectedLabel: '',
            tagPlaceholder: $t('tag-placeholder')
          }"
          @tag="addSteamId"
        >
        </Multiselect>

        <EnumDropdown v-if="valueIsEnum" v-model="elementValue" :options="valueOptions" :ariaLabel="`${label} value`"></EnumDropdown>

        <button type="button" class="button" @click.prevent="addElement">
          {{ $t('add') }}
        </button>
      </div>

      <div class="input-option__items">
        <button v-for="(keyValue, key) in value" :key="key" type="button" class="button input-option__item" :aria-label="`Remove ${key}`" @click.prevent="removeElement(key)">
          {{ resolveKey(key) }} => {{ resolveValue(keyValue) }}
        </button>
      </div>
    </div>

    <input-description v-if="hasDescription" v-show="showDescription" :description="description"></input-description>
  </div>
</template>

<script>
  import { mapGetters } from 'vuex';
  import Multiselect from 'vue-multiselect';
  import EnumDropdown from './EnumDropdown.vue';
  import Input from './Input.vue';

  export default {
    name: 'InputSelect',
    components: { Multiselect, EnumDropdown },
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
      ...mapGetters({
        bots: 'bots/bots',
      }),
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
      botOptions() {
        return this.bots.map(bot => {
          const botName = (bot.nickname) ? `${bot.name} (${bot.nickname})` : bot.name;
          return { label: botName, key: bot.steamid };
        });
      },
    },
    created() {
      this.elementKey = this.getDefaultKey();
      this.elementValue = this.getDefaultValue();
    },
    methods: {
      pendingValue() {
        // Read-only preview: asking about unsaved changes must
        // not grant the pending SteamUserPermissions entry.
        if (!this.elementKey) return this.value;
        return { ...this.value, [this.elementKey.key]: this.elementValue };
      },
      onResync() {
        this.elementKey = this.getDefaultKey();
        this.elementValue = this.getDefaultValue();
      },
      commitPending() {
        this._suppressUpdate = false;
        if (this.elementKey) {
          // A typed SteamID must be a SteamID, not free text that
          // the server then rejects (or stores as a bogus key).
          const { key } = this.elementKey;
          if (!/^[1-9][0-9]{16,17}$/.test(`${key}`)) return false;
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
      resolveKey(key) {
        const bot = this.bots.find(bot => bot.steamid === key);
        if (!bot) return key;
        return `${key} (${bot.name})`;
      },
      resolveValue(value) {
        if (!this.valueIsEnum) return value;
        return Object.keys(this.schema.value.values).find(key => this.schema.value.values[key] === value);
      },
      addElement() {
        if ((!this.elementValue && this.elementValue !== 0) || (!this.elementKey && this.elementKey !== 0)) return;

        this.$set(this.value, this.elementKey.key, this.elementValue);
        this.elementValue = this.getDefaultValue();
        this.elementKey = this.getDefaultKey();
      },
      removeElement(key) {
        this.$delete(this.value, key);
      },
      addSteamId(steamId) {
        this.elementKey = { label: steamId, key: steamId };
      },
    },
  };
</script>

<style lang="scss">
  @import "../../../style/partials/multiselect";
</style>

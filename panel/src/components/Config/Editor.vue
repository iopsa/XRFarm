<template>
  <div class="config-editor" :class="{ 'config-editor--bare': bare }">
    <template v-if="nonEmptyCategories">
      <ConfigCategory
        v-for="category in nonEmptyCategories"
        :id="cardId(category.name)"
        :key="category.name"
        :name="category.name"
        :description="category.description"
      >
        <component :is="componentFromField(field)" v-for="field in groupedFields[category.name]" :key="field.param" ref="fieldComponents" :class="fieldClass(field)" :schema="field" :currentValue="model[field.paramName]" @update="updateModel"></component>
      </ConfigCategory>

      <ConfigCategory
        v-if="uncategorizedFields.length"
        :id="cardId($t('other'))"
        key="Other"
        :name="$t('other')"
        description="Everything else this config carries."
      >
        <component :is="componentFromField(field)" v-for="field in uncategorizedFields" :key="field.param" ref="fieldComponents" :class="fieldClass(field)" :schema="field" :currentValue="model[field.paramName]" @update="updateModel"></component>
      </ConfigCategory>
    </template>

    <template v-if="!nonEmptyCategories">
      <ConfigCategory :id="cardId('all')">
        <component :is="componentFromField(field)" v-for="field in uncategorizedFields" :key="field.param" ref="fieldComponents" :class="fieldClass(field)" :schema="field" :currentValue="model[field.paramName]" @update="updateModel"></component>
      </ConfigCategory>
    </template>
  </div>
</template>

<script>
  import Vue from 'vue';
  import InputString from './Fields/InputString.vue';
  import InputBoolean from './Fields/InputBoolean.vue';
  import InputNumber from './Fields/InputNumber.vue';
  import InputFlag from './Fields/InputFlag.vue';
  import InputSet from './Fields/InputSet.vue';
  import InputList from './Fields/InputList.vue';
  import InputTag from './Fields/InputTag.vue';
  import InputEnum from './Fields/InputEnum.vue';
  import InputDictionary from './Fields/InputDictionary.vue';
  import InputUnknown from './Fields/InputUnknown.vue';
  import ConfigCategory from './Category.vue';
  import InputSelect from './Fields/InputSelect.vue';
  import InputGames from './Fields/InputGames.vue';
  import { validateFieldValue } from '../../utils/validator';
  import { categorySlug } from '../../utils/configCategories';

  export default {
    name: 'ConfigEditor',
    components: { ConfigCategory },
    props: {
      fields: {
        type: Array,
        required: true,
      },
      model: {
        type: Object,
        required: true,
      },
      categories: Array,
      descriptions: Object,
      extendedFields: Object,
      deleteDefaultValues: {
        type: Boolean,
        required: false,
        default: true,
      },
      // Prefix for card DOM ids, so pill-tabs can scroll to a card
      // and ids stay unique when several editors share one page
      // (merged Config page: xrf / ui).
      idPrefix: {
        type: String,
        default: 'config',
      },
      // Bare: no card surface (password hash/encrypt modals, where
      // the editor sits inside an already-carded narrow modal).
      bare: {
        type: Boolean,
        default: false,
      },
    },
    computed: {
      // Grouped once per fields/categories change. The template
      // used to re-filter and re-sort every category on every
      // render, and a keystroke in one field re-rendered the
      // whole editor, so typing paid O(categories x fields) plus
      // sorts per character.
      groupedFields() {
        const grouped = {};
        if (!this.categories) return grouped;
        const byParam = new Map(this.fields.map(field => [field.param, field]));
        this.categories.forEach(category => {
          grouped[category.name] = category.fields
            .map(param => byParam.get(param))
            .filter(Boolean);
        });
        return grouped;
      },
      nonEmptyCategories() {
        if (!this.categories) return this.categories;

        return this.categories.filter(category => this.groupedFields[category.name].length);
      },
      uncategorizedFields() {
        if (!this.categories) return this.fields;

        const categorized = new Set();
        this.categories.forEach(category => category.fields.forEach(param => categorized.add(param)));
        return this.fields.filter(field => !categorized.has(field.param));
      },
      fieldByParamName() {
        return new Map(this.fields.map(field => [field.paramName, field]));
      },
      // Fields whose current model value fails validation (numeric
      // ranges, steamids). Computed from the model rather than by
      // walking child components, whose isValid may not be reactive
      // through category wrappers. Save handlers must block on this
      // instead of posting values the editor already flagged.
      invalidFields() {
        return this.fields.filter(field => {
          const value = (typeof this.model[field.paramName] !== 'undefined')
            ? this.model[field.paramName]
            : field.defaultValue;
          // Untouched field with no default (e.g. security-critical):
          // it stays out of the post, so it cannot block the save.
          if (typeof value === 'undefined') return false;
          // Every declared constraint, not just numeric ranges:
          // schema minimum/maximum, x-valid-values, maxItems and
          // collection element constraints all block the save.
          return validateFieldValue(value, field).length > 0;
        });
      },
      isValid() {
        return this.invalidFields.length === 0;
      },
    },
    methods: {
      // Commit values that are still sitting in a field (a typed
      // tag/dictionary entry not yet Added, an emptied text field
      // whose blur default has not flushed through the watcher)
      // into the model synchronously. Save handlers call this
      // first; without it, clicking Save lost the pending value.
      // Returns false when a pending value is invalid.
      flushPending() {
        const components = this.$refs.fieldComponents || [];
        return components.every(component => !component.commitPending || component.commitPending());
      },
      // Non-mutating counterpart for unsaved-changes checks:
      // asking must not commit pending tags/entries/permissions.
      hasPendingChanges() {
        const components = this.$refs.fieldComponents || [];
        return components.some(component => component.hasPendingChange
          && component.hasPendingChange(this.model[component.field]));
      },
      componentFromField(field) {
        switch (field.type) {
          case 'string':
          case 'uint64':
          case 'guid':
            return InputString;
          case 'boolean':
            return InputBoolean;
          case 'uint32':
          case 'uint16':
          case 'byte':
            return InputNumber;
          case 'flag':
            return InputFlag;
          case 'enum':
            return InputEnum;
          case 'hashSet':
          case 'list':
            if (field.param === 'GamesPlayedWhileIdle' && field.botName) return InputGames;
            if (['enum'].includes(field.values.type)) return (field.type === 'list') ? InputList : InputSet;
            if (['byte', 'uint16', 'uint32', 'uint64', 'string'].includes(field.values.type)) return InputTag;
            return InputUnknown;
          case 'dictionary':
            if (field.param === 'SteamUserPermissions') return InputSelect;
            return InputDictionary;
          default:
            return InputUnknown;
        }
      },
      updateModel(value, field) {
        const before = this.model[field];
        const fieldSchema = this.fieldByParamName.get(field);
        const defaultCheck = this.deleteDefaultValues && fieldSchema && typeof fieldSchema.defaultValue !== 'undefined' && this.isDefault(value, fieldSchema);

        if (defaultCheck) {
          // Vue.delete/set: mass-editor models gain keys dynamically,
          // and plain assignment of a new key is not reactive in
          // Vue 2 (the check summary then showed stale values).
          Vue.delete(this.model, field);
        } else if (Array.isArray(this.model[field]) && Array.isArray(value) && fieldSchema && !['dictionary', 'list'].includes(fieldSchema.type)) {
          // Hash sets are stored sorted; sort a copy (the field's
          // array is not ours to mutate) and compare strings as
          // strings - a numeric comparator on string tags is NaN
          // and left the order undefined.
          const sorted = [...value].sort((a, b) => ((typeof a === 'number' && typeof b === 'number')
            ? a - b
            : `${a}`.localeCompare(`${b}`)));
          Vue.set(this.model, field, sorted);
        } else {
          Vue.set(this.model, field, value);
        }

        // Real changes only: flushPending() re-emits every field,
        // and parents tracking unsaved edits must not go dirty
        // just because a save flushed the form. Compared without
        // JSON.stringify on every keystroke.
        if (!this.valuesEqual(this.model[field], before)) this.$emit('change', field);
      },
      valuesEqual(a, b) {
        if (a === b) return true;
        if (a === null || b === null || typeof a !== 'object' || typeof b !== 'object') return false;
        const aKeys = Object.keys(a);
        const bKeys = Object.keys(b);
        if (aKeys.length !== bKeys.length) return false;
        return aKeys.every(key => Object.prototype.hasOwnProperty.call(b, key)
          && this.valuesEqual(a[key], b[key]));
      },
      isDefault(value, fieldSchema) {
        return this.isEqual(value, fieldSchema.defaultValue, fieldSchema.type);
      },
      isEqual(a, b, type) {
        if (typeof a !== typeof b) return false;

        switch (type) {
          case 'uint32':
          case 'byte':
          case 'uint16':
          case 'uint64':
          case 'string':
          case 'boolean':
            return a === b;
          case 'hashSet':
            return a.length === b.length && a.every(item => b.includes(item));
          case 'list':
            return a.length === b.length && a.every((item, index) => item === b[index]);
          case 'dictionary':
            return Object.keys(a).length === Object.keys(b).length && Object.keys(a).every(key => a[key] === b[key]);
            // no default
        }

        return false;
      },
      getFields(names) {
        return this.fields.filter(field => names.includes(field.param));
      },
      cardId(name) {
        return `${this.idPrefix}-${categorySlug(name)}`;
      },
      // "Modern cards" grid placement: collection-style fields span
      // both columns, booleans render as toggle rows.
      fieldClass(field) {
        const classes = ['form-item--config'];
        if (field.type === 'boolean') classes.push('form-item--toggle');
        if (['flag', 'hashSet', 'list', 'dictionary'].includes(field.type)) classes.push('form-item--wide');
        return classes;
      },
    },
  };
</script>

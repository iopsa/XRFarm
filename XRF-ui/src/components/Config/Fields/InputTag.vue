<template>
  <div class="form-item">
    <input-label :label="label" :field="controlId" :hasDescription="hasDescription" :expanded="showDescription"></input-label>

    <div class="form-item__value">
      <div class="input-option__field">
        <div class="form-item__input form-item__input--tag-wrapper" :class="{ 'form-item__input--focus': focus }">
          <button v-for="(item, index) in value" :key="index" type="button" class="form-item__tag" :aria-label="`Remove ${item}`" @click.prevent="removeElement(index)">
            <span class="form-item__tag-value">{{ item }}</span>
            <FontAwesomeIcon class="form-item__tag-remove" icon="times"></FontAwesomeIcon>
          </button>

          <input :id="controlId" v-model="element" class="form-item__input form-item__input--tag" type="text" :aria-label="label" @keydown="onKeyDown" @paste="onPaste" @focus="onFocus" @blur="onBlur">
        </div>

        <button type="button" class="button" @click.prevent="addElement">
          {{ $t('add') }}
        </button>
      </div>

      <span v-if="hasErrors" class="form-item__error">{{ errorText }}</span>
    </div>

    <input-description v-if="hasDescription" v-show="showDescription" :description="description"></input-description>
  </div>
</template>

<script>
  import Input from './Input.vue';
  import { validateFieldValue } from '../../../utils/validator';

  export default {
    name: 'InputTag',
    mixins: [Input],
    data() {
      return {
        focus: false,
        element: '',
      };
    },
    computed: {
      isString() {
        return ['string', 'uint64'].includes(this.schema.values.type);
      },
      isNumber() {
        // byte included: byte tags used to be stored as strings
        // ("5"), which never matched numeric duplicates and were
        // posted with the wrong JSON type.
        return ['byte', 'uint32', 'uint16'].includes(this.schema.values.type);
      },
      errors() {
        // Committed value (maxItems, element constraints) plus
        // the pending element against its own schema. An empty
        // pending element is not an error yet.
        const errors = validateFieldValue(this.value, this.schema);
        if (this.element !== '' && this.element !== null && typeof this.element !== 'undefined') {
          validateFieldValue(`${this.element}`.trim(), this.schema.values).forEach(error => {
            if (!errors.includes(error)) errors.push(error);
          });
          if (typeof this.schema.maxItems === 'number'
            && this.pendingElement() !== null
            && !this.value.includes(this.pendingElement())
            && this.value.length >= this.schema.maxItems
            && !errors.some(error => error.includes('items'))) {
            errors.push(`more than ${this.schema.maxItems} items`);
          }
        }
        return errors;
      },
    },
    watch: {
      element(newValue, oldValue) {
        if (Number.isNaN(newValue)) this.element = oldValue;
      },
    },
    methods: {
      commitPending() {
        this._suppressUpdate = false;
        if (this.element !== '' && this.element !== null && typeof this.element !== 'undefined') {
          if (this.hasErrors) return false;
          this.addElement();
        }
        this.update();
        return true;
      },
      pendingElement() {
        if (this.element === '' || this.element === null || typeof this.element === 'undefined') return null;
        const element = (this.isNumber) ? parseInt(`${this.element}`.trim(), 10) : `${this.element}`.trim();
        if (!element && element !== 0) return null;
        return element;
      },
      pendingValue() {
        const element = this.pendingElement();
        if (element === null || this.value.includes(element)) return this.value;
        return [...this.value, element];
      },
      hasPendingChange(modelValue) {
        // A half-typed invalid element is unsaved work even
        // though it cannot be committed yet.
        if (this.pendingElement() !== null && this.hasErrors) return true;
        const effective = (typeof modelValue !== 'undefined') ? modelValue : this.schema.defaultValue;
        return JSON.stringify(this.pendingValue()) !== JSON.stringify(Array.isArray(effective) ? effective : []);
      },
      onResync() {
        this.element = '';
      },
      addElement() {
        if (this.hasErrors) return;

        const element = this.pendingElement();

        if (element === null) return;
        if (this.value.includes(element)) {
          this.element = '';
          return;
        }

        this.value.push(element);
        this.element = '';
      },
      removeElement(index) {
        // Keep the half-typed element: removing a chip is not a
        // request to discard what is being typed.
        this.value.splice(index, 1);
      },
      onPaste(event) {
        // Pasting a comma/newline separated list adds each entry
        // instead of one tag containing the separators. A single
        // value pastes normally.
        const text = event.clipboardData && event.clipboardData.getData('text');
        if (!text || !/[,\n]/.test(text)) return;
        const parts = text.split(/[,\n]+/).map(part => part.trim()).filter(Boolean);
        if (parts.length < 2) return;
        event.preventDefault();
        parts.forEach(part => {
          this.element = part;
          if (!this.hasErrors) this.addElement();
        });
        this.element = '';
      },
      onKeyDown($event) {
        const charCode = ($event.which) ? $event.which : $event.keyCode;

        // Enter/comma commit the tag. Tab must move focus (the
        // old handler preventDefaulted it, trapping keyboard
        // users in the field): commit a valid pending tag on
        // the way out, but never block the Tab itself. Space
        // only commits for numeric tags, where it cannot be
        // part of the value; string tags may contain spaces.
        if ([13, 188].includes(charCode)) {
          this.addElement();
          return $event.preventDefault();
        }

        if (charCode === 9) {
          if (this.pendingElement() !== null && !this.hasErrors) this.addElement();
          return undefined;
        }

        if (charCode === 32 && !this.isString && this.pendingElement() !== null) {
          this.addElement();
          return $event.preventDefault();
        }

        if (charCode === 8 && (!this.element || !this.element.length)) {
          this.value.splice(-1);
          return $event.preventDefault();
        }
        return undefined;
      },
      onFocus() {
        this.focus = true;
      },
      onBlur() {
        this.focus = false;
      },
    },
  };
</script>

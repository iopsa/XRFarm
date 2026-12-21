<template>
  <div class="form-item">
    <input-label :label="label" :field="controlId" :hasDescription="hasDescription" :expanded="showDescription"></input-label>

    <div class="form-item__value" :class="{ 'form-item__value--secret': isSecret }">
      <input :id="controlId" v-model="value" class="form-item__input" :type="inputType" :name="field" :placeholder="placeholder" @blur="onBlur" @keypress="onKeyPress">
      <button v-if="isSecret" type="button" class="form-item__eye" :aria-label="passwordVisible ? 'Hide value' : 'Show value'" @click="passwordVisible = !passwordVisible">
        <FontAwesomeIcon :icon="passwordVisible ? 'eye-slash' : 'eye'"></FontAwesomeIcon>
      </button>
      <span v-if="hasErrors" class="form-item__error">{{ errorText }}</span>
    </div>

    <input-description v-if="hasDescription" v-show="showDescription" :description="description"></input-description>
  </div>
</template>

<script>
  import Input from './Input.vue';

  export default {
    name: 'InputString',
    mixins: [Input],
    data() {
      return {
        passwordVisible: false,
      };
    },
    computed: {
      // Mask stored secrets (SteamPassword, IPCPassword, SteamParentalCode,
      // SteamTradeToken, ...) instead of
      // showing them in clear text. Only the rendering changes; the bound
      // value is untouched, so saving works exactly as before. The eye
      // toggle reveals the value on demand (slim create form preview).
      isSecret() {
        return /password|parentalcode|tradetoken/i.test(this.field);
      },
      inputType() {
        return (this.isSecret && !this.passwordVisible) ? 'password' : 'text';
      },
    },
    methods: {
      onBlur() {
        // Empty is a real value for a string field: clearing it
        // must not silently restore the default (that made some
        // fields impossible to clear). Only a nullable field
        // maps empty back to null.
        if (this.value === '' && this.schema.nullable) this.value = null;
      },
      commitPending() {
        this._suppressUpdate = false;
        this.onBlur();
        this.update();
        return true;
      },
      pendingValue() {
        // Blur semantics without mutating.
        return (this.value === '' && this.schema.nullable) ? null : this.value;
      },
      onResync() {
        this.passwordVisible = false;
      },
      onKeyPress($event) {
        if (this.schema.type !== 'uint64') return true;

        const charCode = ($event.which) ? $event.which : $event.keyCode;
        // Digits only: '.' (46) used to slip through into a
        // uint64 field and only fail later at validation.
        if (charCode > 31 && (charCode < 48 || charCode > 57)) return $event.preventDefault();
        return true;
      },
    },
  };
</script>

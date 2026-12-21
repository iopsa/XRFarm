<template>
  <div class="form-item">
    <input-label :label="label" :field="controlId" :hasDescription="hasDescription" :expanded="showDescription"></input-label>

    <div class="form-item__value">
      <button
        :id="controlId"
        type="button"
        class="toggle-slider"
        :class="{ 'toggle-slider--on': value }"
        role="switch"
        :aria-checked="value ? 'true' : 'false'"
        :aria-label="label"
        @click.prevent="value = !value"
      >
        <span class="toggle-slider__knob"></span>
      </button>
    </div>

    <input-description v-if="hasDescription" v-show="showDescription" :description="description"></input-description>
  </div>
</template>

<script>
  import Input from './Input.vue';

  export default {
    name: 'InputBoolean',
    mixins: [Input],
  };
</script>

<style lang="scss">
  .toggle-slider {
    background: var(--color-input);
    border: 0;
    border-radius: 999px;
    box-sizing: border-box;
    cursor: pointer;
    display: inline-flex;
    height: 30px;
    padding: 3px;
    transition: background 0.25s ease;
    width: 56px;

    &:focus-visible {
      outline: 2px solid var(--color-theme);
      outline-offset: 2px;
    }
  }

  .toggle-slider__knob {
    align-items: center;
    background: var(--color-background-light);
    border-radius: 50%;
    box-shadow: 0 1px 3px rgba(0, 0, 0, 0.18);
    color: var(--color-text-secondary);
    display: inline-flex;
    flex: none;
    font-size: 11px;
    height: 24px;
    justify-content: center;
    line-height: 1;
    transition: transform 0.25s ease, color 0.25s ease;
    width: 24px;
  }

  .toggle-slider--on {
    background: var(--color-theme);

    .toggle-slider__knob {
      color: var(--color-text-dark);
      transform: translateX(26px);
    }
  }
</style>

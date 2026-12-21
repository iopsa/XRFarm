<template>
  <button v-show="visible" type="button" class="bot-action" :aria-label="label || name || null" :class="[color ? `bot-action--${color}` : null, { 'bot-action--disabled': disabled }]" :disabled="disabled" @click="onClick">
    <span v-if="name" class="bot-action__label">{{ name }}</span>
    <FontAwesomeIcon v-if="icon" class="bot-action__icon" :icon="icon" :spin="spin"></FontAwesomeIcon>
  </button>
</template>

<script>
  export default {
    name: 'BotAction',
    props: {
      icon: String,
      name: String,
      label: String,
      action: Function,
      condition: Function,
      color: String,
      disabled: Boolean,
      spin: Boolean,
    },
    computed: {
      visible() {
        if (!this.condition) return true;
        return this.condition();
      },
    },
    methods: {
      onClick() {
        if (this.disabled) return;
        if (this.action) this.action();
        this.$emit('click');
      },
    },
  };
</script>

<style lang="scss">
  .bot-action {
    align-items: center;
    background: var(--color-input);
    border: 0;
    border-radius: 50%;
    font: inherit;
    padding: 0;
    color: var(--color-text-dark);
    cursor: pointer;
    display: inline-flex;
    height: 2.6em;
    justify-content: center;
    transition: background .3s, color .3s;
    width: 2.6em;

    &:hover {
      background: var(--color-button-default);
      color: var(--color-button-text);
    }
  }

  .bot-action--disabled {
    cursor: default;
    pointer-events: none;
  }

  .bot-action__label {
    display: none;
  }
</style>

<template>
  <router-link v-show="visible" v-slot="{ navigate }" custom :to="link">
    <button type="button" class="bot-action" :aria-label="label || name || null" @click="navigate">
      <span v-if="name" class="bot-action__label">{{ name }}</span>
      <FontAwesomeIcon v-if="icon" class="bot-action__icon" :icon="icon"></FontAwesomeIcon>
    </button>
  </router-link>
</template>

<script>
  export default {
    name: 'BotLink',
    props: {
      icon: String,
      name: String,
      label: String,
      link: Object,
      condition: Function,
    },
    computed: {
      visible() {
        if (!this.condition) return true;
        return this.condition();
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

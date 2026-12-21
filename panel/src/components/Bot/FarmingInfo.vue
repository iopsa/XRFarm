<template>
  <div class="farming-info" :aria-label="title ? `${title}: ${value}` : null">
    <div class="farming-info__icon" aria-hidden="true">
      <FontAwesomeIcon :icon="icon"></FontAwesomeIcon>
    </div>

    <p class="farming-info__value">
      {{ value }}
    </p>
  </div>
</template>

<script>
  export default {
    name: 'BotFarmingInfo',
    props: {
      icon: String,
      value: {},
      title: String,
    },
  };
</script>

<style lang="scss">
  .farming-info {
    align-items: center;
    background: var(--color-input);
    border-radius: 999px;
    display: inline-flex;
    gap: 0.45em;
    padding: 0.35em 0.8em;
  }

  .farming-info__icon {
    align-items: center;
    color: var(--color-text-dark);
    display: flex;
    font-size: 0.85em;
  }

  .farming-info__value {
    font-size: 0.85em;
    font-weight: 600;
    letter-spacing: -0.02em;
    margin: 0;
    white-space: nowrap;
  }
</style>

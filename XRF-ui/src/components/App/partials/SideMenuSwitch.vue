<template>
  <button type="button" class="side-menu__switch" role="switch" :aria-checked="checked ? 'true' : 'false'" :aria-label="$t('sidebar-dark-mode')" @click="$emit('click')">
    <span class="switch-track" :class="{ 'switch-track--on': checked }">
      <FontAwesomeIcon icon="sun" class="switch-track__icon switch-track__icon--left"></FontAwesomeIcon>
      <FontAwesomeIcon icon="moon" class="switch-track__icon switch-track__icon--right"></FontAwesomeIcon>
      <span class="switch-knob"></span>
    </span>
    <FontAwesomeIcon :icon="checked ? 'moon' : 'sun'" class="switch-collapsed-icon"></FontAwesomeIcon>
  </button>
</template>

<script>
  export default {
    name: 'SideMenuSwitch',
    props: {
      checked: {
        type: Boolean,
        required: true,
      },
    },
  };
</script>

<style lang="scss">
  .side-menu__switch {
    align-items: center;
    background: transparent;
    border: 0;
    cursor: pointer;
    display: flex;
    font: inherit;
    padding: 0;
  }

  /* Precise geometry: 60x32 track, 26px knob, 3px inset, 28px travel.
     Icon centers sit exactly on the knob centers (16px and 44px). */
  .switch-track {
    background: var(--color-background-light);
    border-radius: 999px;
    box-sizing: border-box;
    flex: none;
    height: 32px;
    position: relative;
    transition: background .3s;
    width: 60px;
  }

  .switch-track__icon {
    color: var(--color-text-secondary);
    font-size: 12px;
    position: absolute;
    top: 50%;
    transform: translate(-50%, -50%);
    transition: color .3s;
    z-index: 2;
  }

  .switch-track__icon--left {
    color: var(--color-button-text);
    left: 16px;
  }

  .switch-track__icon--right {
    left: 44px;
  }

  .switch-knob {
    background: var(--color-button-default);
    border-radius: 50%;
    height: 26px;
    left: 3px;
    position: absolute;
    top: 3px;
    transition: transform .3s;
    width: 26px;
    z-index: 1;
  }

  .switch-track--on .switch-knob {
    transform: translateX(28px);
  }

  .switch-track--on .switch-track__icon--left {
    color: var(--color-text-secondary);
  }

  .switch-track--on .switch-track__icon--right {
    color: var(--color-button-text);
  }

  .switch-collapsed-icon {
    display: none;
  }
</style>

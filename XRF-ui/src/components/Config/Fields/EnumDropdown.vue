<template>
  <div class="enum-dropdown" :class="{ 'enum-dropdown--open': open }">
    <button
      :id="id"
      ref="button"
      type="button"
      :aria-label="ariaLabel"
      class="form-item__input enum-dropdown__button"
      :disabled="disabled"
      aria-haspopup="listbox"
      :aria-expanded="open ? 'true' : 'false'"
      @click="toggle"
      @keydown="onButtonKeydown"
    >
      <span>{{ selectedName }}</span>
      <span class="enum-dropdown__chevron"></span>
    </button>
    <div
      v-if="open"
      ref="menu"
      class="enum-dropdown__menu"
      :class="{ 'enum-dropdown__menu--up': menuUp }"
      :style="menuStyle"
      role="listbox"
      @keydown="onMenuKeydown"
    >
      <button
        v-for="(option, index) in visibleOptions"
        :key="option.name"
        ref="options"
        type="button"
        class="enum-dropdown__option"
        :class="{ 'enum-dropdown__option--selected': option.value === value, 'enum-dropdown__option--highlighted': index === highlightedIndex }"
        role="option"
        :aria-selected="option.value === value ? 'true' : 'false'"
        @click="select(option.value)"
        @mouseenter="highlightedIndex = index"
      >
        <span>{{ option.name }}</span>
        <span v-if="option.value === value" class="enum-dropdown__check">✔</span>
      </button>
      <p v-if="!visibleOptions.length && emptyText" class="enum-dropdown__empty">{{ emptyText }}</p>
    </div>
  </div>
</template>

<script>
  export default {
    name: 'EnumDropdown',
    props: {
      id: { type: String, default: null },
      ariaLabel: { type: String, default: null },
      value: { type: [String, Number], default: null },
      // [{ name, value, hidden }]
      options: { type: Array, required: true },
      placeholder: { type: String, default: '' },
      emptyText: { type: String, default: '' },
      disabled: { type: Boolean, default: false },
    },
    data() {
      return {
        open: false,
        highlightedIndex: -1,
        menuUp: false,
        menuStyle: {},
      };
    },
    computed: {
      visibleOptions() {
        return this.options.filter(option => !option.hidden);
      },
      selectedName() {
        const selected = this.options.find(option => option.value === this.value);
        return selected ? selected.name : this.placeholder;
      },
      selectedIndex() {
        return this.visibleOptions.findIndex(option => option.value === this.value);
      },
    },
    mounted() {
      document.addEventListener('click', this.closeOnOutsideClick);
      window.addEventListener('resize', this.onResize);
    },
    beforeDestroy() {
      document.removeEventListener('click', this.closeOnOutsideClick);
      window.removeEventListener('resize', this.onResize);
    },
    methods: {
      toggle() {
        if (this.disabled) return;
        if (this.open) this.close();
        else this.openMenu();
      },
      openMenu(focusIndex) {
        this.open = true;
        this.highlightedIndex = (typeof focusIndex === 'number')
          ? focusIndex
          : Math.max(this.selectedIndex, 0);
        this.$nextTick(() => {
          this.adjustPosition();
          this.focusOption(this.highlightedIndex);
        });
      },
      close(refocus = false) {
        this.open = false;
        this.menuUp = false;
        this.menuStyle = {};
        if (refocus && this.$refs.button) this.$refs.button.focus();
      },
      select(value) {
        this.$emit('input', value);
        this.close(true);
      },
      closeOnOutsideClick(event) {
        if (this.open && !this.$el.contains(event.target)) this.close();
      },
      onResize() {
        if (this.open) this.adjustPosition();
      },
      // Flip above the button when there is not enough room below,
      // cap the menu height to the room that actually exists (a
      // fixed 16rem menu was clipped by the modal/scrollport near
      // the bottom when flipping did not help), and shift sideways
      // so the menu stays inside the viewport.
      adjustPosition() {
        const { menu } = this.$refs;
        if (!menu) return;

        const rect = menu.getBoundingClientRect();
        const buttonRect = this.$refs.button.getBoundingClientRect();
        const spaceBelow = window.innerHeight - buttonRect.bottom - 16;
        const spaceAbove = buttonRect.top - 16;
        this.menuUp = rect.height > spaceBelow && spaceAbove > spaceBelow;
        const available = Math.max(96, this.menuUp ? spaceAbove : spaceBelow);

        let shift = 0;
        if (rect.right > window.innerWidth - 8) shift = window.innerWidth - 8 - rect.right;
        if (rect.left + shift < 8) shift = 8 - rect.left;
        this.menuStyle = {
          maxHeight: `${Math.min(available, Math.max(rect.height, 96))}px`,
          ...(shift ? { transform: `translateX(${shift}px)` } : {}),
        };
      },
      focusOption(index) {
        const options = this.$refs.options || [];
        if (options[index]) options[index].focus();
      },
      moveHighlight(delta) {
        const count = this.visibleOptions.length;
        if (!count) return;
        this.highlightedIndex = (this.highlightedIndex + delta + count) % count;
        this.focusOption(this.highlightedIndex);
      },
      onButtonKeydown(event) {
        if (this.disabled) return;
        switch (event.key) {
          case 'ArrowDown':
            event.preventDefault();
            if (this.open) this.moveHighlight(1);
            else this.openMenu(Math.max(this.selectedIndex, 0));
            break;
          case 'ArrowUp':
            event.preventDefault();
            if (this.open) this.moveHighlight(-1);
            else this.openMenu(this.selectedIndex >= 0 ? this.selectedIndex : this.visibleOptions.length - 1);
            break;
          case 'Escape':
            if (this.open) {
              event.preventDefault();
              // Keep the press from reaching the modal's Escape
              // handler: it was meant for this dropdown only.
              event.stopPropagation();
              this.close(true);
            }
            break;
          default:
            break;
        }
      },
      onMenuKeydown(event) {
        switch (event.key) {
          case 'ArrowDown':
            event.preventDefault();
            this.moveHighlight(1);
            break;
          case 'ArrowUp':
            event.preventDefault();
            this.moveHighlight(-1);
            break;
          case 'Home':
            event.preventDefault();
            this.highlightedIndex = 0;
            this.focusOption(0);
            break;
          case 'End':
            event.preventDefault();
            this.highlightedIndex = this.visibleOptions.length - 1;
            this.focusOption(this.highlightedIndex);
            break;
          case 'Escape':
            event.preventDefault();
            event.stopPropagation();
            this.close(true);
            break;
          case 'Tab':
            this.close();
            break;
          default:
            break;
        }
      },
    },
  };
</script>

<style lang="scss">
  .enum-dropdown {
    min-width: 0;
    position: relative;
  }

  .enum-dropdown__button {
    align-items: center;
    cursor: pointer;
    display: flex;
    font: inherit;
    justify-content: space-between;
    text-align: left;

    &:disabled {
      cursor: default;
      opacity: 0.6;
    }
  }

  .enum-dropdown__chevron {
    border-bottom: 2px solid var(--color-text-secondary);
    border-right: 2px solid var(--color-text-secondary);
    flex: none;
    height: 7px;
    margin-left: 1rem;
    transform: rotate(45deg) translateY(-2px);
    transition: transform .3s cubic-bezier(0.34, 1.56, 0.64, 1);
    width: 7px;
  }

  .enum-dropdown--open .enum-dropdown__chevron {
    transform: rotate(225deg) translateY(-2px);
  }

  .enum-dropdown__menu {
    animation: enum-menu-in 0.22s cubic-bezier(0.22, 1, 0.36, 1);
    background: var(--color-background-light);
    border-radius: 16px;
    box-shadow: 0 12px 32px rgba(0, 0, 0, 0.16);
    left: 0;
    max-height: 16rem;
    overflow-y: auto;
    padding: 0.4rem;
    position: absolute;
    right: 0;
    scrollbar-width: none;
    max-width: calc(100vw - 1rem);
    top: calc(100% + 0.5rem);
    z-index: 60;

    &::-webkit-scrollbar {
      display: none;
    }
  }

  @keyframes enum-menu-in {
    from {
      opacity: 0;
      transform: translateY(-6px) scale(0.98);
    }

    to {
      opacity: 1;
      transform: none;
    }
  }

  .enum-dropdown__menu--up {
    animation-name: enum-menu-in-up;
    bottom: calc(100% + 0.5rem);
    top: auto;
  }

  @keyframes enum-menu-in-up {
    from {
      opacity: 0;
      transform: translateY(6px) scale(0.98);
    }

    to {
      opacity: 1;
      transform: none;
    }
  }

  .enum-dropdown__option {
    align-items: center;
    background: transparent;
    border: 0;
    border-radius: 999px;
    color: var(--color-text-dark);
    cursor: pointer;
    display: flex;
    font: inherit;
    font-size: 0.9375em;
    justify-content: space-between;
    padding: 0.6rem 1rem;
    text-align: left;
    width: 100%;

    &:hover, &:focus-visible {
      background: var(--color-input);
      outline: none;
    }
  }

  .enum-dropdown__option--highlighted {
    background: var(--color-input);
  }

  .enum-dropdown__option--selected {
    font-weight: 600;
  }

  .enum-dropdown__check {
    font-size: 0.8em;
  }

  .enum-dropdown__empty {
    color: var(--color-text-secondary);
    margin: 0;
    padding: 0.6rem 1rem;
  }
</style>

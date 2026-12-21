<template>
  <transition name="modal" duration="340" appear>
    <div v-if="isShown" ref="modalRoot" class="modal" role="dialog" aria-modal="true" :aria-label="dialogLabel">
      <div class="modal__background" @click.self="close"></div>
      <div class="modal__body">
        <button ref="closeButton" type="button" class="modal__close" aria-label="Close" @click="close()"><FontAwesomeIcon icon="times"></FontAwesomeIcon></button>
        <button v-if="showArrows" type="button" class="modal__arrow left" aria-label="Previous bot" @click="next('left', $event)"><FontAwesomeIcon icon="chevron-left"></FontAwesomeIcon></button>
        <button v-if="showArrows" type="button" class="modal__arrow right" aria-label="Next bot" @click="next('right', $event)"><FontAwesomeIcon icon="chevron-right"></FontAwesomeIcon></button>
        <div class="modal__main">
          <router-view ref="modal" name="modal"></router-view>
        </div>
      </div>
    </div>
  </transition>
</template>

<script>
  import { mapGetters } from 'vuex';
  import { clearAllDrafts } from '../../utils/configDraft';

  const interactiveSelector = 'button, a, input, select, textarea, [contenteditable], [role="button"], [role="switch"], [role="listbox"], [role="option"], [role="menu"], [role="menuitem"], .multiselect';
  const focusableSelector = 'a[href], button:not([disabled]), input:not([disabled]), select:not([disabled]), textarea:not([disabled]), [tabindex]:not([tabindex="-1"])';

  export default {
    name: 'AppModal',
    data() {
      return {
        previouslyFocused: null,
      };
    },
    computed: {
      ...mapGetters({
        bots: 'bots/bots',
      }),
      isShown() {
        return !!this.$route.meta.modal;
      },
      showArrows() {
        return !!this.$route.meta.arrows && this.bots.length > 1;
      },
      // Accessible name for the dialog: route + bot, instead of
      // an unnamed dialog announced as just "dialog".
      dialogLabel() {
        const names = {
          'bot': this.$t('modal-bot'),
          'bot-create': this.$t('modal-bot-create'),
          'bot-copy': this.$t('bot-copy'),
          'bot-delete': this.$t('modal-bot-delete'),
          'bot-config': this.$t('modal-bot-config'),
          'bot-bgr': this.$t('modal-bot-bgr'),
          'bot-input': this.$t('modal-bot-input'),
          'password-hash': this.$t('modal-password-hash'),
          'password-encrypt': this.$t('modal-password-encrypt'),
        };
        const base = names[this.$route.name] || this.$route.name || 'Dialog';
        return this.$route.params.bot ? `${base}: ${this.$route.params.bot}` : base;
      },
    },
    watch: {
      isShown(shown) {
        if (shown) {
          this.previouslyFocused = document.activeElement;
          this.$nextTick(() => {
            // Move focus into the dialog (unless a field inside
            // already claimed it, e.g. BotCreate's name input).
            const root = this.$refs.modalRoot;
            if (root && !root.contains(document.activeElement) && this.$refs.closeButton) {
              this.$refs.closeButton.focus();
            }
          });
        } else if (this.previouslyFocused && this.previouslyFocused.focus) {
          this.previouslyFocused.focus();
          this.previouslyFocused = null;
        }
      },
    },
    created() {
      document.addEventListener('keyup', this.onKeyPress);
      document.addEventListener('keydown', this.onKeyDown);
      if (typeof window !== 'undefined') window.addEventListener('beforeunload', this.onBeforeUnload);
    },
    beforeDestroy() {
      document.removeEventListener('keyup', this.onKeyPress);
      document.removeEventListener('keydown', this.onKeyDown);
      if (typeof window !== 'undefined') window.removeEventListener('beforeunload', this.onBeforeUnload);
    },
    methods: {
      onBeforeUnload(event) {
        const child = this.$refs.modal;
        if (this.isShown && child && typeof child.hasUnsavedChanges === 'function'
          && child.hasUnsavedChanges()) {
          event.preventDefault();
          event.returnValue = '';
        }
      },
      // Every exit (X, background, Escape) goes through here, so
      // this is where unsaved edits are guarded - previously
      // only the bot-switch arrows asked, and X/background/
      // Escape silently discarded them. Explicit Cancel buttons
      // pass skipUnsaved: cancelling IS the discard decision.
      confirmDiscard() {
        const child = this.$refs.modal;
        if (!child || typeof child.hasUnsavedChanges !== 'function') return true;
        if (!child.hasUnsavedChanges()) return true;
        // eslint-disable-next-line no-alert
        return window.confirm(this.$t('config-unsaved-leave'));
      },
      close(force = false, skipUnsaved = false) {
        // A bot creation/copy in progress owns its teardown: closing
        // via X/background/Escape cancels it server-side (or finishes
        // it if the bot already connected) instead of abandoning a
        // Guard-waiting bot with no UI. The child calls back with
        // force=true once it has handled that.
        const child = this.$refs.modal;
        if (!force && child && child.creating && typeof child.cancelCreate === 'function') {
          child.cancelCreate();
          return;
        }
        // Hash/encrypt detours: X/background/Escape behave
        // exactly like their Cancel button - back to the editor
        // with its stashed draft restored. They used to jump to
        // the close route and clearAllDrafts() below, silently
        // discarding the unsaved config edits Cancel preserves.
        if (!force && child && typeof child.cancelModal === 'function') {
          child.cancelModal();
          return;
        }
        if (!force && !skipUnsaved && !this.confirmDiscard()) return;
        // The route-leave guard of the child must not ask again
        // for the navigation this close is about to make.
        if (child) child._leaveConfirmed = true;
        // Closing abandons any hash/encrypt draft instead of
        // resurrecting it (secrets included) on a later open.
        clearAllDrafts();
        this.$router.push({ name: this.$route.meta.closeRoute });
      },
      onKeyDown(event) {
        if (!this.isShown) return;
        if (event.key === 'Escape') {
          this.onEscape(event);
          return;
        }
        // Focus trap: Tab cycles inside the modal instead of
        // wandering into the page behind it.
        if (event.key !== 'Tab') return;
        const root = this.$refs.modalRoot;
        if (!root) return;
        const focusable = [...root.querySelectorAll(focusableSelector)]
          .filter(el => el.offsetParent !== null || el === document.activeElement);
        if (!focusable.length) return;
        const first = focusable[0];
        const last = focusable[focusable.length - 1];
        if (event.shiftKey && (document.activeElement === first || !root.contains(document.activeElement))) {
          event.preventDefault();
          last.focus();
        } else if (!event.shiftKey && (document.activeElement === last || !root.contains(document.activeElement))) {
          event.preventDefault();
          first.focus();
        }
      },
      back() {
        this.$router.push(this.$route.path.slice(0, this.$route.path.lastIndexOf('/')));
      },
      onEscape(event) {
        if (event.ctrlKey || event.metaKey || event.altKey) return;
        // Escape closes only the topmost layer. An open dropdown
        // or confirmation owns this press: EnumDropdown stops the
        // keydown from reaching here, vue-multiselect closes on
        // keyup (still --active now), and the brand confirmation
        // handles its own keydown after this listener. Closing
        // the modal here used to discard unsaved edits when the
        // user only meant to dismiss the dropdown/confirm.
        if (document.querySelector('.enum-dropdown--open, .multiselect--active, .brand__confirm')) return;
        // A child sub-state (e.g. BGR check/reset confirm) steps
        // back instead of the modal closing under it.
        const child = this.$refs.modal;
        if (child && typeof child.onEscape === 'function' && child.onEscape()) return;
        // Escape closes (with the unsaved guard in close())
        // even from a text field: it used to do nothing there,
        // so Escape behaved differently depending on focus.
        this.close();
      },
      onKeyPress(event) {
        // Ignore key presses when the modal is not visible
        if (!this.isShown) return;
        if (event.ctrlKey || event.metaKey || event.altKey) return;

        const active = document.activeElement;

        // Escape is handled on keydown (onEscape): on keyup the
        // dropdown/confirm layer had already closed, so the modal
        // could no longer tell the press was meant for it.
        switch (event.key) {
          case 'ArrowRight':
          case 'ArrowLeft': {
            // Only modals that show bot-switch arrows react, and
            // never while focus is on an interactive control: an
            // arrow on a button/dropdown/toggle used to switch
            // bot (discarding unsaved edits) instead of operating
            // the control.
            if (!this.showArrows) return;
            const target = (event.target && event.target.closest) ? event.target : active;
            if (target && target.closest && target.closest(interactiveSelector)) return;
            if (active && active.closest && active.closest(interactiveSelector)) return;
            this.next((event.key === 'ArrowRight') ? 'right' : 'left');
            break;
          }
          // no default
        }
      },
      next(direction, event) {
        if (!this.showArrows) return;
        // Unsaved edits are never discarded silently by a switch.
        const child = this.$refs.modal;
        if (child && typeof child.hasUnsavedChanges === 'function' && child.hasUnsavedChanges()) {
          // eslint-disable-next-line no-alert
          if (!window.confirm(this.$t('config-unsaved-switch'))) return;
          child._leaveConfirmed = true;
        }
        // Blur the arrow button so keyboard arrows keep working
        // after a mouse switch (focus on a button scopes them out).
        if (event && event.currentTarget && event.currentTarget.blur) event.currentTarget.blur();
        const currentIndex = this.bots.findIndex(bot => bot.name === this.$route.params.bot);
        if (currentIndex === -1) return;
        let targetIndex = currentIndex + ((direction === 'left') ? -1 : 1);

        if (targetIndex > this.bots.length - 1) targetIndex = 0;
        else if (targetIndex < 0) targetIndex = this.bots.length - 1;

        this.$router.push({ name: this.$route.name, params: { bot: this.bots[targetIndex].name } });
      },
    },
  };
</script>

<style lang="scss">
  .modal {
    align-items: center;
    bottom: 0;
    box-sizing: border-box;
    padding: env(safe-area-inset-top, 0px) env(safe-area-inset-right, 0px)
      env(safe-area-inset-bottom, 0px) env(safe-area-inset-left, 0px);
    display: flex;
    justify-content: center;
    left: 0;
    position: fixed;
    right: 0;
    top: 0;
    z-index: 1020;
  }

  .modal__background {
    background: rgba(10, 10, 10, 0.45);
    bottom: 0;
    left: 0;
    position: fixed;
    right: 0;
    top: 0;
    transition: background .2s linear;
  }

  .modal__body {
    position: relative;
    transition: opacity .34s cubic-bezier(.22, 1.4, .36, 1), transform .34s cubic-bezier(.22, 1.4, .36, 1);
  }

  .modal__main {
    background: var(--color-background-modal);
    border-radius: 24px;
    box-sizing: border-box;
    display: flex;
    flex-direction: column;
    max-height: 80vh;
    max-height: 80dvh;
    max-width: min(92vw, 720px);
    width: min(92vw, 720px);
    position: relative;
    z-index: 21;

    > div {
      box-sizing: border-box;
      display: flex;
      flex-direction: column;
    }
  }

  /* Bot profile/delete/password modals: size the modal to the
     profile content (430px + 1.5em padding each side) instead of the
     wide 720px config width, which left the content in a narrow
     left column with dead space on the right and the delete button
     stranded mid-modal (user report 2026-12-12). */
  .modal__main:has(.main-container--bot-profile) {
    width: min(92vw, 478px);
  }

  @media screen and (min-width: 701px) {
    .modal__body:has(.main-container--bot-profile) .modal__close {
      right: 1.5em;
    }
  }

  .modal__close {
    background: var(--color-button-default);
    border: 0;
    border-radius: 50%;
    color: var(--color-button-text);
    cursor: pointer;
    font-size: 0.85em;
    padding: 0.55em 0.7em;
    position: absolute;
    right: 0.9em;
    top: 0.9em;
    z-index: 22;
  }

  .modal-enter, .modal-leave-to {
    .modal__background {
      background: rgba(#000000, 0);
    }

    .modal__body {
      opacity: 0;
      transform: scale(0.88) translateY(16px);
    }
  }

  .modal__arrow {
    background: transparent;
    border: 0;
    color: var(--color-text-secondary);
    cursor: pointer;
    font-size: 1.5em;
    position: absolute;
    top: 50%;

    &.left {
      left: -1em;
    }

    &.right {
      right: -1em;
    }
  }

  /* Narrow screens: the modal is 92vw, so arrows parked outside
     it fell off-screen (or into a sliver of background) with a
     ~24px tap target. Bring them inside as visible 44px
     circular buttons over the sheet edge. */
  @media screen and (max-width: 450px) {
    .modal__arrow {
      align-items: center;
      background: var(--color-background-modal);
      border: 1px solid var(--color-border);
      border-radius: 50%;
      box-shadow: 0 6px 18px rgba(0, 0, 0, 0.18);
      display: grid;
      font-size: 1.1em;
      height: 44px;
      justify-items: center;
      padding: 0;
      transform: translateY(-50%);
      width: 44px;
      z-index: 22;

      &.left {
        left: 0.35rem;
      }

      &.right {
        right: 0.35rem;
      }
    }
  }
</style>

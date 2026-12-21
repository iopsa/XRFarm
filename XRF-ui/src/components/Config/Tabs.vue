<template>
  <nav
    v-if="tabs.length > 1"
    ref="bar"
    class="config-tabs"
    :class="{
      'config-tabs--fade-left': canScrollLeft,
      'config-tabs--fade-right': canScrollRight
    }"
    :aria-label="label"
    @scroll="updateFade"
    @scrollend="updateFade"
  >
    <button
      v-for="tab in tabs"
      :key="tab.id"
      ref="tabButtons"
      type="button"
      class="config-tabs__tab"
      :class="{ 'config-tabs__tab--active': tab.id === activeId }"
      :aria-current="tab.id === activeId ? 'true' : undefined"
      @click="go(tab.id)"
    >
      {{ tab.label }}
    </button>
  </nav>
</template>

<script>
  // Category pill-tabs ("Modern cards" redesign, user choice
  // 2026-12-12). The page stays one long scroll - every card and
  // field remains mounted, so save/validation semantics are exactly
  // as before - and a tab simply scrolls its card into view. The
  // active pill follows the scroll position.
  //
  // Scrollspy is position-based, not IntersectionObserver-based:
  // the active tab is the last section whose top has passed under
  // the sticky tab bar. The old observer band (-25%/-65%) lit the
  // wrong tab for short sections (IP Bans is one small card, so
  // the UI Config section below it entered the band first) and on
  // first load before the editors finished laying out.
  export default {
    name: 'ConfigTabs',
    props: {
      // [{ id, label }] - id is the DOM id of the target section/card
      tabs: { type: Array, required: true },
      label: { type: String, default: 'Sections' },
    },
    data() {
      return {
        activeId: this.tabs.length ? this.tabs[0].id : null,
        canScrollLeft: false,
        canScrollRight: false,
        // After a tab click the smooth scroll passes intermediate
        // sections; the spy stays locked to the clicked tab until
        // the scroll settles or the user scrolls manually.
        spyLockedUntil: 0,
        spyFrame: null,
        settleTimer: null,
        fadeTimer: null,
      };
    },
    watch: {
      tabs() {
        this.$nextTick(() => {
          this.updateFade();
          this.spy();
        });
      },
      activeId() {
        this.$nextTick(this.ensureActiveVisible);
      },
    },
    mounted() {
      document.addEventListener('scroll', this.onScroll, true);
      window.addEventListener('resize', this.onResize);
      window.addEventListener('wheel', this.unlockSpy, { passive: true });
      window.addEventListener('touchmove', this.unlockSpy, { passive: true });
      this.$nextTick(() => {
        this.updateFade();
        this.spy();
      });
      // Editors load their fields asynchronously and the sections
      // grow; re-check once layout has settled so the initial
      // highlight matches what is actually on screen.
      this.settleTimer = setTimeout(() => {
        this.updateFade();
        this.spy();
      }, 400);
    },
    beforeDestroy() {
      document.removeEventListener('scroll', this.onScroll, true);
      window.removeEventListener('resize', this.onResize);
      window.removeEventListener('wheel', this.unlockSpy);
      window.removeEventListener('touchmove', this.unlockSpy);
      if (this.spyFrame) cancelAnimationFrame(this.spyFrame);
      if (this.settleTimer) clearTimeout(this.settleTimer);
      if (this.fadeTimer) clearTimeout(this.fadeTimer);
    },
    methods: {
      go(id) {
        const el = document.getElementById(id);
        if (!el) return;
        this.activeId = id;
        this.spyLockedUntil = Date.now() + 1500;

        // Scroll ONLY the inner container, never scrollIntoView:
        // that scrolls every scrollable ancestor, and on the
        // Config page the document is scrollable too (.content is
        // min-height 100vh plus padding/footer around the
        // full-height main), so a tab click dragged the whole
        // scrollport up under the fixed header and the sticky
        // tab bar settled clipped beneath it. Manual wheel
        // scrolling only moves the inner container, which is why
        // it never reproduced by hand. The landing offset is the
        // target scroll-margin-top from CSS, so the sticky bar
        // geometry stays defined in one place.
        const margin = parseFloat(window.getComputedStyle(el).scrollMarginTop) || 0;
        const scroller = this.scrollContainer();
        if (!scroller || scroller === document.scrollingElement) {
          const y = el.getBoundingClientRect().top + window.scrollY - margin;
          window.scrollTo({ top: Math.max(0, y), behavior: window.matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });
          return;
        }
        const top = scroller.scrollTop
          + (el.getBoundingClientRect().top - scroller.getBoundingClientRect().top)
          - margin;
        scroller.scrollTo({ top: Math.max(0, top), behavior: window.matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });
      },
      unlockSpy() {
        this.spyLockedUntil = 0;
      },
      onResize() {
        this.updateFade();
        this.onScroll();
      },
      onScroll() {
        if (this.spyFrame) return;
        this.spyFrame = requestAnimationFrame(() => {
          this.spyFrame = null;
          this.spy();
        });
      },
      spy() {
        if (Date.now() < this.spyLockedUntil) return;
        if (!this.tabs.length) return;

        const { bar } = this.$refs;
        const threshold = (bar ? bar.getBoundingClientRect().bottom : 0) + 24;

        // At the very bottom of the scroll container the last
        // section is in view even if its top never reaches the
        // threshold (short final section, floating-save padding).
        const scroller = this.scrollContainer();
        if (scroller && scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight <= 2
          && scroller.scrollTop > 0) {
          this.activeId = this.tabs[this.tabs.length - 1].id;
          return;
        }

        let active = this.tabs[0].id;
        this.tabs.forEach(tab => {
          const el = document.getElementById(tab.id);
          if (el && el.getBoundingClientRect().top <= threshold) active = tab.id;
        });
        this.activeId = active;
      },
      scrollContainer() {
        let el = this.$refs.bar ? this.$refs.bar.parentElement : null;
        while (el && el !== document.body) {
          const style = window.getComputedStyle(el);
          if (/(auto|scroll)/.test(style.overflowY) && el.scrollHeight > el.clientHeight) return el;
          el = el.parentElement;
        }
        return document.scrollingElement;
      },
      // Horizontal overflow affordance: fade the edge(s) that have
      // more tabs behind them instead of hard-clipping a tab
      // mid-word against the bar edge.
      updateFade() {
        const { bar } = this.$refs;
        if (!bar) return;
        this.canScrollLeft = bar.scrollLeft > 4;
        this.canScrollRight = bar.scrollLeft + bar.clientWidth < bar.scrollWidth - 4;
      },
      ensureActiveVisible() {
        const { bar } = this.$refs;
        const buttons = this.$refs.tabButtons || [];
        const index = this.tabs.findIndex(tab => tab.id === this.activeId);
        const button = buttons[index];
        if (!bar || !button) return;

        // Rect-based, not offsetLeft: offsetParent depends on
        // which ancestor happens to be positioned, and a wrong
        // base overshoots the bar to its end, which also kills
        // the right-edge fade while tabs remain hidden.
        const pad = 12;
        const barRect = bar.getBoundingClientRect();
        const buttonRect = button.getBoundingClientRect();
        let delta = 0;
        if (buttonRect.left < barRect.left + pad) {
          delta = buttonRect.left - (barRect.left + pad);
        } else if (buttonRect.right > barRect.right - pad) {
          delta = buttonRect.right - (barRect.right - pad);
        }
        if (delta) bar.scrollBy({ left: delta, behavior: window.matchMedia('(prefers-reduced-motion: reduce)').matches ? 'auto' : 'smooth' });

        // The fade must reflect the settled position, not the
        // pre-scroll one: @scroll/@scrollend cover most cases,
        // this timer covers browsers without scrollend.
        this.updateFade();
        if (this.fadeTimer) clearTimeout(this.fadeTimer);
        this.fadeTimer = setTimeout(() => this.updateFade(), 450);
      },
    },
  };
</script>

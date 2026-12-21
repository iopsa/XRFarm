<template>
  <!-- A real link, not a div with role=button: middle-click /
       open-in-new-tab, link semantics for assistive tech, and
       the name+status text inside names the link. -->
  <router-link class="bot" :class="[`status--${bot.status}`]" :to="{ name: 'bot', params: { bot: bot.name } }">
    <img class="bot__avatar" loading="lazy" decoding="async" :src="bot.avatarURL" :alt="bot.name">

    <div class="bot__status">
      <span class="bot__status-property bot__status-property--name">{{ bot.viewableName }}</span>
      <span class="bot__status-property bot__status-property--text">{{ bot.statusText }}</span>
    </div>

    <span class="bot__chip"><span class="bot__chip-dot"></span>{{ chipText }}</span>
  </router-link>
</template>

<script>
  export default {
    name: 'BotCard',
    props: {
      bot: Object,
    },
    computed: {
      chipText() {
        if (this.bot.lifecycleTransitional) return this.$t(`bot-status-${this.bot.lifecycleState}`);
        if (this.bot.paused && this.bot.lifecycleRunning) return this.$t('bot-status-paused');
        return this.$t(`bot-status-${this.bot.status}`);
      },
    },
  };
</script>

<style lang="scss" scoped>
  .bot {
    align-items: center;
    color: inherit;
    background: var(--color-background-light);
    border-radius: 16px;
    cursor: pointer;
    display: grid;
    gap: 0.65em;
    grid-template-columns: min-content 1fr auto;
    overflow: hidden;
    padding: 0.8em;
    position: relative;

    /* Staggered entrance (user-approved preview 2026-12-13) */
    animation: bot-card-in 0.55s cubic-bezier(0.22, 1, 0.36, 1) backwards;
    box-shadow: 0 8px 24px rgba(60, 48, 28, 0.08);
    /* Lift via top, not transform: a transform would break the
       card spotlight's fixed-attachment gradient coordinates. */
    top: 0;
    transition: top 0.28s cubic-bezier(0.22, 1, 0.36, 1), box-shadow 0.28s;
    /* Capped: at 100 bots the last card waited ~7s invisible. */
    animation-delay: min(calc(var(--i, 0) * 70ms), 840ms);
  }

  /* Hover lift + press (user-approved polish preview 2026-12-13) */
  .bot:hover {
    box-shadow: 0 18px 36px rgba(60, 48, 28, 0.15);
    top: -3px;
  }

  .bot:active {
    box-shadow: 0 6px 16px rgba(60, 48, 28, 0.10);
    top: 0;
  }

  @keyframes bot-card-in {
    from {
      opacity: 0;
      transform: translateY(18px) scale(0.97);
    }

    to {
      opacity: 1;
      transform: none;
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .bot {
      animation: none;
    }
  }

  /* Card spotlight (user-approved preview 2026-12-13): edge + surface
     glow follows the cursor, using the same --dot-x/--dot-y the
     background dot grid tracks. Fine-pointer large layouts only. */
  @media (hover: hover) and (pointer: fine) and (min-width: 701px) {
    .bot::before, .bot::after {
      border-radius: inherit;
      content: '';
      inset: 0;
      opacity: 0;
      pointer-events: none;
      position: absolute;
      transition: opacity 0.35s;
    }

    .bot::before {
      background: radial-gradient(circle 180px at var(--dot-x, 50%) var(--dot-y, 50%), rgba(var(--accent-rgb), 0.14), transparent 70%);
      background-attachment: fixed;
    }

    .bot::after {
      background: radial-gradient(circle 150px at var(--dot-x, 50%) var(--dot-y, 50%), rgba(var(--accent-rgb), 0.85), rgba(var(--accent-rgb), 0.08) 60%, transparent 75%);
      background-attachment: fixed;
      mask: linear-gradient(#000 0 0) content-box, linear-gradient(#000 0 0);
      mask-composite: exclude;
      padding: 1.5px;
      -webkit-mask: linear-gradient(#000 0 0) content-box, linear-gradient(#000 0 0);
      -webkit-mask-composite: xor;
    }

    .bot:hover::before, .bot:hover::after {
      opacity: 1;
    }
  }

  .bot__avatar {
    border-radius: 50%;
    display: block;
    height: 2.4em;
    object-fit: cover;
    width: 2.4em;
  }

  .bot__status {
    display: flex;
    flex-direction: column;
    min-width: 0;
    overflow: hidden;
  }

  .bot__status-property {
    display: inline-block;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }

  .bot__status-property--name {
    font-size: 0.92em;
    font-weight: 600;
    letter-spacing: -0.02em;
  }

  .bot__status-property--text {
    color: var(--color-text-secondary);
    font-size: 0.78em;
  }

  .bot__chip {
    align-items: center;
    background: var(--color-input);
    border-radius: 999px;
    display: inline-flex;
    font-size: 0.7em;
    font-weight: 600;
    gap: 0.45em;
    padding: 0.35em 0.8em;
    white-space: nowrap;
  }

  .bot__chip-dot {
    background: var(--color-status);
    border-radius: 50%;
    color: var(--color-status);
    height: 0.55em;
    position: relative;
    width: 0.55em;
  }

  /* Breathing status pulse for live bots (user-approved preview
     2026-12-13); offline/disabled stay still. */
  .status--online .bot__chip-dot::after,
  .status--farming .bot__chip-dot::after {
    animation: bot-status-pulse 2.2s ease-out infinite;
    border: 2px solid currentColor;
    border-radius: 50%;
    content: '';
    inset: -4px;
    position: absolute;
  }

  @keyframes bot-status-pulse {
    0% {
      opacity: 0.75;
      transform: scale(0.45);
    }

    70% {
      opacity: 0;
      transform: scale(1.25);
    }

    100% {
      opacity: 0;
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .status--online .bot__chip-dot::after,
    .status--farming .bot__chip-dot::after {
      animation: none;
    }
  }
</style>

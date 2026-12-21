<template>
  <main class="main-container" :class="{ 'main-container--fullheight': !embedded, 'xrf-bans-embedded': embedded }">
    <div class="container xrf-bans-card">
      <div class="xrf-bans-card__head">
        <div>
          <h3 class="config-card__title">{{ $t('xrf-bans') }}</h3>
          <p class="config-card__desc">{{ $t('xrf-bans-hint') }}</p>
        </div>
        <div class="xrf-bans-card__actions">
          <button class="button button--small button--light" :disabled="loading" @click="refresh()">
            <FontAwesomeIcon v-if="loading" icon="spinner" spin></FontAwesomeIcon>
            <span v-else>{{ $t('xrf-bans-refresh') }}</span>
          </button>
          <button v-if="bannedIps.length" class="button button--small" @click="removeBan()">
            <FontAwesomeIcon v-if="removingAll" icon="spinner" spin></FontAwesomeIcon>
            <span v-else>{{ $t('xrf-bans-remove-all') }}</span>
          </button>
        </div>
      </div>

      <h3 v-if="loading" class="subtitle">
        <FontAwesomeIcon icon="spinner" size="lg" spin></FontAwesomeIcon>
      </h3>

      <div v-else-if="!bannedIps.length" class="xrf-bans-empty">
        <span class="xrf-bans-empty__icon">✓</span>
        <span>{{ $t('xrf-bans-empty') }}</span>
      </div>

      <div v-else class="xrf-bans">
        <div v-for="bannedIp in visibleBannedIps" :key="bannedIp" class="ban">
          <p class="ban__ip">{{ bannedIp }}</p>
          <div class="ban__buttons">
            <button v-tooltip="$t('xrf-bans-copy')" type="button" class="ban__button" :aria-label="$t('xrf-bans-copy')" @click="copyIp(bannedIp)">
              <FontAwesomeIcon icon="clipboard"></FontAwesomeIcon>
            </button>
            <button v-tooltip="$t('xrf-bans-remove')" type="button" class="ban__button" :aria-label="$t('xrf-bans-remove')" :disabled="!!removing || removingAll" @click="removeBan(bannedIp)">
              <FontAwesomeIcon v-if="removing === bannedIp" icon="spinner" spin></FontAwesomeIcon>
              <FontAwesomeIcon v-else icon="trash"></FontAwesomeIcon>
            </button>
          </div>
        </div>
        <button v-if="bannedIps.length > visibleLimit" type="button" class="button xrf-bans__more" @click="visibleLimit += 100">
          {{ $t('mass-editor-more', { n: bannedIps.length - visibleLimit }) }}
        </button>
      </div>
    </div>
  </main>
</template>

<script>
  import copy from 'copy-to-clipboard';

  export default {
    name: 'XRFBans',
    props: {
      embedded: { type: Boolean, default: false },
    },
    metaInfo() {
      if (this.embedded) return {};
      return {
        title: this.$t('xrf-bans'),
      };
    },
    data() {
      return {
        loading: false,
        removing: false,
        removingAll: false,
        bannedIps: [],
        // A long ban list rendered every pill (with tooltips) at
        // once; cap the first render, expand on demand. Remove-all
        // still acts on the full list.
        visibleLimit: 100,
      };
    },
    computed: {
      visibleBannedIps() {
        return this.bannedIps.slice(0, this.visibleLimit);
      },
    },
    created() {
      this.refresh();
    },
    methods: {
      async copyIp(ip) {
        await copy(ip);
        this.$info(this.$t('xrf-bans-copied'));
      },
      async removeBan(bannedIp = null) {
        if (this.removing || this.removingAll) return;

        // Remove-all is one click next to Refresh and cannot be
        // undone: confirm it (single-IP removal stays one click).
        if (!bannedIp) {
          // eslint-disable-next-line no-alert
          if (!window.confirm(this.$t('xrf-bans-remove-all-confirm', { n: this.bannedIps.length }))) return;
        }

        if (bannedIp) this.removing = bannedIp;
        else this.removingAll = true;

        try {
          const endpoint = (bannedIp) ? `ipc/bans/${encodeURIComponent(bannedIp)}` : 'ipc/bans';
          await this.$http.del(endpoint);

          if (bannedIp) this.$success(this.$t('xrf-bans-deleted', { ip: bannedIp }));
          else this.$success(this.$t('xrf-bans-deleted-all'));

          this.refresh();
        } catch (err) {
          this.$error(err.message);
        } finally {
          this.removing = false;
          this.removingAll = false;
        }
      },
      async refresh() {
        if (this.loading) return;
        this.loading = true;

        try {
          const bans = await this.$http.get('ipc/bans');
          this.bannedIps = Array.isArray(bans) ? bans : [];
        } catch (err) {
          this.$error(err.message);
        } finally {
          this.loading = false;
        }
      },
    },
  };
</script>

<style lang="scss">
  /* IP Bans card inside the merged Config page ("Modern cards"
     redesign 2026-12-12): same card surface/shadow as the config
     category cards, dashed empty state, pill rows for bans. */
  .xrf-bans-embedded {
    height: auto;
    min-height: 0;
    overflow: visible;
    padding-bottom: 0;
    padding-top: 0;
  }

  .xrf-bans-card {
    background: var(--cfg-card, var(--color-background-light));
    border-radius: 20px;
    box-shadow: var(--cfg-shadow, none);
    margin: 0 auto;
    max-width: min(980px, 100%);
    padding: 1.9rem 2.1rem 2.1rem;

    @media screen and (max-width: 700px) {
      padding: 1.4rem 1.15rem 1.6rem;
    }
  }

  .xrf-bans-card__head {
    align-items: flex-start;
    display: flex;
    flex-wrap: wrap;
    gap: 1rem;
    justify-content: space-between;
    margin-bottom: 1.5rem;
  }

  .xrf-bans-card__actions {
    display: flex;
    flex: none;
    gap: 0.7rem;
    margin-left: 1.5rem;

    .button {
      padding: 0.6rem 1.35rem;
      white-space: nowrap;
    }
  }

  .button--light {
    background: var(--cfg-field, var(--color-input));
    color: var(--color-text-dark);
  }

  .xrf-bans-empty {
    align-items: center;
    background: var(--cfg-field, var(--color-input));
    border: 1.5px dashed var(--color-border);
    border-radius: 14px;
    color: var(--color-text-secondary);
    display: flex;
    font-size: 0.875rem;
    gap: 0.9rem;
    padding: 1.25rem 1.4rem;
  }

  .xrf-bans-empty__icon {
    align-items: center;
    background: var(--cfg-card, var(--color-background-light));
    border-radius: 50%;
    display: flex;
    flex: none;
    font-size: 1rem;
    height: 38px;
    justify-content: center;
    width: 38px;
  }

  .xrf-bans__more {
    justify-self: center;
  }

  .xrf-bans {
    display: grid;
    gap: 0.6rem;

    .ban {
      align-items: center;
      background: var(--cfg-field, var(--color-input));
      border-radius: 999px;
      display: flex;
      justify-content: space-between;
      padding: 0.45rem 0.5rem 0.45rem 1.3rem;

      &__ip {
        font-weight: 600;
        margin: 0;
      }

      &__buttons {
        display: flex;
        gap: 0.35rem;
      }

      &__button {
        align-items: center;
        background: var(--cfg-card, var(--color-background-light));
        border: 0;
        border-radius: 50%;
        color: inherit;
        font: inherit;
        padding: 0;
        cursor: pointer;
        display: grid;
        height: 34px;
        justify-items: center;
        transition: background .2s, color .2s;
        width: 34px;

        &:hover {
          background: var(--color-text-dark);
          color: var(--color-background-light);
        }
      }
    }
  }
</style>

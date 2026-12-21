<template>
  <div class="bgr__keys">
    <span v-if="noKeys" class="bgr__no-keys">{{ $t('bgr-no-keys-detected') }}</span>

    <table v-else class="bgr__table">
      <tr>
        <th>Game</th>
        <th>Key</th>
      </tr>
      <tr v-for="[key, name] in visibleEntries" :key="key" class="key">
        <td>{{ name }}</td>
        <td>{{ key }}</td>
      </tr>
    </table>

    <button v-if="totalKeys > visibleLimit" type="button" class="button bgr__keys-more" @click="visibleLimit += 500">
      {{ $t('mass-editor-more', { n: totalKeys - visibleLimit }) }}
    </button>
  </div>
</template>

<script>
  // A bot can hold thousands of queued/used keys; rendering every
  // row at once froze the modal. Cap the first render and expand
  // on demand (confirm/copy still act on the full set).
  const MAX_VISIBLE_KEYS = 100;

  export default {
    name: 'BgrKeys',
    props: { keys: Object },
    data() {
      return { visibleLimit: MAX_VISIBLE_KEYS };
    },
    computed: {
      totalKeys() {
        return Object.keys(this.keys).length;
      },
      noKeys() {
        return this.totalKeys === 0;
      },
      visibleEntries() {
        return Object.entries(this.keys).slice(0, this.visibleLimit);
      },
    },
    watch: {
      keys() {
        this.visibleLimit = MAX_VISIBLE_KEYS;
      },
    },
  };
</script>

<style lang="scss">
  .bgr__no-keys {
    font-weight: bold;
    text-align: center;
  }

  .bgr__keys-more {
    display: block;
    margin: 0.8em auto 0;
  }

  .bgr__table {
    min-width: 100%;
    text-align: center;

    td {
      @media screen and (max-width: 335px) {
        padding: 0.35em 0.5em;
      }
    }
  }
</style>

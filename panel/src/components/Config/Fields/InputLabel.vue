<template>
  <!-- Buttons are siblings of the <label>, not children: nested
       interactive content inside a label also activates the
       labelled control (clicking "?" toggled boolean fields). -->
  <div class="form-item__label">
    <label v-if="field" :for="field">{{ label }}</label>
    <span v-else>{{ label }}</span>
    <button v-if="hasDescription" type="button" class="form-item__description-icon" :aria-label="`${label} help`" :aria-expanded="expanded ? 'true' : 'false'" @click.prevent="$parent.toggleDescription">?</button>
    <button v-if="showKey" type="button" class="form-item__description-icon form-item__key-icon" :aria-label="`${label} helper`" @click.prevent="onRoute(label)">
      <FontAwesomeIcon icon="key"></FontAwesomeIcon>
    </button>
  </div>
</template>

<script>
  export default {
    name: 'InputLabel',
    props: {
      label: String,
      field: String,
      hasDescription: Boolean,
      expanded: Boolean,
    },
    computed: {
      showKey() {
        return (this.label === 'IPCPassword' && this.$route.name === 'config')
          || (this.label === 'SteamPassword' && this.$route.name === 'bot-config');
      },
    },
    methods: {
      onRoute(label) {
        if (label === 'IPCPassword') return this.$router.push({ name: 'password-hash', params: { label } });
        if (label === 'SteamPassword') return this.$router.push({ name: 'password-encrypt', params: { label } });
      },
    },
  };
</script>

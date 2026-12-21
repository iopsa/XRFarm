<template>
  <section :id="id" class="config-card" :aria-label="name">
    <header v-if="name" class="config-card__head">
      <h3 class="config-card__title">{{ name }}</h3>
      <p v-if="description" class="config-card__desc">{{ description }}</p>
    </header>
    <div class="config-card__grid">
      <slot></slot>
    </div>
  </section>
</template>

<script>
  export default {
    name: 'ConfigCategory',
    props: {
      name: String,
      description: String,
      id: String,
    },
    computed: {
      isValid() {
        return this.$children.every(child => child.isValid);
      },
    },
  };
</script>

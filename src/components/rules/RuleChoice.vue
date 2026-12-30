<script setup lang="ts" generic="T extends Choice">

import { computed } from 'vue';
import { NasSwitch } from '@valeriogc/nas-base-app';
import { useI18n } from '@/i18n';
import type { Choice } from '@/types/transfer';

/** Rules to choose from. A disabled one shows as not chosen. */
const props = defineProps<{ choices: T[]; disabled?: boolean; testid: string }>();
defineSlots<{ default?: (props: { choice: T; selected: boolean }) => unknown }>();

const chosen = defineModel<number[]>({ required: true });

const { t } = useI18n();

const available = computed(() => props.choices.filter((choice) => !choice.disabled));
const isChosen = (choice: Choice) => !choice.disabled && chosen.value.includes(choice.key);
const all = computed({
  get: () => available.value.length > 0 && available.value.every(isChosen),
  set: (value) => {
    chosen.value = value ? props.choices.map((choice) => choice.key) : [];
  },
});

function choose(key: number, value: boolean) {
  const others = chosen.value.filter((other) => other !== key);
  chosen.value = value ? [...others, key] : others;
}

</script>

<template>
  <NasSwitch
    v-if="choices.length > 1"
    v-model="all"
    :label="t.transfer.all"
    :disabled="disabled || available.length === 0"
    :testid="`${testid}_all`"
  />
  <ul class="choice_list">
    <li v-for="choice in choices" :key="choice.key" :data-testid="`${testid}_${choice.key}`">
      <NasSwitch
        :model-value="isChosen(choice)"
        :label="choice.name"
        :disabled="disabled || choice.disabled"
        :testid="`${testid}_choice_${choice.key}`"
        @update:model-value="choose(choice.key, $event)"
      />
      <span v-if="choice.detail" class="choice_detail">{{ choice.detail }}</span>
      <slot :choice="choice" :selected="isChosen(choice)"></slot>
    </li>
  </ul>
</template>

<style scoped lang="scss">

.choice_list {
  // Holds the hidden inputs of the switches, which would stretch the dialog.
  position: relative;
  display: grid;
  gap: 10px;
  max-height: 46vh;
  margin: 0;
  padding: 0;
  overflow-y: auto;
  list-style: none;

  > li {
    display: grid;
    gap: 6px;
    padding: 12px;
    border: 1px solid var(--nas-border);
    border-radius: 8px;
    overflow-wrap: anywhere;
  }
}

.choice_detail {
  color: var(--nas-muted);
  font-size: 0.875rem;
  line-height: 1.4;
}

</style>

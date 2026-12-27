<script setup lang="ts">

import { ref } from 'vue';
import { NasIcon } from '@valeriogc/nas-base-app';
import { useI18n } from '@/i18n';

import eyeIcon from '@/assets/icons/eye.svg?url';
import eyeOffIcon from '@/assets/icons/eye-off.svg?url';

defineOptions({ inheritAttrs: false });

defineProps<{ id: string; kind: 'new' | 'current' }>();
const password = defineModel<string>({ required: true });

const { t } = useI18n();
const visible = ref(false);

</script>

<template>
  <span class="password_input">
    <input
      :id="id"
      v-bind="$attrs"
      v-model="password"
      :type="visible ? 'text' : 'password'"
      :autocomplete="`${kind}-password`"
    />
    <button
      type="button"
      class="password_toggle"
      :aria-label="visible ? t.operationModals.hidePassword : t.operationModals.showPassword"
      :title="visible ? t.operationModals.hidePassword : t.operationModals.showPassword"
      :aria-pressed="visible"
      :data-testid="`${id}-toggle`"
      @click="visible = !visible"
    >
      <NasIcon :svg="visible ? eyeOffIcon : eyeIcon" />
    </button>
  </span>
</template>

<style scoped lang="scss">

.password_input {
  position: relative;
  display: flex;

  input {
    @extend %field_control;
    padding-right: 48px;
  }
}

.password_toggle {
  --app-icon-size: 20px;
  position: absolute;
  top: 50%;
  right: 4px;
  display: grid;
  place-items: center;
  width: 36px;
  height: 36px;
  padding: 0;
  border: 0;
  border-radius: 7px;
  background: transparent;
  color: var(--nas-muted);
  cursor: pointer;
  transform: translateY(-50%);

  &:hover,
  &[aria-pressed='true'] {
    color: var(--accent, #3c8fbe);
  }

  &:focus-visible {
    outline: 2px solid var(--accent, #3c8fbe);
    outline-offset: -2px;
  }
}

</style>

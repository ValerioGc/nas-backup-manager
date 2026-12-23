<script setup lang="ts">

import { computed, ref } from 'vue';
import { NasSwitch } from '@valeriogc/nas-base-app';
import { useI18n } from '@/i18n';
import OperationModal from '@/components/rules/steps/modals/OperationModal.vue';

/** Deletion of a rule with a key of its own, which can be removed with its password. */
defineProps<{ message: string }>();

const emit = defineEmits<{
  cancel: [];
  confirm: [keyPassword: string];
}>();

const { t } = useI18n();
const removeKey = ref(false);
const password = ref('');
const canConfirm = computed(() => !removeKey.value || password.value.length > 0);

function confirm() {
  emit('confirm', removeKey.value ? password.value : '');
}

</script>

<template>
  <OperationModal
    :title="t.deleteTitle"
    :can-save="canConfirm"
    :save-label="t.deleteConfirm"
    @close="emit('cancel')"
    @save="confirm"
  >
    <p class="delete_message">{{ message }}</p>

    <NasSwitch v-model="removeKey" :label="t.deleteKey" testid="rule_delete_key" />

    <template v-if="removeKey">
      <label class="dialog_field" for="rule-delete-key-password">
        {{ t.operationModals.rulePassword }}
        <input
          id="rule-delete-key-password"
          v-model="password"
          type="password"
          autocomplete="current-password"
          required
        />
      </label>
      <p class="delete_note" role="note">{{ t.deleteKeyNote }}</p>
    </template>
  </OperationModal>
</template>

<style scoped lang="scss">

.dialog_field {
  @extend %dialog_field;
}

.delete_message {
  margin: 0;
  line-height: 1.4;
}

.delete_note {
  margin: 0;
  color: var(--nas-muted);
  font-size: 0.875rem;
  line-height: 1.4;
}

</style>

<script setup lang="ts">

import { computed, onMounted, ref } from 'vue';
import { useI18n } from '@/i18n';
import { readEncryptionReady } from '@/services/backupRules';
import ArchiveModal from '@/components/rules/steps/modals/ArchiveModal.vue';
import BatchRenameModal from '@/components/rules/steps/modals/BatchRenameModal.vue';
import EncryptModal from '@/components/rules/steps/modals/EncryptModal.vue';
import type { FileOperation, FileOperationConfigurations } from '@/types/backup';

import archiveIcon from '@/assets/icons/archive.svg?url';
import convertIcon from '@/assets/icons/convert.svg?url';
import lockIcon from '@/assets/icons/lock.svg?url';
import renameIcon from '@/assets/icons/rename.svg?url';

/**
 * `required` marks a rule that writes into its origin and needs an operation, `keepPassword` a
 * saved rule, where an empty password keeps the current one.
 */
const props = defineProps<{
  required?: boolean;
  keepPassword?: boolean;
  ruleId?: string | null;
  cloud?: boolean;
}>();
const selectedOperations = defineModel<FileOperation[]>('operations', { required: true });
const configurations = defineModel<FileOperationConfigurations>('configurations', {
  required: true,
});
const { t } = useI18n();
const activeModal = ref<FileOperation | null>(null);
const encryptionReady = ref(false);

onMounted(async () => {
  encryptionReady.value = await readEncryptionReady();
});

const selected = (operation: FileOperation) => selectedOperations.value.includes(operation);

/** Why an operation cannot be added, null when it can. A selected one stays reachable to drop it. */
const blockedBy = computed<Record<FileOperation, string | null>>(() => {
  const messages = t.value.fileOperations;
  let encrypt: string | null = null;
  if (!encryptionReady.value) {
    encrypt = messages.encryptUnavailable;
  } else if (props.required) {
    encrypt = messages.encryptInPlace;
  } else if (selected('archive')) {
    encrypt = messages.encryptWithArchive;
  }
  let archive: string | null = null;
  if (props.cloud) {
    archive = messages.archiveInCloud;
  } else if (selected('encrypt')) {
    archive = messages.archiveWithEncrypt;
  }
  return {
    batchRename: null,
    archive,
    encrypt,
  };
});

const operationCards = computed(() =>
  [
    {
      id: 'batchRename' as const,
      icon: renameIcon,
      label: t.value.fileOperations.batchRename,
      description: t.value.fileOperations.batchRenameDescription,
    },
    {
      id: 'archive' as const,
      icon: archiveIcon,
      label: t.value.fileOperations.archive,
      description: t.value.fileOperations.archiveDescription,
    },
    {
      id: 'encrypt' as const,
      icon: lockIcon,
      label: t.value.fileOperations.encrypt,
      description: t.value.fileOperations.encryptDescription,
    },
  ].map((card) => {
    const reason = selected(card.id) ? null : blockedBy.value[card.id];
    return { ...card, disabled: reason !== null, description: reason ?? card.description };
  }),
);

function cancelModal() {
  const operation = activeModal.value;
  if (operation && selectedOperations.value.includes(operation)) {
    selectedOperations.value = selectedOperations.value.filter(
      (selected) => selected !== operation,
    );
    configurations.value = { ...configurations.value, [operation]: null };
  }
  activeModal.value = null;
}

function saveOperation<K extends FileOperation>(
  operation: K,
  configuration: FileOperationConfigurations[K],
) {
  configurations.value = { ...configurations.value, [operation]: configuration };
  if (!selectedOperations.value.includes(operation)) {
    selectedOperations.value = [...selectedOperations.value, operation];
  }
  activeModal.value = null;
}

</script>

<template>
  <section class="file_operations">
    <ul class="operation_grid">
      <li v-for="operation in operationCards" :key="operation.id" class="operation_item">
        <button
          type="button"
          class="operation_card"
          :class="{ 'operation_card--selected': selected(operation.id) }"
          :aria-pressed="selected(operation.id)"
          :disabled="operation.disabled"
          :data-testid="`operation_${operation.id}`"
          aria-haspopup="dialog"
          @click="activeModal = operation.id"
        >
          <img class="operation_icon" :src="operation.icon" alt="" aria-hidden="true" />
          <span class="operation_copy">
            <span class="operation_name">{{ operation.label }}</span>
            <span class="operation_description">{{ operation.description }}</span>
          </span>
        </button>
      </li>
      <li class="operation_item">
        <button type="button" class="operation_card" disabled data-testid="operation_convert">
          <img class="operation_icon" :src="convertIcon" alt="" aria-hidden="true" />
          <span class="operation_copy">
            <span class="operation_name">{{ t.fileOperations.convert }}</span>
            <span class="operation_description">{{ t.fileOperations.convertUnavailable }}</span>
          </span>
        </button>
      </li>
    </ul>

    <p v-if="required && selectedOperations.length === 0" class="operation_note" role="alert">
      {{ t.fileOperations.requiredInPlace }}
    </p>
    <p
      v-if="cloud && !selected('encrypt')"
      class="operation_note"
      role="note"
      data-testid="cloud_readable"
    >
      {{ t.fileOperations.cloudReadable }}
    </p>
    <p class="operation_note" role="note">{{ t.fileOperations.notSaved }}</p>

    <ArchiveModal
      v-if="activeModal === 'archive'"
      :initial-value="configurations.archive"
      :keep-password="keepPassword"
      @close="cancelModal"
      @save="saveOperation('archive', $event)"
    />
    <BatchRenameModal
      v-if="activeModal === 'batchRename'"
      :initial-value="configurations.batchRename"
      @close="cancelModal"
      @save="saveOperation('batchRename', $event)"
    />
    <EncryptModal
      v-if="activeModal === 'encrypt'"
      :initial-value="configurations.encrypt"
      :rule-id="ruleId"
      @close="cancelModal"
      @save="saveOperation('encrypt', $event)"
    />
  </section>
</template>

<style scoped lang="scss">

.file_operations {
  display: grid;
  gap: 20px;
}

.operation_grid {
  display: grid;
  grid-template-columns: repeat(auto-fit, minmax(min(100%, 240px), 1fr));
  gap: 14px;
  margin: 0;
  padding: 0;
  list-style: none;
}

.operation_item {
  min-width: 0;
}

.operation_card {
  display: flex;
  align-items: flex-start;
  width: 100%;
  min-height: 104px;
  gap: 14px;
  padding: 16px;
  border: 1px solid var(--nas-border);
  border-radius: 10px;
  background: var(--nas-surface);
  color: var(--nas-foreground);
  text-align: left;
  cursor: pointer;
  transition:
    border-color 0.16s ease,
    background-color 0.16s ease;

  &:hover:not(:disabled) {
    border-color: var(--accent, #3c8fbe);
    background: var(--nas-hover);
  }

  &:disabled {
    cursor: not-allowed;
    opacity: 0.6;
  }

  &:focus-visible {
    outline: 2px solid var(--accent, #3c8fbe);
    outline-offset: 2px;
  }

  &--selected {
    border-color: var(--accent, #3c8fbe);
    background: var(--nas-hover);
  }
}

.operation_icon {
  width: 24px;
  height: 24px;
  flex: none;
  filter: var(--app-neutral-icon-filter);
  object-fit: contain;
}

.operation_copy {
  display: grid;
  gap: 6px;
}

.operation_name {
  font-weight: 600;
}

.operation_description {
  color: var(--nas-muted);
  font-size: 0.875rem;
  line-height: 1.4;
}

.operation_note {
  margin: 0;
  padding: 12px 14px;
  border-radius: 8px;
  background: var(--nas-sunken);
  color: var(--nas-muted);
  font-size: 0.875rem;
}

</style>

<script setup lang="ts">

import { computed, nextTick, ref, useTemplateRef } from 'vue';
import { useI18n } from '@/i18n';
import OperationModal from '@/components/rules/steps/modals/OperationModal.vue';
import { photoDates, renamedExample, usesPhotoDates } from '@/services/batchRename';
import type { BatchRenameConfiguration } from '@/types/backup';

const props = defineProps<{ initialValue?: BatchRenameConfiguration | null }>();

const emit = defineEmits<{
  close: [];
  save: [configuration: BatchRenameConfiguration];
}>();

const { t } = useI18n();
const filename = ref(props.initialValue?.filename ?? '');
const separator = ref<BatchRenameConfiguration['separator']>(props.initialValue?.separator ?? '-');
const prefix = ref(props.initialValue?.prefix ?? '');
const position = ref<BatchRenameConfiguration['position']>(
  props.initialValue?.position ?? 'prefix',
);

const exampleName = computed(() =>
  renamedExample({
    filename: filename.value.trim() || t.value.operationModals.exampleFileName,
    separator: separator.value,
    prefix: prefix.value,
    position: position.value,
  }),
);
const canSave = computed(() => filename.value.trim().length > 0 && prefix.value.trim().length > 0);

const textField = useTemplateRef('text');

/** Writes a date where the cursor is, and leaves the cursor after it. */
async function insert(placeholder: string) {
  const field = textField.value;
  const start = field?.selectionStart ?? prefix.value.length;
  const end = field?.selectionEnd ?? start;
  prefix.value = prefix.value.slice(0, start) + placeholder + prefix.value.slice(end);
  await nextTick();
  field?.focus();
  field?.setSelectionRange(start + placeholder.length, start + placeholder.length);
}

function save() {
  emit('save', {
    filename: filename.value.trim(),
    separator: separator.value,
    prefix: prefix.value.trim(),
    position: position.value,
  });
}

</script>

<template>
  <OperationModal
    :title="t.operationModals.renameTitle"
    :can-save="canSave"
    @close="emit('close')"
    @save="save"
  >
    <label class="dialog_field" for="rename-filename">
      {{ t.operationModals.filename }}
      <input id="rename-filename" v-model="filename" type="text" required />
    </label>

    <div class="dialog_field">
      <label for="rename-prefix">{{ t.operationModals.renameText }}</label>
      <input id="rename-prefix" ref="text" v-model="prefix" type="text" required />
      <div class="photo_dates" role="group" :aria-label="t.operationModals.photoDates">
        <button
          v-for="item in photoDates"
          :key="item.id"
          type="button"
          class="app_button app_button--small"
          :data-testid="`rename_${item.id}`"
          @click="insert(item.placeholder)"
        >
          {{ t.operationModals[item.id] }}
        </button>
      </div>
      <small v-if="usesPhotoDates(prefix)" class="photo_hint">
        {{ t.operationModals.photoDatesHint }}
      </small>
    </div>

    <label class="dialog_field" for="rename-separator">
      {{ t.operationModals.separator }}
      <select id="rename-separator" v-model="separator">
        <option value="-">-</option>
        <option value="_">_</option>
      </select>
    </label>

    <label class="dialog_field" for="rename-position">
      {{ t.operationModals.position }}
      <select id="rename-position" v-model="position">
        <option value="prefix">{{ t.operationModals.before }}</option>
        <option value="suffix">{{ t.operationModals.after }}</option>
      </select>
    </label>

    <p class="rename_preview">
      <strong>{{ t.operationModals.preview }}:</strong>
      <code>{{ exampleName }}</code>
    </p>
  </OperationModal>
</template>

<style scoped lang="scss">

.dialog_field {
  @extend %dialog_field;
}

.photo_dates {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;

  .app_button {
    font-weight: 400;
  }
}

.photo_hint {
  color: var(--nas-muted);
  font-weight: 400;
}

.rename_preview {
  display: grid;
  gap: 6px;
  margin: 0;
  padding: 12px 14px;
  border-radius: 8px;
  background: var(--nas-sunken);

  code {
    overflow-wrap: anywhere;
    color: var(--nas-muted);
  }
}

</style>

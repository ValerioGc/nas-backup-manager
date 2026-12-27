<script setup lang="ts">

import { computed, ref, watch } from 'vue';
import { useI18n } from '@/i18n';
import { NasNumberStepper, NasSwitch } from '@valeriogc/nas-base-app';
import PasswordInput from '@/components/rules/steps/modals/PasswordInput.vue';
import OperationModal from '@/components/rules/steps/modals/OperationModal.vue';
import type { ArchiveConfiguration, ArchiveScope } from '@/types/backup';

const props = withDefaults(
  defineProps<{
    initialValue?: ArchiveConfiguration | null;
    keepPassword?: boolean;
  }>(),
  { initialValue: null, keepPassword: false },
);

const emit = defineEmits<{
  close: [];
  save: [configuration: ArchiveConfiguration];
}>();

type PartUnit = 'MB' | 'GB';
const unitMb: Record<PartUnit, number> = { MB: 1, GB: 1000 };
const unitRange: Record<PartUnit, { min: number; max: number }> = {
  MB: { min: 10, max: 9999 },
  GB: { min: 1, max: 1000 },
};

const { t } = useI18n();
const archiveName = ref(props.initialValue?.archiveName ?? '');
const password = ref(props.initialValue?.password ?? '');
const confirmPassword = ref(password.value);
const encryptFileInfo = ref(props.initialValue?.encryptFileInfo ?? false);
const verifyArchive = ref(props.initialValue?.verifyArchive ?? false);
const scope = ref<ArchiveScope>(props.initialValue?.scope ?? 'folder');
const savedPart = props.initialValue?.maxPartMb ?? null;
const split = ref(savedPart !== null);
const partUnit = ref<PartUnit>(savedPart === null || savedPart % 1000 === 0 ? 'GB' : 'MB');
const partSize = ref((savedPart ?? 4000) / unitMb[partUnit.value]);

const passwordMismatch = computed(
  () => confirmPassword.value.length > 0 && password.value !== confirmPassword.value,
);
const keepsPassword = computed(
  () => props.keepPassword && password.value === '' && confirmPassword.value === '',
);
const canSave = computed(
  () =>
    (keepsPassword.value ||
      (password.value.length > 0 && password.value === confirmPassword.value)) &&
    (scope.value === 'files' || archiveName.value.trim().length > 0),
);

watch(partUnit, (unit, before) => {
  const { min, max } = unitRange[unit];
  const same = Math.round((partSize.value * unitMb[before]) / unitMb[unit]);
  partSize.value = Math.min(max, Math.max(min, same));
});

function save() {
  emit('save', {
    archiveName: archiveName.value.trim(),
    password: password.value,
    encryptFileInfo: encryptFileInfo.value,
    verifyArchive: verifyArchive.value,
    scope: scope.value,
    maxPartMb: split.value ? partSize.value * unitMb[partUnit.value] : null,
  });
}

</script>

<template>
  <OperationModal
    :title="t.operationModals.archiveTitle"
    :can-save="canSave"
    @close="emit('close')"
    @save="save"
  >
    <label class="dialog_field" for="archive-scope">
      {{ t.operationModals.archiveScope }}
      <select id="archive-scope" v-model="scope">
        <option value="folder">{{ t.operationModals.archiveFolder }}</option>
        <option value="files">{{ t.operationModals.archiveFiles }}</option>
      </select>
    </label>

    <label v-if="scope === 'folder'" class="dialog_field" for="archive-name">
      {{ t.operationModals.archiveName }}
      <input
        id="archive-name"
        v-model="archiveName"
        type="text"
        :placeholder="t.operationModals.archiveName"
        required
      />
    </label>

    <div class="dialog_field">
      <label for="operation-password">{{ t.operationModals.password }}</label>
      <PasswordInput
        id="operation-password"
        v-model="password"
        :placeholder="keepPassword ? t.operationModals.keepPassword : t.operationModals.password"
        kind="new"
        :required="!keepPassword"
      />
    </div>

    <div class="dialog_field">
      <label for="operation-password-confirmation">{{ t.operationModals.confirmPassword }}</label>
      <PasswordInput
        id="operation-password-confirmation"
        v-model="confirmPassword"
        :placeholder="t.operationModals.confirmPassword"
        kind="new"
        :aria-invalid="passwordMismatch"
        :required="!keepPassword"
      />
      <span v-if="passwordMismatch" class="app_error alert_error" role="alert">
        {{ t.operationModals.passwordMismatch }}
      </span>
    </div>

    <NasSwitch v-model="split" :label="t.operationModals.splitArchive" testid="split_archive" />
    <div v-if="split" class="dialog_field">
      <label for="archive-part-size">{{ t.operationModals.partSize }}</label>
      <span class="part_size">
        <NasNumberStepper
          id="archive-part-size"
          v-model="partSize"
          class="part_number"
          v-bind="unitRange[partUnit]"
          :increase-label="t.operationModals.increase"
          :decrease-label="t.operationModals.decrease"
          testid="archive_part_size"
        />
        <select
          v-model="partUnit"
          :aria-label="t.operationModals.partUnit"
          data-testid="archive_part_unit"
        >
          <option value="MB">MB</option>
          <option value="GB">GB</option>
        </select>
      </span>
    </div>
    <NasSwitch
      v-if="scope === 'folder'"
      v-model="encryptFileInfo"
      :label="t.operationModals.encryptFileInfo"
      testid="encrypt_file_info"
    />
    <NasSwitch
      v-model="verifyArchive"
      :label="t.operationModals.verifyArchive"
      testid="verify_archive"
    />
  </OperationModal>
</template>

<style scoped lang="scss">

.dialog_field {
  @extend %dialog_field;
}

.part_size {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;

  select {
    width: auto;
  }
}

.part_number {
  width: 140px;

  :deep(input) {
    font: inherit;
  }
}

</style>

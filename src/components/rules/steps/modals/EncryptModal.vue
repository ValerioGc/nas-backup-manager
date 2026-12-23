<script setup lang="ts">

import { computed, ref } from 'vue';
import { useI18n } from '@/i18n';
import { NasSwitch } from '@valeriogc/nas-base-app';
import OperationModal from '@/components/rules/steps/modals/OperationModal.vue';
import { changeRulePassword } from '@/services/backupRules';
import { errorMessage } from '@/services/errors';
import type { CryptConfiguration } from '@/types/backup';

const MIN_PASSWORD = 14;

/** `ruleId` names a saved rule, whose own password can be changed at once. */
const props = withDefaults(
  defineProps<{ initialValue?: CryptConfiguration | null; ruleId?: string | null }>(),
  { initialValue: null, ruleId: null },
);

const emit = defineEmits<{
  close: [];
  save: [configuration: CryptConfiguration];
}>();

const { t } = useI18n();
const savedKey = props.initialValue?.key ?? null;
const useDefault = ref(props.initialValue?.lock !== 'rule');
const password = ref('');
const confirmPassword = ref('');
const showPassword = ref(false);
const forgetKey = ref(Boolean(props.initialValue?.forget));
const forgetPassword = ref(props.initialValue?.forget ?? '');

const changing = ref(false);
const currentPassword = ref('');
const newPassword = ref('');
const confirmNewPassword = ref('');
const changeBusy = ref(false);
const changeError = ref<string | null>(null);
const changed = ref(false);

const shortOf = (value: string) => value.length > 0 && value.length < MIN_PASSWORD;
const differ = (value: string, confirmation: string) =>
  confirmation.length > 0 && value !== confirmation;

const tooShort = computed(() => shortOf(password.value));
const passwordMismatch = computed(() => differ(password.value, confirmPassword.value));
const newTooShort = computed(() => shortOf(newPassword.value));
const newMismatch = computed(() => differ(newPassword.value, confirmNewPassword.value));
const canChange = computed(
  () =>
    currentPassword.value.length > 0 &&
    newPassword.value.length >= MIN_PASSWORD &&
    newPassword.value === confirmNewPassword.value,
);
const canSave = computed(() => {
  if (useDefault.value) {
    return !forgetKey.value || forgetPassword.value.length > 0;
  }
  return (
    savedKey !== null ||
    (password.value.length >= MIN_PASSWORD && password.value === confirmPassword.value)
  );
});

async function changePassword() {
  if (!props.ruleId || !canChange.value || changeBusy.value) {
    return;
  }

  changeBusy.value = true;
  changeError.value = null;
  changed.value = false;
  try {
    await changeRulePassword(props.ruleId, currentPassword.value, newPassword.value);
    changed.value = true;
    changing.value = false;
    currentPassword.value = '';
    newPassword.value = '';
    confirmNewPassword.value = '';
  } catch (error) {
    changeError.value = errorMessage(error, t.value.operationModals.passwordNotChanged);
  } finally {
    changeBusy.value = false;
  }
}

function save() {
  if (useDefault.value) {
    const forget = savedKey !== null && forgetKey.value ? forgetPassword.value : '';
    emit('save', {
      lock: 'default',
      key: savedKey,
      password: '',
      ...(forget ? { forget } : {}),
    });
    return;
  }

  emit('save', {
    lock: 'rule',
    key: savedKey,
    password: savedKey === null ? password.value : '',
  });
}

</script>

<template>
  <OperationModal
    :title="t.operationModals.encryptTitle"
    :can-save="canSave"
    @close="emit('close')"
    @save="save"
  >
    <NasSwitch
      v-model="useDefault"
      :label="t.operationModals.useDefaultPassword"
      testid="encrypt_use_default"
    />

    <template v-if="useDefault && savedKey !== null">
      <NasSwitch
        v-model="forgetKey"
        :label="t.operationModals.removeRuleKey"
        testid="encrypt_forget_key"
      />
      <label v-if="forgetKey" class="dialog_field" for="encrypt-forget-password">
        {{ t.operationModals.rulePassword }}
        <input
          id="encrypt-forget-password"
          v-model="forgetPassword"
          type="password"
          autocomplete="current-password"
          required
        />
      </label>
      <p class="encrypt_note" role="note">{{ t.operationModals.removeRuleKeyNote }}</p>
    </template>

    <template v-else-if="!useDefault && savedKey !== null">
      <p class="encrypt_note" role="note">{{ t.operationModals.encryptKeySet }}</p>

      <fieldset v-if="changing" class="password_change">
        <legend>{{ t.operationModals.changePassword }}</legend>

        <label class="dialog_field" for="encrypt-current-password">
          {{ t.operationModals.currentPassword }}
          <input
            id="encrypt-current-password"
            v-model="currentPassword"
            type="password"
            autocomplete="current-password"
          />
        </label>

        <label class="dialog_field" for="encrypt-new-password">
          {{ t.operationModals.newPassword }}
          <input
            id="encrypt-new-password"
            v-model="newPassword"
            type="password"
            autocomplete="new-password"
            :aria-invalid="newTooShort"
          />
          <span v-if="newTooShort" class="app_error alert_error" role="alert">
            {{ t.operationModals.encryptMinimum }}
          </span>
        </label>

        <label class="dialog_field" for="encrypt-new-password-confirmation">
          {{ t.operationModals.confirmNewPassword }}
          <input
            id="encrypt-new-password-confirmation"
            v-model="confirmNewPassword"
            type="password"
            autocomplete="new-password"
            :aria-invalid="newMismatch"
          />
          <span v-if="newMismatch" class="app_error alert_error" role="alert">
            {{ t.operationModals.passwordMismatch }}
          </span>
        </label>

        <span v-if="changeError" class="app_error alert_error" role="alert">
          {{ changeError }}
        </span>

        <button
          type="button"
          class="app_button app_button--small password_action"
          :disabled="!canChange || changeBusy"
          data-testid="encrypt_apply_password"
          @click="changePassword"
        >
          {{ t.operationModals.applyPassword }}
        </button>
      </fieldset>

      <button
        v-else-if="ruleId"
        type="button"
        class="app_button app_button--small password_action"
        data-testid="encrypt_change_password"
        @click="changing = true"
      >
        {{ t.operationModals.changePassword }}
      </button>

      <p v-if="changed" class="encrypt_note" role="status">
        {{ t.operationModals.passwordChanged }}
      </p>
    </template>

    <template v-else-if="!useDefault">
      <label class="dialog_field" for="encrypt-password">
        {{ t.operationModals.password }}
        <input
          id="encrypt-password"
          v-model="password"
          :type="showPassword ? 'text' : 'password'"
          :placeholder="t.operationModals.password"
          autocomplete="new-password"
          :aria-invalid="tooShort"
          required
        />
        <span v-if="tooShort" class="app_error alert_error" role="alert">
          {{ t.operationModals.encryptMinimum }}
        </span>
      </label>

      <label class="dialog_field" for="encrypt-password-confirmation">
        {{ t.operationModals.confirmPassword }}
        <input
          id="encrypt-password-confirmation"
          v-model="confirmPassword"
          :type="showPassword ? 'text' : 'password'"
          :placeholder="t.operationModals.confirmPassword"
          autocomplete="new-password"
          :aria-invalid="passwordMismatch"
          required
        />
        <span v-if="passwordMismatch" class="app_error alert_error" role="alert">
          {{ t.operationModals.passwordMismatch }}
        </span>
      </label>

      <button
        type="button"
        class="app_button app_button--small password_action"
        data-testid="encrypt_show_password"
        @click="showPassword = !showPassword"
      >
        {{ showPassword ? t.operationModals.hidePassword : t.operationModals.showPassword }}
      </button>
    </template>

    <p class="encrypt_note" role="note">{{ t.operationModals.encryptKeyFile }}</p>
  </OperationModal>
</template>

<style scoped lang="scss">

.dialog_field {
  @extend %dialog_field;
}

.password_action {
  justify-self: start;
}

.password_change {
  @extend %option_group;
  display: grid;
  gap: 12px;
}

.encrypt_note {
  margin: 0;
  color: var(--nas-muted);
  font-size: 0.875rem;
  line-height: 1.4;
}

</style>

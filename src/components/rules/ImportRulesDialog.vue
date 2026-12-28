<script setup lang="ts">

import { computed, onMounted, reactive, ref } from 'vue';
import { describeSchedule } from '@valeriogc/nas-base-app';
import { useI18n } from '@/i18n';
import { usePowerSchedule } from '@/composables/usePowerSchedule';
import { checkBackupRules, readEncryptionReady, saveBackupRule } from '@/services/backupRules';
import { errorMessage } from '@/services/errors';
import { checkedRules, refused, withPassword } from '@/services/ruleTransfer';
import { fetchCloudDisks } from '@/services/volumes';
import type { BackupRule } from '@/types/backup';
import type { ImportCandidate } from '@/types/transfer';

import OperationModal from '@/components/rules/steps/modals/OperationModal.vue';
import PasswordInput from '@/components/rules/steps/modals/PasswordInput.vue';

/** The rules of a file with what was found about them, before they are added to the others. */
const props = defineProps<{ rules: ImportCandidate[]; existing: BackupRule[] }>();
const emit = defineEmits<{ close: []; imported: [] }>();

const MIN_KEY_PASSWORD = 14;

const { locale, t } = useI18n();
const power = usePowerSchedule();
const items = ref<ImportCandidate[]>([]);
const passwords = reactive<Record<number, string>>({});
const checking = ref(true);
const saving = ref(false);
const error = ref('');
let added = false;

onMounted(async () => {
  try {
    const rules = props.rules.flatMap((item) => (item.rule ? [item.rule] : []));
    const [checks, cloudDisks, encryptionReady] = await Promise.all([
      checkBackupRules(rules),
      fetchCloudDisks(),
      readEncryptionReady(),
      power.load(),
    ]);
    items.value = checkedRules(props.rules, {
      existing: props.existing,
      checks,
      offRanges: power.ranges.value,
      cloudDisks: cloudDisks.map((disk) => disk.id),
      encryptionReady,
    });
  } catch (cause) {
    error.value = errorMessage(cause, t.value.errors.action);
  } finally {
    checking.value = false;
  }
});

const accepted = computed(() => items.value.filter((item) => !refused(item)));

function complete(item: ImportCandidate) {
  const length = (passwords[item.key] ?? '').length;
  return item.password === null || length >= (item.password === 'encrypt' ? MIN_KEY_PASSWORD : 1);
}

const canImport = computed(
  () => !saving.value && accepted.value.length > 0 && accepted.value.every(complete),
);
const importLabel = computed(() =>
  accepted.value.length === 1
    ? t.value.transfer.confirmOne
    : t.value.transfer.confirm.replace('{count}', String(accepted.value.length)),
);

function detail({ rule }: ImportCandidate) {
  if (!rule) {
    return '';
  }
  const schedule = rule.schedule
    ? describeSchedule(rule.schedule, locale.value, t.value.scheduleSummary)
    : t.value.realTime;
  return rule.type === 'rtl' ? schedule : `${t.value.sections[rule.type]} · ${schedule}`;
}

/** The rules added leave the list, the refused ones stay with their reason. */
async function importRules() {
  saving.value = true;
  const left = items.value.filter(refused);
  for (const item of accepted.value) {
    if (!item.rule) {
      continue;
    }
    try {
      await saveBackupRule(withPassword(item.rule, passwords[item.key] ?? ''));
      added = true;
    } catch (cause) {
      const text = errorMessage(cause, t.value.errors.saveRule);
      left.push({ ...item, issues: [{ level: 'error', text }] });
    }
  }
  const failed = left.length > items.value.length - accepted.value.length;
  saving.value = false;
  if (failed) {
    items.value = left.sort((one, other) => one.key - other.key);
  } else {
    emit('imported');
  }
}

function close() {
  if (saving.value) {
    return;
  }
  if (added) {
    emit('imported');
  } else {
    emit('close');
  }
}

</script>

<template>
  <OperationModal
    :title="t.transfer.title"
    :can-save="canImport"
    :save-label="importLabel"
    @close="close"
    @save="importRules"
  >
    <output v-if="checking" class="import_note">{{ t.transfer.checking }}</output>
    <p v-else-if="error" class="app_error alert_error import_error" role="alert">{{ error }}</p>
    <template v-else>
      <p class="import_note">{{ t.transfer.note }}</p>
      <ul class="import_list">
        <li v-for="item in items" :key="item.key" :data-testid="`import_rule_${item.key}`">
          <strong>{{ item.name }}</strong>
          <span v-if="item.rule" class="import_note">{{ detail(item) }}</span>
          <ul v-if="item.issues.length" class="import_issues">
            <li
              v-for="issue in item.issues"
              :key="issue.text"
              :class="issue.level === 'error' ? 'issue_error' : 'issue_warning'"
            >
              {{ issue.level === 'error' ? t.transfer.error : t.transfer.warning }}
              {{ issue.text }}
            </li>
          </ul>
          <label
            v-if="item.password && !refused(item)"
            class="dialog_field"
            :for="`import-password-${item.key}`"
          >
            {{
              item.password === 'archive' ? t.transfer.archivePassword : t.transfer.encryptPassword
            }}
            <PasswordInput
              :id="`import-password-${item.key}`"
              v-model="passwords[item.key]"
              kind="new"
              :disabled="saving"
            />
          </label>
        </li>
      </ul>
    </template>
  </OperationModal>
</template>

<style scoped lang="scss">

.dialog_field {
  @extend %dialog_field;
}

.import_note,
.import_error {
  margin: 0;
}

.import_note {
  color: var(--nas-muted);
  font-size: 0.875rem;
  line-height: 1.4;
}

.import_list {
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

.import_issues {
  display: grid;
  gap: 4px;
  margin: 0;
  padding: 0;
  font-size: 0.875rem;
  line-height: 1.4;
  list-style: none;
}

.issue_error {
  color: var(--nas-error);
}

.issue_warning {
  color: var(--tone-warning);
}

</style>

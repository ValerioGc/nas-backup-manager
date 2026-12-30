<script setup lang="ts">

import { computed, onMounted, reactive, ref } from 'vue';
import { useI18n } from '@/i18n';
import { usePowerSchedule } from '@/composables/usePowerSchedule';
import { checkBackupRules, importBackupRules, readEncryptionReady } from '@/services/backupRules';
import { errorMessage } from '@/services/errors';
import { checkedRules, describeRule, refused, withPassword } from '@/services/ruleTransfer';
import type { BackupRule } from '@/types/backup';
import type { ImportCandidate, ImportContext } from '@/types/transfer';

import OperationModal from '@/components/rules/steps/modals/OperationModal.vue';
import RuleChoice from '@/components/rules/RuleChoice.vue';
import PasswordInput from '@/components/rules/steps/modals/PasswordInput.vue';

/** The rules of a file with what was found about them, before they are added to the others. */
const props = defineProps<{ rules: ImportCandidate[]; existing: BackupRule[] }>();
const emit = defineEmits<{ close: []; imported: [] }>();

const MIN_KEY_PASSWORD = 14;

const { t } = useI18n();
const power = usePowerSchedule();
const context = ref<ImportContext | null>(null);
const chosen = ref(props.rules.map((item) => item.key));
/** The rules added so far, and the reasons of those the NAS refused, by key. */
const added = ref<number[]>([]);
const failures = reactive<Record<number, string>>({});
const passwords = reactive<Record<number, string>>({});
const checking = ref(true);
const saving = ref(false);
const error = ref('');

onMounted(async () => {
  try {
    const rules = props.rules.flatMap((item) => (item.rule ? [item.rule] : []));
    const [checks, encryptionReady] = await Promise.all([
      checkBackupRules(rules),
      readEncryptionReady(),
      power.load(),
    ]);
    context.value = {
      existing: props.existing,
      checks,
      offRanges: power.ranges.value,
      encryptionReady,
    };
  } catch (cause) {
    error.value = errorMessage(cause, t.value.errors.action);
  } finally {
    checking.value = false;
  }
});

const items = computed(() =>
  context.value
    ? checkedRules(props.rules, context.value, chosen.value)
        .filter((item) => !added.value.includes(item.key))
        .map((item): ImportCandidate => {
          const text = failures[item.key];
          return text === undefined ? item : { ...item, issues: [{ level: 'error', text }] };
        })
    : [],
);
const choices = computed(() =>
  items.value.map((item) => ({
    key: item.key,
    name: item.name,
    detail: item.rule ? describeRule(item.rule) : '',
    disabled: refused(item),
    item,
  })),
);
const accepted = computed(() =>
  items.value.filter((item) => !refused(item) && chosen.value.includes(item.key)),
);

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

/** The rules added leave the list, the refused ones stay with their reason. */
async function importRules() {
  saving.value = true;
  const sent = accepted.value.flatMap(({ key, rule }) =>
    rule ? [{ key, rule: withPassword(rule, passwords[key] ?? '') }] : [],
  );
  let reasons: (string | null)[];
  try {
    reasons = await importBackupRules(sent.map((item) => item.rule));
  } catch (cause) {
    reasons = sent.map(() => errorMessage(cause, t.value.errors.saveRule));
  }
  sent.forEach(({ key }, index) => {
    const reason = reasons[index] ?? null;
    if (reason === null) {
      added.value.push(key);
    } else {
      failures[key] = reason;
    }
  });
  saving.value = false;
  if (reasons.every((reason) => reason === null)) {
    emit('imported');
  }
}

function close() {
  if (saving.value) {
    return;
  }
  if (added.value.length) {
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
      <RuleChoice
        v-slot="{ choice: { item }, selected }"
        v-model="chosen"
        :choices="choices"
        :disabled="saving"
        testid="import_rule"
      >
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
          v-if="item.password && selected"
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
      </RuleChoice>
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

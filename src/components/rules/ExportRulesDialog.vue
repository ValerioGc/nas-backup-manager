<script setup lang="ts">

import { computed, ref } from 'vue';
import { useI18n } from '@/i18n';
import { describeRule, saveRulesFile } from '@/services/ruleTransfer';
import type { BackupRule } from '@/types/backup';

import RuleChoice from '@/components/rules/RuleChoice.vue';
import OperationModal from '@/components/rules/steps/modals/OperationModal.vue';

const props = defineProps<{ rules: BackupRule[] }>();
const emit = defineEmits<{ close: [] }>();

const { t } = useI18n();

/** The list as it was at the opening, since the page behind goes on refreshing its own. */
const rules = [...props.rules];
const choices = computed(() =>
  rules.map((rule, key) => ({ key, name: rule.name, detail: describeRule(rule) })),
);
const chosen = ref(rules.map((_, key) => key));

const exportLabel = computed(() =>
  chosen.value.length === 1
    ? t.value.transfer.confirmExportOne
    : t.value.transfer.confirmExport.replace('{count}', String(chosen.value.length)),
);

function exportRules() {
  saveRulesFile(rules.filter((_, key) => chosen.value.includes(key)));
  emit('close');
}

</script>

<template>
  <OperationModal
    :title="t.transfer.exportTitle"
    :can-save="chosen.length > 0"
    :save-label="exportLabel"
    @close="emit('close')"
    @save="exportRules"
  >
    <p class="export_note">{{ t.transfer.exportNote }}</p>
    <RuleChoice v-model="chosen" :choices="choices" testid="export_rule" />
  </OperationModal>
</template>

<style scoped lang="scss">

.export_note {
  margin: 0;
  color: var(--nas-muted);
  font-size: 0.875rem;
  line-height: 1.4;
}

</style>

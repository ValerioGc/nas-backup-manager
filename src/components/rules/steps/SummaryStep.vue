<script setup lang="ts">

import { computed } from 'vue';
import { describeSchedule } from '@valeriogc/nas-base-app';
import { useI18n } from '@/i18n';
import { useCloudDisks } from '@/composables/useCloudDisks';
import { useVolumeNames } from '@/composables/useVolumeNames';
import { cloudTarget, takesEveryFile } from '@/services/backupRules';
import { renamedExample } from '@/services/batchRename';
import { readableFolder } from '@/services/volumes';
import type { OriginFilterRule, RuleForm, SectionCode } from '@/types/backup';

const props = defineProps<{ rule: RuleForm; section: SectionCode }>();

const { locale, t } = useI18n();
const { names } = useVolumeNames();
const { disks } = useCloudDisks();

type Row = { id: string; label: string; lines: string[] };

function folderText(path: string | null): string {
  const { disk, path: folder } = readableFolder(path ?? '', [...names.value]);
  return disk ? `${disk} · /${folder}` : `/${folder}`;
}

function cloudText(path: string | null): string {
  const { disk, folder } = cloudTarget(path);
  const name = disks.value?.find((item) => item.id === disk)?.name;
  return `${name ?? t.value.cloudDisks.missing} · /${folder}`;
}

function filterText(filter: OriginFilterRule): string {
  const texts = t.value.filter;
  const status = filter.status === 'name' ? 'fileName' : filter.status;
  const operator = filter.operator ? [texts[filter.operator]] : [];
  const day = texts[filter.value as 'today'];
  const value = filter.status === 'size' ? `${filter.value} MB` : (day ?? filter.value);
  return [
    texts[filter.action],
    ...(filter.fileType.trim() === '*' ? [] : [filter.fileType.trim()]),
    [texts[status], ...operator, filter.status === 'name' ? filter.value : value].join(' '),
  ].join(' · ');
}

const folders = computed<Row[]>(() => {
  const texts = t.value.folders;
  const { origin, destination, cloud } = props.rule.folders;
  const target: Row =
    props.section === 'cloud'
      ? { id: 'cloud', label: texts.cloud, lines: [cloudText(cloud)] }
      : {
          id: 'destination',
          label: texts.destination,
          lines: [props.rule.sameDestination ? texts.origin : folderText(destination)],
        };
  return [{ id: 'origin', label: texts.origin, lines: [folderText(origin)] }, target];
});

const schedule = computed(() =>
  props.section === 'rtl' || props.rule.realTime
    ? t.value.realTime
    : describeSchedule(props.rule.schedule, locale.value, t.value.scheduleSummary),
);

const filters = computed(() =>
  props.rule.filters.every(takesEveryFile)
    ? [t.value.summary.everyFile]
    : props.rule.filters.map(filterText),
);

const operations = computed<Row[]>(() => {
  const names = t.value.fileOperations;
  const texts = t.value.operationModals;
  const { batchRename, archive, encrypt } = props.rule.operationConfigurations;
  const rows: Row[] = [];
  if (batchRename) {
    rows.push({
      id: 'batchRename',
      label: names.batchRename,
      lines: [`${batchRename.filename} → ${renamedExample(batchRename)}`],
    });
  }
  if (archive) {
    const whole = archive.scope === 'folder';
    const size = archive.maxPartMb ?? 0;
    const shown = size % 1000 === 0 ? `${size / 1000} GB` : `${size} MB`;
    rows.push({
      id: 'archive',
      label: names.archive,
      lines: [
        whole ? texts.archiveFolder : texts.archiveFiles,
        ...(whole ? [`${texts.archiveName} · ${archive.archiveName}`] : []),
        ...(size ? [`${texts.partSize} · ${shown}`] : []),
        ...(whole && archive.encryptFileInfo ? [texts.encryptFileInfo] : []),
        ...(archive.verifyArchive ? [texts.verifyArchive] : []),
      ],
    });
  }
  if (encrypt) {
    rows.push({
      id: 'encrypt',
      label: names.encrypt,
      lines: [encrypt.lock === 'default' ? texts.useDefaultPassword : texts.rulePassword],
    });
  }
  return rows.length > 0
    ? rows
    : [
        {
          id: 'operations',
          label: t.value.stepLabels.operations,
          lines: [t.value.summary.noOperations],
        },
      ];
});

const destination = computed<Row[]>(() => {
  const texts = t.value.destinationOptions;
  const { rule } = props;
  const rows: Row[] = [];
  if (!rule.sameDestination) {
    const mode = rule.syncMode === 'mirror' ? texts.mirror : texts.copyOnly;
    rows.push({ id: 'mode', label: texts.syncTitle, lines: [mode] });
  }
  if (props.section !== 'cloud') {
    rows.push(
      {
        id: 'duplicates',
        label: texts.conflictTitle,
        lines: rule.duplicateResolution ? [texts[rule.duplicateResolution]] : [],
      },
      {
        id: 'verification',
        label: texts.finalOptions,
        lines: [rule.verifyArchivedFiles ? t.value.summary.on : t.value.summary.off],
      },
    );
  }
  return rows;
});

const rows = computed<Row[]>(() => [
  { id: 'name', label: t.value.folders.name, lines: [props.rule.name.trim()] },
  ...folders.value,
  { id: 'schedule', label: t.value.stepLabels.schedule, lines: [schedule.value] },
  { id: 'filters', label: t.value.stepLabels.filtering, lines: filters.value },
  ...operations.value,
  ...destination.value,
]);

</script>

<template>
  <dl class="rule_summary">
    <div v-for="row in rows" :key="row.id" class="summary_row" :data-testid="`summary_${row.id}`">
      <dt>{{ row.label }}</dt>
      <dd class="nas_selectable">
        <span v-for="(line, index) in row.lines" :key="index">{{ line }}</span>
      </dd>
    </div>
  </dl>
</template>

<style scoped lang="scss">

.rule_summary {
  margin: 0;
  border: 1px solid var(--nas-border);
  border-radius: 10px;
  background: var(--nas-surface);
}

.summary_row {
  display: grid;
  grid-template-columns: minmax(0, 220px) minmax(0, 1fr);
  gap: 4px 20px;
  padding: 12px 16px;

  &:not(:last-child) {
    border-bottom: 1px solid var(--nas-border);
  }

  @media (max-width: 640px) {
    grid-template-columns: minmax(0, 1fr);
  }

  dt {
    color: var(--nas-muted);
  }

  dd {
    display: grid;
    gap: 4px;
    margin: 0;
    overflow-wrap: anywhere;
  }
}

</style>

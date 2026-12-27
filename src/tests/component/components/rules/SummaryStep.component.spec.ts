import { afterEach, expect, it, vi } from 'vitest';
import { flushPromises, mount } from '@vue/test-utils';
import SummaryStep from '@/components/rules/steps/SummaryStep.vue';
import { useCloudDisks } from '@/composables/useCloudDisks';
import { everyFile } from '@/services/backupRules';
import { messages } from '@/i18n';
import type { RuleForm, SectionCode } from '@/types/backup';
import { answerCloudDisks } from '../../helpers/folders';

afterEach(() => vi.unstubAllGlobals());

const form: RuleForm = {
  name: ' Foto ',
  folders: { origin: '/Foto', destination: '/Backup/foto', cloud: null },
  sameDestination: false,
  syncMode: 'copy',
  schedule: { frequency: 'weekly', time: '03:00', weekday: 1, day: null, month: null },
  realTime: false,
  filters: [everyFile()],
  operations: [],
  operationConfigurations: { batchRename: null, archive: null, encrypt: null },
  duplicateResolution: 'copy',
  verifyArchivedFiles: true,
};

function summary(section: SectionCode, changes: Partial<RuleForm> = {}) {
  const wrapper = mount(SummaryStep, { props: { section, rule: { ...form, ...changes } } });
  return Object.fromEntries(
    wrapper
      .findAll('.summary_row')
      .map((row) => [
        row.attributes('data-testid')!.replace('summary_', ''),
        row.findAll('dd span').map((line) => line.text()),
      ]),
  );
}

it('sums up a scheduled rule without operations', () => {
  const texts = messages.it;
  expect(summary('scheduled')).toEqual({
    name: ['Foto'],
    origin: ['/Foto'],
    destination: ['/Backup/foto'],
    schedule: ['Ogni lunedì alle 03:00'],
    filters: [texts.summary.everyFile],
    operations: [texts.summary.noOperations],
    mode: [texts.destinationOptions.copyOnly],
    duplicates: [texts.destinationOptions.copy],
    verification: [texts.summary.on],
  });
});

it('writes out the filters and the operations, never a password', () => {
  const found = summary('rtl', {
    sameDestination: true,
    filters: [
      everyFile(),
      { ...everyFile(), id: 2, action: 'exclude', value: '*.tmp' },
      { id: 3, action: 'include', fileType: '.mkv', status: 'size', operator: 'less', value: '9' },
      {
        id: 4,
        action: 'include',
        fileType: '*',
        status: 'updated',
        operator: 'after',
        value: 'today',
      },
    ],
    operationConfigurations: {
      batchRename: { filename: 'a.jpg', separator: '_', prefix: '{date}', position: 'suffix' },
      archive: {
        archiveName: '',
        password: 'secret',
        encryptFileInfo: true,
        verifyArchive: false,
        scope: 'files',
        maxPartMb: 700,
      },
      encrypt: null,
    },
  });
  expect(found).toMatchObject({
    destination: ['Cartella origine'],
    schedule: ['In tempo reale'],
    filters: [
      'Includi · Nome file *',
      'Escludi · Nome file *.tmp',
      'Includi · .mkv · Dimensione minore 9 MB',
      'Includi · Aggiornato dopo di oggi',
    ],
    batchRename: ['a.jpg → a_2026-03-15.jpg'],
    archive: [messages.it.operationModals.archiveFiles, 'Dimensione massima · 700 MB'],
  });
  expect(found.mode).toBeUndefined();
  expect(JSON.stringify(found)).not.toContain('secret');
});

it('names the cloud disk and the password of an encrypted cloud rule', async () => {
  answerCloudDisks([{ id: 'c-1', name: 'Drive', connected: true }]);
  await useCloudDisks().load();
  await flushPromises();
  const found = summary('cloud', {
    folders: { origin: '/Foto', destination: null, cloud: '/c-1/Backup/Foto' },
    realTime: true,
    operationConfigurations: {
      ...form.operationConfigurations,
      encrypt: { lock: 'rule', key: null, password: 'secret' },
    },
  });
  expect(found).toMatchObject({
    cloud: ['Drive · /Backup/Foto'],
    schedule: ['In tempo reale'],
    encrypt: [messages.it.operationModals.rulePassword],
  });
  expect(found.duplicates).toBeUndefined();
});

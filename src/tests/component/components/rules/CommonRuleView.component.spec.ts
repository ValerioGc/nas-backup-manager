import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { flushPromises, mount } from '@vue/test-utils';
import App from '@/App.vue';
import CommonRuleView from '@/components/rules/CommonRuleView.vue';
import arrowLeft from '@/assets/icons/arrow-left.svg?url';
import arrowRight from '@/assets/icons/arrow-right.svg?url';
import { everyFile } from '@/services/backupRules';
import { messages, setLocale } from '@/i18n';
import { requestPowerSchedule } from '@/services/nasShell';
import type { BackupRule, SectionCode } from '@/types/backup';
import { answerCloudDisks, answerPickers, chooseFolders } from '../../helpers/folders';
import { answerPowerSchedule, chooseSchedule } from '../../helpers/schedule';

const saved: BackupRule[] = [];
vi.mock('@/services/backupRules', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/services/backupRules')>()),
  fetchBackupRules: vi.fn(async () =>
    saved.map((rule) => ({
      ...rule,
      lastRun: null,
      nextRunAt: null,
      running: false,
      missingPassword: false,
      missingFolders: [],
    })),
  ),
  saveBackupRule: vi.fn(async (rule: BackupRule) => {
    saved.push(rule);
    return rule;
  }),
  readEncryptionReady: vi.fn(async () => true),
}));

vi.mock('@/services/nasShell', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/services/nasShell')>()),
  pickNasFolder: vi.fn(),
  openNasApp: vi.fn(),
  requestPowerSchedule: vi.fn(),
}));

beforeEach(() => {
  vi.clearAllMocks();
  saved.length = 0;
  answerPickers();
  answerPowerSchedule();
});
afterEach(() => {
  setLocale('it');
  vi.unstubAllGlobals();
});

it.each<[SectionCode, string, number]>([
  ['scheduled', messages.en.stepLabels.folders, 6],
  ['cloud', messages.en.stepLabels.folders, 6],
  ['rtl', messages.en.stepLabels.folders, 5],
])('shows the first step for the %s section', (section, firstStep, steps) => {
  setLocale('en');
  const wrapper = mount(CommonRuleView, { props: { section } });

  expect(wrapper.get('h2').text()).toBe(messages.en.modalTitles[section]);
  expect(wrapper.get('h3').text()).toBe(firstStep);
  expect(wrapper.get('progress').attributes('aria-valuetext')).toBe(`1 / ${steps}`);
  expect(wrapper.get('footer button:first-child img').attributes('src')).toBe(arrowLeft);
  expect(wrapper.get('footer button:last-child img').attributes('src')).toBe(arrowRight);
});

it('keeps filters across steps and saves them with the selected section', async () => {
  setLocale('en');
  const wrapper = mount(CommonRuleView, { props: { section: 'scheduled' } });
  const footerButton = (label: string) =>
    wrapper.findAll('footer button').find((button) => button.text() === label)!;

  await chooseFolders(wrapper);
  await footerButton('Next').trigger('click');
  await chooseSchedule(wrapper);
  await footerButton('Next').trigger('click');
  await wrapper.findAll('section button').at(-1)!.trigger('click');
  await footerButton('Next').trigger('click');
  await footerButton('Back').trigger('click');
  expect(wrapper.findAll('tbody tr')).toHaveLength(2);
  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  expect(wrapper.get('h3').text()).toBe(messages.en.stepLabels.destination);
  await footerButton('Next').trigger('click');
  await footerButton('Save').trigger('click');

  expect(wrapper.emitted('save')?.[0]?.[0]).toMatchObject({
    type: 'scheduled',
    id: expect.any(String),
    folders: { origin: '/Folder 1', destination: '/Folder 2', cloud: null },
    schedule: { frequency: 'daily', time: '02:00', weekday: null, day: null, month: null },
    name: 'Rule',
    filters: [
      everyFile(),
      {
        id: 2,
        action: 'include',
        fileType: '*',
        status: 'updated',
        operator: 'before',
        value: 'today',
      },
    ],
    createdAt: expect.any(String),
  });
});

/** Fills the first step of a cloud rule and gives the button of the footer with a label. */
async function startCloudRule() {
  setLocale('en');
  answerCloudDisks([{ id: 'c-1', name: 'Drive', connected: true }]);
  const wrapper = mount(CommonRuleView, { props: { section: 'cloud' } });
  await flushPromises();
  const footerButton = (label: string) =>
    wrapper.findAll('footer button').find((button) => button.text() === label)!;
  await wrapper.get('[data-testid="rule_name"]').setValue('Rule');
  await wrapper.get('.folder_card button').trigger('click');
  await flushPromises();
  return { wrapper, footerButton };
}

it('saves a cloud rule that follows the changes, encrypted from the start', async () => {
  const { wrapper, footerButton } = await startCloudRule();
  expect(footerButton('Next').attributes('disabled')).toBeDefined();
  await wrapper.get('[data-testid="cloud_folder"]').setValue('Backup');
  await footerButton('Next').trigger('click');
  await flushPromises();

  expect(footerButton('Next').attributes('disabled')).toBeDefined();
  await wrapper.get('[data-testid="cloud_real_time"]').setValue(true);
  expect(wrapper.find('[data-testid="schedule_time"]').exists()).toBe(false);
  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  await flushPromises();
  expect(wrapper.get('[data-testid="operation_encrypt"]').attributes('aria-pressed')).toBe('true');
  expect(wrapper.get('[data-testid="operation_archive"]').attributes('disabled')).toBeDefined();
  expect(wrapper.find('[data-testid="cloud_readable"]').exists()).toBe(false);
  await footerButton('Next').trigger('click');
  expect(wrapper.text()).toContain(messages.en.destinationOptions.mirrorCloudHint);
  expect(wrapper.find('select').exists()).toBe(false);
  await footerButton('Next').trigger('click');
  await footerButton('Save').trigger('click');

  expect(wrapper.emitted('save')?.[0]?.[0]).toMatchObject({
    type: 'cloud',
    folders: { origin: '/Folder 1', destination: null, cloud: '/c-1/Backup' },
    schedule: null,
    operations: ['encrypt'],
    operationConfigurations: { encrypt: { lock: 'default', key: null } },
    duplicateResolution: null,
  });
});

it('saves a cloud rule with a schedule and says what leaving out the encryption means', async () => {
  const { wrapper, footerButton } = await startCloudRule();
  await wrapper.get('[data-testid="cloud_folder"]').setValue('Backup');
  await footerButton('Next').trigger('click');
  await chooseSchedule(wrapper);
  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  await flushPromises();
  await wrapper.get('[data-testid="operation_encrypt"]').trigger('click');
  await wrapper
    .findAll('form button')
    .find((button) => button.text() === messages.en.cancel)!
    .trigger('click');
  expect(wrapper.get('[data-testid="cloud_readable"]').text()).toBe(
    messages.en.fileOperations.cloudReadable,
  );
  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  await footerButton('Save').trigger('click');

  expect(wrapper.emitted('save')?.[0]?.[0]).toMatchObject({
    schedule: { frequency: 'daily', time: '02:00' },
    operations: [],
    operationConfigurations: { encrypt: null },
  });
});

it('does not take the encryption of a new cloud rule for a change', async () => {
  setLocale('en');
  answerCloudDisks([]);
  const wrapper = mount(CommonRuleView, { props: { section: 'cloud' } });
  await flushPromises();
  expect(wrapper.emitted('dirty-change')?.at(-1)).toEqual([false]);
});

it('goes past the folders only once they are chosen and saves them with the rule', async () => {
  vi.stubGlobal('crypto', { getRandomValues: crypto.getRandomValues.bind(crypto) });
  setLocale('en');
  const wrapper = mount(CommonRuleView, { props: { section: 'scheduled' } });
  const footerButton = (label: string) =>
    wrapper.findAll('footer button').find((button) => button.text() === label)!;

  expect(footerButton('Next').attributes('disabled')).toBeDefined();
  await footerButton('Next').trigger('click');
  expect(wrapper.get('h3').text()).toBe(messages.en.stepLabels.folders);

  await chooseFolders(wrapper);
  expect(wrapper.findAll('.folder_path').map((path) => path.text())).toEqual([
    '/Folder 1',
    '/Folder 2',
  ]);
  expect(wrapper.emitted('dirty-change')?.at(-1)).toEqual([true]);
  await footerButton('Next').trigger('click');
  await chooseSchedule(wrapper);
  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  await footerButton('Save').trigger('click');

  expect(wrapper.emitted('save')?.[0]?.[0]).toMatchObject({
    type: 'scheduled',
    id: expect.stringMatching(/^[\da-f]{8}-[\da-f]{4}-4[\da-f]{3}-[89ab][\da-f]{3}-[\da-f]{12}$/),
    folders: { origin: '/Folder 1', destination: '/Folder 2', cloud: null },
  });
});

it('keeps destination choices while navigating and marks them dirty', async () => {
  setLocale('en');
  const wrapper = mount(CommonRuleView, { props: { section: 'scheduled' } });
  const footerButton = (label: string) =>
    wrapper.findAll('footer button').find((button) => button.text() === label)!;

  await chooseFolders(wrapper);
  await footerButton('Next').trigger('click');
  await chooseSchedule(wrapper);
  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  await wrapper.get('select').setValue('copy');
  await wrapper.get('input[type="checkbox"]').setValue(true);

  expect(wrapper.emitted('dirty-change')?.some(([isDirty]) => isDirty === true)).toBe(true);

  await footerButton('Back').trigger('click');
  await footerButton('Next').trigger('click');
  expect(wrapper.get('select').element.value).toBe('copy');
  expect((wrapper.get('input[type="checkbox"]').element as HTMLInputElement).checked).toBe(true);
});

it('keeps selected file operations while navigating', async () => {
  setLocale('en');
  const wrapper = mount(CommonRuleView, { props: { section: 'scheduled' } });
  const footerButton = (label: string) =>
    wrapper.findAll('footer button').find((button) => button.text() === label)!;

  await chooseFolders(wrapper);
  await footerButton('Next').trigger('click');
  await chooseSchedule(wrapper);
  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  const renameOperation = wrapper.findAll('.operation_card')[0];
  await renameOperation.trigger('click');
  await wrapper.get('#rename-filename').setValue('report.txt');
  await wrapper.get('#rename-prefix').setValue('2026');
  await wrapper.get('form').trigger('submit');

  expect(renameOperation.attributes('aria-pressed')).toBe('true');
  expect(wrapper.emitted('dirty-change')?.some(([isDirty]) => isDirty === true)).toBe(true);

  await footerButton('Next').trigger('click');
  await footerButton('Back').trigger('click');
  expect(wrapper.findAll('.operation_card')[0].attributes('aria-pressed')).toBe('true');
});

it('submits modal options with the rule only at the final step', async () => {
  setLocale('en');
  const wrapper = mount(CommonRuleView, { props: { section: 'scheduled' } });
  const footerButton = (label: string) =>
    wrapper.findAll('footer button').find((button) => button.text() === label)!;

  await chooseFolders(wrapper);
  await footerButton('Next').trigger('click');
  await chooseSchedule(wrapper);
  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  await wrapper.findAll('.operation_card')[1]!.trigger('click');
  await wrapper.get('#archive-name').setValue('daily');
  await wrapper.get('#operation-password').setValue('secret');
  await wrapper.get('#operation-password-confirmation').setValue('secret');
  await wrapper.get('[data-testid="verify_archive"]').setValue(true);
  await wrapper.get('form').trigger('submit');

  expect(wrapper.emitted('save')).toBeUndefined();
  await footerButton('Next').trigger('click');
  expect(wrapper.emitted('save')).toBeUndefined();
  await footerButton('Next').trigger('click');
  expect(wrapper.get('h3').text()).toBe(messages.en.stepLabels.summary);
  const summary = (id: string) =>
    wrapper.findAll(`[data-testid="summary_${id}"] dd span`).map((line) => line.text());
  expect(summary('name')).toEqual(['Rule']);
  expect(summary('origin')).toEqual(['/Folder 1']);
  expect(summary('destination')).toEqual(['/Folder 2']);
  expect(summary('schedule')).toEqual(['Every day at 02:00']);
  expect(summary('filters')).toEqual([messages.en.summary.everyFile]);
  expect(summary('archive')).toEqual([
    messages.en.operationModals.archiveFolder,
    'Archive name · daily',
    messages.en.operationModals.verifyArchive,
  ]);
  expect(summary('mode')).toEqual([messages.en.destinationOptions.mirror]);
  expect(wrapper.text()).not.toContain('secret');
  await footerButton('Save').trigger('click');

  expect(wrapper.emitted('save')?.[0]?.[0]).toMatchObject({
    type: 'scheduled',
    operations: ['archive'],
    operationConfigurations: {
      archive: {
        archiveName: 'daily',
        password: 'secret',
        verifyArchive: true,
      },
    },
  });
});

it('saves the rule under the section where it was created', async () => {
  setLocale('en');
  const wrapper = mount(App);
  await flushPromises();
  const realTimeSection = wrapper
    .findAll('nav button')
    .find((button) => button.text() === messages.en.sections.rtl)!;

  await realTimeSection.trigger('click');
  await wrapper
    .findAll('button')
    .find((button) => button.text() === messages.en.add)!
    .trigger('click');

  const footerButton = (label: string) =>
    wrapper.findAll('footer button').find((button) => button.text() === label)!;
  await chooseFolders(wrapper);
  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  await footerButton('Save').trigger('click');

  await flushPromises();
  expect(saved.at(-1)).toMatchObject({ type: 'rtl' });
  expect(wrapper.get('h1').text()).toBe(messages.en.sections.rtl);
  expect(wrapper.findAll('tbody tr td').map((cell) => cell.text())[0]).toBe('Rule');
});

it('goes past the schedule only at a time the NAS is on', async () => {
  setLocale('en');
  answerPowerSchedule({
    enabled: true,
    rules: [
      { day: 'everyday', time: '23:00', action: 'shutdown' },
      { day: 'everyday', time: '07:00', action: 'start' },
    ],
  });
  const wrapper = mount(CommonRuleView, { props: { section: 'scheduled' } });
  const footerButton = (label: string) =>
    wrapper.findAll('footer button').find((button) => button.text() === label)!;

  await chooseFolders(wrapper);
  await footerButton('Next').trigger('click');
  await flushPromises();
  expect(wrapper.get('h3').text()).toBe(messages.en.stepLabels.schedule);
  expect(footerButton('Next').attributes('disabled')).toBeDefined();

  await chooseSchedule(wrapper, '23:30');
  expect(wrapper.find('[data-testid="schedule_off"]').exists()).toBe(true);
  expect(footerButton('Next').attributes('disabled')).toBeDefined();
  await footerButton('Next').trigger('click');
  expect(wrapper.get('h3').text()).toBe(messages.en.stepLabels.schedule);

  await chooseSchedule(wrapper, '12:00');
  expect(footerButton('Next').attributes('disabled')).toBeUndefined();
  await footerButton('Next').trigger('click');
  expect(wrapper.get('h3').text()).toBe(messages.en.stepLabels.filtering);
});

it('saves a real-time rule without a schedule, with its destination options', async () => {
  setLocale('en');
  const wrapper = mount(CommonRuleView, { props: { section: 'rtl' } });
  const footerButton = (label: string) =>
    wrapper.findAll('footer button').find((button) => button.text() === label)!;

  await chooseFolders(wrapper);
  await footerButton('Next').trigger('click');
  expect(wrapper.get('h3').text()).toBe(messages.en.stepLabels.filtering);
  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  await wrapper.get('select').setValue('ignore');
  await wrapper.get('input[type="checkbox"]').setValue(true);
  await footerButton('Next').trigger('click');
  await footerButton('Save').trigger('click');

  expect(requestPowerSchedule).not.toHaveBeenCalled();
  expect(wrapper.emitted('save')?.[0]?.[0]).toMatchObject({
    type: 'rtl',
    schedule: null,
    duplicateResolution: 'ignore',
    verifyArchivedFiles: true,
  });
});

const savedRule = (changes: Partial<BackupRule>): BackupRule => ({
  id: 'kept',
  type: 'rtl',
  name: 'Photos',
  enabled: false,
  createdAt: '2026-01-01T00:00:00.000Z',
  folders: { origin: '/Photos', destination: '/Backup/photos', cloud: null },
  sameDestination: false,
  syncMode: 'copy',
  schedule: null,
  filters: [],
  operations: [],
  operationConfigurations: { batchRename: null, archive: null, encrypt: null },
  duplicateResolution: 'ignore',
  verifyArchivedFiles: true,
  ...changes,
});

it('edits a saved rule with its choices filled in and its id kept', async () => {
  setLocale('en');
  const initial = savedRule({
    operations: ['archive'],
    operationConfigurations: {
      batchRename: null,
      archive: {
        archiveName: 'daily',
        password: '',
        encryptFileInfo: true,
        verifyArchive: false,
        scope: 'folder',
        maxPartMb: null,
      },
      encrypt: null,
    },
  });
  const wrapper = mount(CommonRuleView, { props: { section: 'rtl', initial } });
  const footerButton = (label: string) =>
    wrapper.findAll('footer button').find((button) => button.text() === label)!;

  expect(wrapper.get('h2').text()).toBe(messages.en.editRule);
  expect(wrapper.emitted('dirty-change')?.at(-1)).toEqual([false]);
  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  await wrapper.findAll('.operation_card')[1]!.trigger('click');
  expect(wrapper.get('#operation-password').attributes('placeholder')).toBe(
    messages.en.operationModals.keepPassword,
  );
  await wrapper.get('form').trigger('submit');
  await footerButton('Next').trigger('click');
  expect(wrapper.get('[data-testid="sync_copy"]').element).toHaveProperty('checked', true);
  await footerButton('Save').trigger('click');

  expect(wrapper.emitted('save')?.[0]?.[0]).toMatchObject({
    id: 'kept',
    enabled: false,
    createdAt: '2026-01-01T00:00:00.000Z',
    operations: ['archive'],
    operationConfigurations: { encrypt: null, archive: { password: '' } },
    syncMode: 'copy',
  });
});

it('keeps the key of a saved encrypting rule without asking for its password again', async () => {
  setLocale('en');
  const initial = savedRule({
    operations: ['encrypt'],
    operationConfigurations: {
      batchRename: null,
      archive: null,
      encrypt: { lock: 'rule', key: 'bkept-1', password: '' },
    },
  });
  const wrapper = mount(CommonRuleView, { props: { section: 'rtl', initial } });
  const footerButton = (label: string) =>
    wrapper.findAll('footer button').find((button) => button.text() === label)!;

  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  await flushPromises();
  expect(wrapper.get('[data-testid="operation_archive"]').attributes('disabled')).toBeDefined();
  await wrapper.get('[data-testid="operation_encrypt"]').trigger('click');
  expect(wrapper.text()).toContain(messages.en.operationModals.encryptKeySet);
  expect(wrapper.find('#encrypt-password').exists()).toBe(false);
  await wrapper.get('form').trigger('submit');
  await footerButton('Next').trigger('click');
  await footerButton('Save').trigger('click');

  expect(wrapper.emitted('save')?.[0]?.[0]).toMatchObject({
    operations: ['encrypt'],
    operationConfigurations: { encrypt: { lock: 'rule', key: 'bkept-1', password: '' } },
  });
});

it('writes into the watched folder only with an operation, and never mirrors it', async () => {
  setLocale('en');
  const wrapper = mount(CommonRuleView, { props: { section: 'rtl' } });
  const footerButton = (label: string) =>
    wrapper.findAll('footer button').find((button) => button.text() === label)!;

  await wrapper.get('[data-testid="same_destination"]').setValue(true);
  await chooseFolders(wrapper);
  expect(wrapper.findAll('.folder_card')).toHaveLength(1);
  await footerButton('Next').trigger('click');
  await footerButton('Next').trigger('click');
  expect(wrapper.get('h3').text()).toBe(messages.en.stepLabels.operations);
  expect(footerButton('Next').attributes('disabled')).toBeDefined();
  await wrapper.findAll('.operation_card')[0]!.trigger('click');
  await wrapper.get('#rename-filename').setValue('report.txt');
  await wrapper.get('#rename-prefix').setValue('bak');
  await wrapper.get('form').trigger('submit');
  await footerButton('Next').trigger('click');
  expect(wrapper.find('[data-testid="sync_mirror"]').exists()).toBe(false);
  await footerButton('Next').trigger('click');
  await footerButton('Save').trigger('click');

  expect(wrapper.emitted('save')?.[0]?.[0]).toMatchObject({
    sameDestination: true,
    syncMode: 'copy',
    folders: { origin: '/Folder 1', destination: null },
    operations: ['batchRename'],
  });
});

it('goes past the filters only when they are complete', async () => {
  setLocale('en');
  const wrapper = mount(CommonRuleView, { props: { section: 'rtl' } });
  const footerButton = (label: string) =>
    wrapper.findAll('footer button').find((button) => button.text() === label)!;
  expect(footerButton('Next').attributes('disabled')).toBeDefined();
  await chooseFolders(wrapper);
  await footerButton('Next').trigger('click');
  await wrapper.get('.filter_add').trigger('click');
  await wrapper.get('[aria-label="File type, filter 1"]').setValue('pdf');
  expect(footerButton('Next').attributes('disabled')).toBeDefined();
  await wrapper.get('[aria-label="File type, filter 1"]').setValue('.pdf');
  expect(footerButton('Next').attributes('disabled')).toBeUndefined();
});

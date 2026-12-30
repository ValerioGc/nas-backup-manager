import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import App from '@/App.vue';
import cloudIcon from '@/assets/icons/cloud.svg?url';
import realtimeIcon from '@/assets/icons/realtime.svg?url';
import scheduledIcon from '@/assets/icons/scheduled.svg?url';
import { messages, setLocale } from '@/i18n';
import {
  deleteBackupRule,
  fetchBackupRules,
  runBackupRule,
  saveBackupRule,
  stopBackupRule,
  switchBackupRule,
} from '@/services/backupRules';
import { openNasApp } from '@/services/nasShell';
import type { ListedRule, SectionCode } from '@/types/backup';
import { answerCloudDisks, answerPickers, chooseFolders } from '@/tests/component/helpers/folders';
import { stubDialog } from '@/tests/component/helpers/dialog';
import { backupRule } from '@/tests/component/helpers/rules';
import { exportedRules } from '@/services/ruleTransfer';
import { answerPowerSchedule, chooseSchedule } from '@/tests/component/helpers/schedule';

const icons: Record<SectionCode, string> = {
  scheduled: scheduledIcon,
  cloud: cloudIcon,
  rtl: realtimeIcon,
};

vi.mock('@/services/backupRules', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/services/backupRules')>()),
  fetchBackupRules: vi.fn().mockResolvedValue([]),
  saveBackupRule: vi.fn(async (rule: object) => rule),
  switchBackupRule: vi.fn().mockResolvedValue(undefined),
  runBackupRule: vi.fn().mockResolvedValue(undefined),
  stopBackupRule: vi.fn().mockResolvedValue(undefined),
  deleteBackupRule: vi.fn().mockResolvedValue(undefined),
}));

vi.mock('@/services/nasShell', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/services/nasShell')>()),
  pickNasFolder: vi.fn(),
  openNasApp: vi.fn(),
  requestPowerSchedule: vi.fn(),
}));

let wrapper: VueWrapper | undefined;
beforeEach(() => {
  vi.clearAllMocks();
  answerPickers();
  answerPowerSchedule();
  setLocale('en');
});
afterEach(() => {
  wrapper?.unmount();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  setLocale('it');
});

it('renders the backup sections with an empty list', async () => {
  wrapper = mount(App);
  await flushPromises();
  const sections = wrapper.findAll('nav button').map((item) => item.text());
  expect(sections).toEqual([
    messages.en.sections.scheduled,
    messages.en.sections.rtl,
    messages.en.sections.cloud,
  ]);
  expect(wrapper.get('h1').text()).toBe(messages.en.sections.scheduled);
  expect(wrapper.find('.empty_state h2').text()).toBe(messages.en.emptySections.scheduled);
  expect(wrapper.find('.empty_state p').exists()).toBe(false);
  expect(wrapper.findAll('th')).toHaveLength(0);
  expect(wrapper.find('dialog').exists()).toBe(false);
});

it.each<SectionCode>(['scheduled', 'cloud', 'rtl'])(
  'shows the empty state for the %s section',
  async (section) => {
    wrapper = mount(App);
    await flushPromises();
    await wrapper
      .findAll('nav button')
      .find((item) => item.text() === messages.en.sections[section])!
      .trigger('click');

    expect(wrapper.find('.empty_state h2').text()).toBe(messages.en.emptySections[section]);
    expect(wrapper.get('.empty_icon').attributes('src')).toBe(icons[section]);
  },
);

it('shows a styled backend error and retries loading rules', async () => {
  vi.mocked(fetchBackupRules).mockRejectedValueOnce(new Error('Application backend unavailable'));
  wrapper = mount(App);
  await flushPromises();

  expect(wrapper.get('.error_state').attributes('role')).toBe('alert');
  expect(wrapper.get('.error_state h2').text()).toBe(messages.en.errors.loadTitle);
  expect(wrapper.get('.error_message').text()).toBe('Application backend unavailable');

  await wrapper.get('.retry_button').trigger('click');
  await flushPromises();
  expect(wrapper.find('.error_state').exists()).toBe(false);
  expect(wrapper.find('.empty_state').exists()).toBe(true);
});

it('changes sections without confirmation when the rule has not been edited', async () => {
  wrapper = mount(App);
  await flushPromises();
  await wrapper.get('.add_button').trigger('click');

  await wrapper
    .findAll('nav button')
    .find((item) => item.text() === messages.en.sections.cloud)!
    .trigger('click');

  expect(wrapper.find('.nas_confirm_dialog').exists()).toBe(false);
  expect(wrapper.find('.rule').exists()).toBe(false);
  expect(wrapper.get('h1').text()).toBe(messages.en.sections.cloud);
});

it('confirms discarding edits before changing sections from the sidebar', async () => {
  wrapper = mount(App);
  await flushPromises();
  await wrapper.get('.add_button').trigger('click');
  await chooseFolders(wrapper);
  await wrapper.get('footer button:nth-child(2)').trigger('click');
  await chooseSchedule(wrapper);
  await wrapper.get('footer button:nth-child(2)').trigger('click');
  await wrapper.get('.filter_add').trigger('click');

  const cloudButton = wrapper
    .findAll('nav button')
    .find((item) => item.text() === messages.en.sections.cloud)!;
  await cloudButton.trigger('click');

  expect(wrapper.get('.nas_confirm_dialog').attributes('open')).toBeDefined();
  expect(wrapper.get('.nas_confirm_dialog h2').text()).toBe(messages.en.confirmDiscardTitle);
  await wrapper.get('.nas_confirm_dialog button').trigger('click');
  expect(wrapper.find('.nas_confirm_dialog').exists()).toBe(false);
  expect(wrapper.find('.rule').exists()).toBe(true);
  expect(wrapper.get('.rule h2').text()).toBe(messages.en.modalTitles.scheduled);

  await cloudButton.trigger('click');
  await wrapper.get('.nas_confirm_dialog button.app_button--primary').trigger('click');
  expect(wrapper.find('.nas_confirm_dialog').exists()).toBe(false);
  expect(wrapper.find('.rule').exists()).toBe(false);
  expect(wrapper.get('h1').text()).toBe(messages.en.sections.cloud);
});

it('confirms discarding edits when closing the rule wizard with its close button', async () => {
  wrapper = mount(App);
  await flushPromises();
  await wrapper.get('.add_button').trigger('click');
  await chooseFolders(wrapper);
  await wrapper.get('footer button:nth-child(2)').trigger('click');
  await chooseSchedule(wrapper);
  await wrapper.get('footer button:nth-child(2)').trigger('click');
  await wrapper.get('.filter_add').trigger('click');
  await wrapper.get('.close_button').trigger('click');

  expect(wrapper.get('.nas_confirm_dialog').attributes('open')).toBeDefined();
  await wrapper.get('.nas_confirm_dialog button.app_button--primary').trigger('click');
  expect(wrapper.find('.nas_confirm_dialog').exists()).toBe(false);
  expect(wrapper.find('.rule').exists()).toBe(false);
  expect(wrapper.get('h1').text()).toBe(messages.en.sections.scheduled);
});

it.each<SectionCode>(['scheduled', 'rtl'])(
  'opens and closes the %s configuration',
  async (section) => {
    wrapper = mount(App);
    await flushPromises();
    const navItem = wrapper
      .findAll('nav button')
      .find((item) => item.text() === messages.en.sections[section])!;
    await navItem.trigger('click');
    expect(navItem.attributes('aria-pressed')).toBe('true');
    expect(wrapper.get('h1').text()).toBe(messages.en.sections[section]);
    const add = wrapper.findAll('button').find((item) => item.text() === messages.en.add)!;
    await add.trigger('click');
    await vi.dynamicImportSettled();
    await flushPromises();
    expect(wrapper.get('.rule h2').text()).toBe(messages.en.modalTitles[section]);
    await wrapper.get(`[aria-label="${messages.en.close}"]`).trigger('click');
    expect(wrapper.find('.nas_confirm_dialog').exists()).toBe(false);
    expect(wrapper.find('.rule').exists()).toBe(false);
  },
);

const section = (name: SectionCode) =>
  wrapper!.findAll('nav button').find((item) => item.text() === messages.en.sections[name])!;

it('points the Cloud page to the cloud disks of the disk manager', async () => {
  wrapper = mount(App);
  await flushPromises();
  answerCloudDisks([]);
  await section('cloud').trigger('click');
  await flushPromises();
  expect(wrapper.get('[data-testid="cloud_disk_notice"]').text()).toContain(
    messages.en.cloudDisks.noneTitle,
  );
  expect(wrapper.find('[data-testid="rule_add"]').exists()).toBe(false);
  await wrapper.get('[data-testid="cloud_disks_open"]').trigger('click');
  expect(openNasApp).toHaveBeenCalledWith('nas-disk-manager', '?kind=cloud');

  await section('scheduled').trigger('click');
  expect(wrapper.find('[data-testid="cloud_disk_notice"]').exists()).toBe(false);
  expect(wrapper.find('[data-testid="rule_add"]').exists()).toBe(true);
});

it('adds and runs cloud rules once there is a cloud disk', async () => {
  answerCloudDisks([{ id: 'c-1', name: 'Drive', connected: true }]);
  vi.mocked(fetchBackupRules).mockResolvedValue([
    listed({
      type: 'cloud',
      schedule: null,
      folders: { origin: '/Photos', destination: null, cloud: '/c-1/Backup' },
    }),
  ]);
  wrapper = mount(App);
  await flushPromises();
  await wrapper
    .findAll('nav button')
    .find((item) => item.text() === messages.en.sections.cloud)!
    .trigger('click');
  await flushPromises();

  expect(wrapper.find('[data-testid="cloud_disk_notice"]').exists()).toBe(false);
  const cells = wrapper.findAll('tbody td').map((cell) => cell.text());
  expect([cells[1], cells[4]]).toEqual([messages.en.realTime, messages.en.realTime]);
  await wrapper.get('[data-testid="rule_run_photos"]').trigger('click');
  expect(runBackupRule).toHaveBeenCalledWith('photos');
  await wrapper.get('[data-testid="rule_add"]').trigger('click');
  expect(wrapper.get('.rule h2').text()).toBe(messages.en.modalTitles.cloud);
});

function listed(changes: Partial<ListedRule> = {}): ListedRule {
  return {
    id: 'photos',
    type: 'scheduled',
    name: 'Photos',
    enabled: true,
    createdAt: '2026-10-07T20:00:00.000Z',
    folders: { origin: '/Photos', destination: '/Backup/photos', cloud: null },
    sameDestination: false,
    syncMode: 'mirror',
    schedule: { frequency: 'daily', time: '02:00', weekday: null, day: null, month: null },
    filters: [],
    operations: [],
    operationConfigurations: { batchRename: null, archive: null, encrypt: null },
    duplicateResolution: 'overwrite',
    verifyArchivedFiles: false,
    lastRun: {
      at: Date.UTC(2026, 9, 10, 16, 30),
      status: 'failed',
      message: 'disk full',
      undated: 0,
    },
    nextRunAt: Date.UTC(2026, 9, 11, 0, 0),
    running: false,
    missingPassword: false,
    missingFolders: [],
    ...changes,
  };
}

it('lists the rules with how they last ran and when they run next', async () => {
  vi.mocked(fetchBackupRules).mockResolvedValue([
    listed(),
    listed({ id: 'off', name: 'Old', enabled: false, lastRun: null }),
  ]);
  wrapper = mount(App);
  await flushPromises();

  expect(wrapper.findAll('th').map((cell) => cell.text())).toEqual([
    'Name',
    'Schedule',
    'Enabled',
    'Last run',
    'Next run',
    'Created',
    'Actions',
  ]);
  const rows = wrapper.findAll('tbody tr');
  const cells = rows[0]!.findAll('td').map((cell) => cell.text());
  expect(cells[0]).toBe('Photos');
  expect(cells[1]).toBe('Daily · 02:00');
  expect(rows[0]!.findAll('td')[1]!.get('span').attributes('title')).toBe('Every day at 02:00');
  expect(cells[4]).toMatch(/10\/11\/26/);
  expect(rows[1]!.findAll('td')[4]!.text()).toBe(messages.en.ruleOff);
  expect(wrapper.get('[data-testid="rule_enabled_photos"]').attributes('aria-checked')).toBe(
    'true',
  );
  expect(wrapper.get('[data-testid="rule_enabled_off"]').attributes('aria-checked')).toBe('false');

  const status = wrapper.get('[data-testid="run_status_failed"]');
  expect(status.find('[role="tooltip"]').exists()).toBe(false);
  await status.trigger('mouseenter');
  const tooltip = status.get('[role="tooltip"]');
  expect(tooltip.text()).toContain(messages.en.runStatus.failed);
  expect(tooltip.text()).toContain('disk full');
  expect(tooltip.text()).toMatch(/Last run .*2026|Last run .*26/);
  expect(tooltip.attributes('style')).toContain('top');
  await status.trigger('mouseleave');
  expect(status.find('[role="tooltip"]').exists()).toBe(false);
  expect(wrapper.find('[data-testid="run_status_never"]').attributes('aria-label')).toBe(
    messages.en.never,
  );
});

it('runs, stops, switches and removes a rule from its row', async () => {
  vi.mocked(fetchBackupRules).mockResolvedValue([listed()]);
  wrapper = mount(App);
  await flushPromises();

  await wrapper.get('[data-testid="rule_run_photos"]').trigger('click');
  await flushPromises();
  expect(runBackupRule).toHaveBeenCalledWith('photos');

  vi.mocked(fetchBackupRules).mockResolvedValue([listed({ running: true })]);
  await wrapper.get('[data-testid="rule_enabled_photos"]').setValue(false);
  await flushPromises();
  expect(switchBackupRule).toHaveBeenCalledWith('photos', false);
  expect(wrapper.find('[data-testid="run_status_running"]').exists()).toBe(true);
  expect(wrapper.get('[data-testid="rule_edit_photos"]').attributes('disabled')).toBeDefined();
  expect(wrapper.get('[data-testid="rule_run_photos"]').attributes('aria-label')).toBe(
    'Stop Photos',
  );
  await wrapper.get('[data-testid="rule_run_photos"]').trigger('click');
  await flushPromises();
  expect(stopBackupRule).toHaveBeenCalledWith('photos');

  vi.mocked(fetchBackupRules).mockResolvedValue([listed()]);
  await wrapper.get('[data-testid="rule_run_photos"]').trigger('click');
  await flushPromises();
  await wrapper.get('[data-testid="rule_delete_photos"]').trigger('click');
  expect(wrapper.get('.nas_confirm_dialog h2').text()).toBe(messages.en.deleteTitle);
  expect(wrapper.get('.nas_confirm_dialog').text()).toContain('The rule Photos will be deleted');
  await wrapper.get('.nas_confirm_dialog button').trigger('click');
  expect(deleteBackupRule).not.toHaveBeenCalled();
  await wrapper.get('[data-testid="rule_delete_photos"]').trigger('click');
  await wrapper.get('.nas_confirm_dialog button.app_button--primary').trigger('click');
  await flushPromises();
  expect(deleteBackupRule).toHaveBeenCalledWith('photos', '');
});

it('removes the key of a rule with its password when the rule is deleted', async () => {
  vi.mocked(fetchBackupRules).mockResolvedValue([
    listed({
      operations: ['encrypt'],
      operationConfigurations: {
        batchRename: null,
        archive: null,
        encrypt: { lock: 'rule', key: 'bphotos-1' },
      },
    }),
  ]);
  wrapper = mount(App);
  await flushPromises();

  await wrapper.get('[data-testid="rule_delete_photos"]').trigger('click');
  expect(wrapper.find('.nas_confirm_dialog').exists()).toBe(false);
  expect(wrapper.text()).toContain('The rule Photos will be deleted');
  await wrapper.get('[data-testid="rule_delete_key"]').setValue(true);
  await wrapper.get('#rule-delete-key-password').setValue('the rule password');
  await wrapper.get('form').trigger('submit');
  await flushPromises();
  expect(deleteBackupRule).toHaveBeenCalledWith('photos', 'the rule password');
});

it('says why an action on a rule failed', async () => {
  vi.mocked(fetchBackupRules).mockResolvedValue([listed()]);
  vi.mocked(runBackupRule).mockRejectedValueOnce(new Error('The rule is running already.'));
  wrapper = mount(App);
  await flushPromises();
  await wrapper.get('[data-testid="rule_run_photos"]').trigger('click');
  await flushPromises();
  expect(wrapper.get('.action_error').text()).toBe('The rule is running already.');
});

it('edits a rule in place', async () => {
  vi.mocked(fetchBackupRules).mockResolvedValue([listed()]);
  wrapper = mount(App);
  await flushPromises();
  await wrapper.get('[data-testid="rule_edit_photos"]').trigger('click');
  await flushPromises();

  expect(wrapper.get('.rule h2').text()).toBe(messages.en.editRule);
  const name = wrapper.get('[data-testid="rule_name"]');
  expect((name.element as HTMLInputElement).value).toBe('Photos');
  await name.setValue('Holiday photos');
  const next = () => wrapper!.findAll('footer button').find((button) => button.text() === 'Next')!;
  for (let step = 0; step < 4; step += 1) {
    await next().trigger('click');
    await flushPromises();
  }
  await wrapper
    .findAll('footer button')
    .find((button) => button.text() === 'Save')!
    .trigger('click');
  await flushPromises();

  expect(saveBackupRule).toHaveBeenCalledWith(
    expect.objectContaining({ id: 'photos', name: 'Holiday photos', enabled: true }),
    true,
  );
  expect(wrapper.find('.rule').exists()).toBe(false);
});

it('reads the list again while a rule runs and the page is in view', async () => {
  vi.useFakeTimers();
  vi.mocked(fetchBackupRules).mockResolvedValue([listed({ running: true })]);
  wrapper = mount(App);
  await flushPromises();
  const reads = vi.mocked(fetchBackupRules).mock.calls.length;

  await vi.advanceTimersByTimeAsync(3000);
  expect(vi.mocked(fetchBackupRules).mock.calls).toHaveLength(reads + 1);

  vi.mocked(fetchBackupRules).mockResolvedValue([listed()]);
  await vi.advanceTimersByTimeAsync(3000);
  const settled = vi.mocked(fetchBackupRules).mock.calls.length;
  await vi.advanceTimersByTimeAsync(9000);
  expect(vi.mocked(fetchBackupRules).mock.calls).toHaveLength(settled);
  vi.useRealTimers();
});

it('exports the rules of every section and opens the recap of a file', async () => {
  stubDialog();
  URL.createObjectURL = vi.fn(() => 'blob:rules');
  URL.revokeObjectURL = vi.fn();
  vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(() => {});
  vi.mocked(fetchBackupRules).mockResolvedValueOnce([]);
  wrapper = mount(App);
  await flushPromises();
  expect(wrapper.find('[data-testid="rules_export"]').exists()).toBe(false);

  const input = wrapper.get<HTMLInputElement>('[data-testid="rules_import_file"]');
  const choose = async (file: File) => {
    Object.defineProperty(input.element, 'files', { value: [file], configurable: true });
    Object.defineProperty(input.element, 'value', { value: '', writable: true });
    await input.trigger('change');
    await flushPromises();
    await flushPromises();
  };
  await choose(new File(['nothing'], 'rules.json'));
  expect(wrapper.get('.action_error').text()).toBe(messages.en.transfer.notRules);
  await choose(new File([new Uint8Array(1024 * 1024 + 1)], 'rules.json'));
  expect(wrapper.get('.action_error').text()).toBe(messages.en.transfer.tooLarge);

  await choose(new File([exportedRules([backupRule()])], 'rules.json'));
  expect(wrapper.find('.action_error').exists()).toBe(false);
  expect(wrapper.get('dialog h2').text()).toBe(messages.en.transfer.title);
  await wrapper.get('dialog [aria-label="Close"]').trigger('click');
  expect(wrapper.find('dialog').exists()).toBe(false);

  vi.mocked(fetchBackupRules).mockResolvedValueOnce([
    {
      ...backupRule({ type: 'rtl', schedule: null }),
      lastRun: null,
      nextRunAt: null,
      running: false,
      missingPassword: false,
      missingFolders: [],
    },
  ]);
  wrapper.unmount();
  wrapper = mount(App);
  await flushPromises();
  expect(wrapper.find('[data-testid="rules_export"]').exists()).toBe(false);
  await section('rtl').trigger('click');
  await wrapper.get('[data-testid="rules_export"]').trigger('click');
  expect(wrapper.get('[data-testid="export_rule_0"]').text()).toContain(messages.en.ruleOn);
  await wrapper.get('dialog [aria-label="Close"]').trigger('click');
  expect(URL.createObjectURL).not.toHaveBeenCalled();
  await wrapper.get('[data-testid="rules_export"]').trigger('click');
  await wrapper.get('dialog form').trigger('submit');
  expect(URL.createObjectURL).toHaveBeenCalledOnce();
  expect(wrapper.find('dialog').exists()).toBe(false);
});

it('shows import and export of the cloud section only when they have a use', async () => {
  const shown = (id: string) => wrapper!.find(`[data-testid="rules_${id}"]`).exists();
  const openCloud = async () => {
    wrapper = mount(App);
    await flushPromises();
    await section('cloud').trigger('click');
    await flushPromises();
  };
  vi.mocked(fetchBackupRules).mockResolvedValue([listed()]);
  answerCloudDisks([]);
  await openCloud();
  expect([shown('import'), shown('export')]).toEqual([false, false]);
  wrapper?.unmount();

  answerCloudDisks([{ id: 'c-1', name: 'Drive', connected: true }]);
  await openCloud();
  expect([shown('import'), shown('export')]).toEqual([true, false]);
  wrapper?.unmount();

  vi.mocked(fetchBackupRules).mockResolvedValue([listed({ type: 'cloud' })]);
  await openCloud();
  expect([shown('import'), shown('export')]).toEqual([true, true]);
});

it('marks a rule without its folders and does not let it be turned on or run', async () => {
  vi.mocked(fetchBackupRules).mockResolvedValue([
    listed({ enabled: false, missingPassword: true, missingFolders: ['origin'] }),
  ]);
  wrapper = mount(App);
  await flushPromises();
  expect(wrapper.findAll('.rule_missing li').map((item) => item.text())).toEqual([
    messages.en.missingPassword,
    messages.en.missingFolders.origin,
  ]);
  for (const id of ['rule_enabled_photos', 'rule_run_photos']) {
    expect(wrapper.get(`[data-testid="${id}"]`).attributes('disabled')).toBeDefined();
  }
  expect(wrapper.get('[data-testid="rule_edit_photos"]').attributes('disabled')).toBeUndefined();
});

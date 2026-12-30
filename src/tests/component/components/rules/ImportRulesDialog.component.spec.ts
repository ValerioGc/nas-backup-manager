import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import ImportRulesDialog from '@/components/rules/ImportRulesDialog.vue';
import { setLocale } from '@/i18n';
import { checkBackupRules, importBackupRules, readEncryptionReady } from '@/services/backupRules';
import { requestPowerSchedule } from '@/services/nasShell';
import { exportedRules, readRulesFile } from '@/services/ruleTransfer';
import { stubDialog } from '@/tests/component/helpers/dialog';
import { archivedRule, backupRule, encryptedRule } from '@/tests/component/helpers/rules';
import type { BackupRule } from '@/types/backup';

vi.mock('@/services/backupRules', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/services/backupRules')>()),
  checkBackupRules: vi.fn(),
  readEncryptionReady: vi.fn(),
  importBackupRules: vi.fn(),
}));
vi.mock('@/services/nasShell', () => ({ requestPowerSchedule: vi.fn() }));

let wrapper: VueWrapper | undefined;

beforeEach(() => {
  stubDialog();
  setLocale('it');
  vi.mocked(checkBackupRules)
    .mockReset()
    .mockImplementation(async (rules) => rules.map(() => ({ valid: true, missing: [] })));
  vi.mocked(readEncryptionReady).mockResolvedValue(true);
  vi.mocked(requestPowerSchedule).mockResolvedValue({ schedule: { enabled: false, rules: [] } });
  vi.mocked(importBackupRules)
    .mockReset()
    .mockImplementation(async (rules) => rules.map(() => null));
});
afterEach(() => wrapper?.unmount());

const other = (changes: Partial<BackupRule> = {}) =>
  backupRule({
    name: 'Documents',
    folders: { origin: '/disk/Documents', destination: '/backup/Documents', cloud: null },
    ...changes,
  });

async function open(rules: BackupRule[], existing: BackupRule[] = []) {
  const mounted = mount(ImportRulesDialog, {
    props: { rules: readRulesFile(exportedRules(rules)), existing },
    attachTo: document.body,
  });
  wrapper = mounted;
  await flushPromises();
  return mounted;
}

const sent = () => vi.mocked(importBackupRules).mock.calls[0]?.[0] ?? [];
const submit = (mounted: VueWrapper) => mounted.get<HTMLButtonElement>('button[type="submit"]');

it('lists the names with their warnings and adds the rules once confirmed', async () => {
  const mounted = await open([backupRule(), other()], [backupRule()]);
  expect(mounted.get('[data-testid="import_rule_0"]').text()).toContain('Photos');
  expect(mounted.get('[data-testid="import_rule_0"]').text()).toContain(
    'Avviso. Esiste già una regola con questo nome.',
  );
  expect(mounted.get('[data-testid="import_rule_1"]').text()).toContain('Documents');
  expect(importBackupRules).not.toHaveBeenCalled();

  expect(submit(mounted).text()).toBe('Importa 2 regole');
  await mounted.get('form').trigger('submit');
  await flushPromises();
  expect(sent()).toHaveLength(2);
  expect(sent()[0]?.id).not.toBe('photos');
  expect(mounted.emitted('imported')).toHaveLength(1);
});

it('asks for the passwords that are not in the file', async () => {
  const mounted = await open([
    archivedRule(),
    encryptedRule('rule', {
      name: 'Documents',
      folders: { origin: '/disk/D', destination: '/backup/D', cloud: null },
    }),
  ]);
  expect(submit(mounted).element.disabled).toBe(true);
  await mounted.get('#import-password-0').setValue('secret');
  await mounted.get('#import-password-1').setValue('too short');
  expect(submit(mounted).element.disabled).toBe(true);
  await mounted.get('#import-password-1').setValue('long enough password');
  await mounted.get('form').trigger('submit');
  await flushPromises();
  const [archive, encrypt] = sent();
  expect(archive?.operationConfigurations.archive?.password).toBe('secret');
  expect(encrypt?.operationConfigurations.encrypt?.password).toBe('long enough password');
});

it('leaves out a rule with an error and keeps the one the NAS refuses with its reason', async () => {
  vi.mocked(checkBackupRules).mockResolvedValue([
    { valid: false, missing: [] },
    { valid: true, missing: [] },
    { valid: true, missing: [] },
  ]);
  const mounted = await open([
    backupRule(),
    other(),
    other({
      name: 'Music',
      folders: { origin: '/disk/Music', destination: '/backup/Music', cloud: null },
    }),
  ]);
  expect(mounted.get('[data-testid="import_rule_0"]').text()).toContain(
    'Errore. Regola non valida',
  );
  expect(submit(mounted).text()).toBe('Importa 2 regole');

  vi.mocked(importBackupRules).mockResolvedValueOnce(['Refused', null]);
  await mounted.get('form').trigger('submit');
  await flushPromises();
  expect(mounted.emitted('imported')).toBeUndefined();
  expect(mounted.findAll('.choice_list > li')).toHaveLength(2);
  expect(mounted.get('[data-testid="import_rule_1"]').text()).toContain('Errore. Refused');
  expect(submit(mounted).element.disabled).toBe(true);
  await mounted.get('[aria-label="Chiudi"]').trigger('click');
  expect(mounted.emitted('imported')).toHaveLength(1);
});

it('says when the check fails and closes without adding anything', async () => {
  vi.mocked(checkBackupRules).mockRejectedValue(new Error('Il NAS non risponde.'));
  const mounted = await open([backupRule()]);
  expect(mounted.get('[role="alert"]').text()).toBe('Il NAS non risponde.');
  expect(submit(mounted).element.disabled).toBe(true);
  await mounted.get('[aria-label="Chiudi"]').trigger('click');
  expect(mounted.emitted('close')).toHaveLength(1);
});

it('adds only the chosen rules, with the state they have in the file', async () => {
  const mounted = await open([backupRule({ enabled: false }), archivedRule({ name: 'Archive' })]);
  expect(mounted.get('[data-testid="import_rule_0"]').text()).toContain('Disattivata');
  expect(mounted.get('[data-testid="import_rule_1"]').text()).toContain('Attiva');

  // The password is asked only of a chosen rule.
  await mounted.get('[data-testid="import_rule_choice_1"]').setValue(false);
  expect(mounted.find('#import-password-1').exists()).toBe(false);
  expect(submit(mounted).text()).toBe('Importa 1 regola');
  await mounted.get('form').trigger('submit');
  await flushPromises();
  expect(sent().map((rule) => [rule.name, rule.enabled])).toEqual([['Photos', false]]);
  expect(mounted.emitted('imported')).toHaveLength(1);
});

it('frees a rule from the conflict with another one left out', async () => {
  const cloud = (name: string) =>
    other({
      name,
      type: 'cloud',
      folders: { origin: '/disk/a', destination: null, cloud: '/c-1/Photos' },
    });
  const mounted = await open([cloud('A'), cloud('B')]);
  const second = () =>
    mounted.get<HTMLInputElement>('[data-testid="import_rule_choice_1"]').element;
  expect(second().disabled).toBe(true);
  await mounted.get('[data-testid="import_rule_choice_0"]').setValue(false);
  expect(second().disabled).toBe(false);

  const all = mounted.get<HTMLInputElement>('[data-testid="import_rule_all"]');
  await all.setValue(true);
  expect(second().disabled).toBe(true);
  await all.setValue(false);
  expect(submit(mounted).element.disabled).toBe(true);
});

it('imports turned off a rule whose folder is not on the NAS', async () => {
  vi.mocked(checkBackupRules).mockResolvedValue([{ valid: true, missing: ['origin'] }]);
  const mounted = await open([backupRule()]);
  const text = mounted.get('[data-testid="import_rule_0"]').text();
  expect(text).toContain('Disattivata');
  expect(text).toContain('Avviso. Cartella origine non disponibile');
  await mounted.get('form').trigger('submit');
  await flushPromises();
  expect(sent()[0]?.enabled).toBe(false);
  expect(mounted.emitted('imported')).toHaveLength(1);
});

it('keeps every rule with the reason when the NAS does not answer', async () => {
  vi.mocked(importBackupRules).mockRejectedValueOnce(new Error('Il NAS non risponde.'));
  const mounted = await open([backupRule(), other()]);
  await mounted.get('form').trigger('submit');
  await flushPromises();
  expect(mounted.findAll('.issue_error')).toHaveLength(2);
  expect(mounted.emitted('imported')).toBeUndefined();
});

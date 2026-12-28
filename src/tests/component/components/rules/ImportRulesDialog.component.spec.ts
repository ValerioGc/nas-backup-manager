import { flushPromises, mount, type VueWrapper } from '@vue/test-utils';
import { afterEach, beforeEach, expect, it, vi } from 'vitest';
import ImportRulesDialog from '@/components/rules/ImportRulesDialog.vue';
import { setLocale } from '@/i18n';
import { checkBackupRules, readEncryptionReady, saveBackupRule } from '@/services/backupRules';
import { requestPowerSchedule } from '@/services/nasShell';
import { exportedRules, readRulesFile } from '@/services/ruleTransfer';
import { stubDialog } from '@/tests/component/helpers/dialog';
import { archivedRule, backupRule, encryptedRule } from '@/tests/component/helpers/rules';
import type { BackupRule } from '@/types/backup';

vi.mock('@/services/backupRules', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/services/backupRules')>()),
  checkBackupRules: vi.fn(),
  readEncryptionReady: vi.fn(),
  saveBackupRule: vi.fn(),
}));
vi.mock('@/services/nasShell', () => ({ requestPowerSchedule: vi.fn() }));
vi.mock('@/services/volumes', () => ({ fetchCloudDisks: vi.fn().mockResolvedValue([]) }));

let wrapper: VueWrapper | undefined;

beforeEach(() => {
  stubDialog();
  setLocale('it');
  vi.mocked(checkBackupRules)
    .mockReset()
    .mockImplementation(async (rules) =>
      rules.map(() => ({ valid: true, origin: true, destination: true })),
    );
  vi.mocked(readEncryptionReady).mockResolvedValue(true);
  vi.mocked(requestPowerSchedule).mockResolvedValue({ schedule: { enabled: false, rules: [] } });
  vi.mocked(saveBackupRule)
    .mockReset()
    .mockImplementation(async (rule) => rule);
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

const submit = (mounted: VueWrapper) => mounted.get<HTMLButtonElement>('button[type="submit"]');

it('lists the names with their warnings and adds the rules once confirmed', async () => {
  const mounted = await open([backupRule(), other()], [backupRule()]);
  expect(mounted.get('[data-testid="import_rule_0"]').text()).toContain('Photos');
  expect(mounted.get('[data-testid="import_rule_0"]').text()).toContain(
    'Avviso. Esiste già una regola con questo nome.',
  );
  expect(mounted.get('[data-testid="import_rule_1"]').text()).toContain('Documents');
  expect(saveBackupRule).not.toHaveBeenCalled();

  expect(submit(mounted).text()).toBe('Importa 2 regole');
  await mounted.get('form').trigger('submit');
  await flushPromises();
  expect(saveBackupRule).toHaveBeenCalledTimes(2);
  expect(vi.mocked(saveBackupRule).mock.calls.every((call) => call[1] === undefined)).toBe(true);
  expect(vi.mocked(saveBackupRule).mock.calls[0]?.[0].id).not.toBe('photos');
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
  const [archive, encrypt] = vi.mocked(saveBackupRule).mock.calls.map(([rule]) => rule);
  expect(archive?.operationConfigurations.archive?.password).toBe('secret');
  expect(encrypt?.operationConfigurations.encrypt?.password).toBe('long enough password');
});

it('leaves out a rule with an error and keeps the one the NAS refuses with its reason', async () => {
  vi.mocked(checkBackupRules).mockResolvedValue([
    { valid: false, origin: true, destination: true },
    { valid: true, origin: true, destination: true },
    { valid: true, origin: true, destination: true },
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

  vi.mocked(saveBackupRule).mockRejectedValueOnce(new Error('Refused'));
  await mounted.get('form').trigger('submit');
  await flushPromises();
  expect(mounted.emitted('imported')).toBeUndefined();
  expect(mounted.findAll('[data-testid^="import_rule_"]')).toHaveLength(2);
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

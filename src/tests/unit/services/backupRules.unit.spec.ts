import { afterEach, expect, it, vi } from 'vitest';
import {
  changeRulePassword,
  checkBackupRules,
  deleteBackupRule,
  hasOwnKey,
  importBackupRules,
  extensionsValid,
  fetchBackupRules,
  filtersComplete,
  readEncryptionReady,
  requiredFolders,
  runBackupRule,
  saveBackupRule,
  scheduleComplete,
  stopBackupRule,
  switchBackupRule,
  cloudPath,
  cloudTarget,
  isRealTime,
} from '@/services/backupRules';
import { backupRule } from '@/tests/component/helpers/rules';
import type { BackupRule, ListedRule, OriginFilterRule, RuleSchedule } from '@/types/backup';

afterEach(() => vi.unstubAllGlobals());

const rule: BackupRule = {
  id: 'rule-1',
  type: 'rtl',
  name: 'Photos',
  enabled: true,
  createdAt: '2026-10-07T20:00:00.000Z',
  folders: { origin: '/Photos', destination: '/Backup/photos', cloud: null },
  sameDestination: false,
  syncMode: 'mirror',
  schedule: null,
  filters: [
    {
      id: 1,
      action: 'include',
      fileType: '.pdf',
      status: 'updated',
      operator: 'before',
      value: 'today',
    },
  ],
  operations: ['archive'],
  operationConfigurations: {
    batchRename: null,
    archive: {
      archiveName: 'daily',
      password: 'test-password',
      encryptFileInfo: true,
      verifyArchive: true,
      scope: 'folder',
      maxPartMb: null,
    },
    encrypt: null,
  },
  duplicateResolution: 'copy',
  verifyArchivedFiles: true,
};

const listed: ListedRule = {
  ...rule,
  lastRun: { at: 1_790_000_000_000, status: 'failed', message: 'disk full', undated: 0 },
  nextRunAt: null,
  running: false,
  missingPassword: false,
  missingFolders: [],
};

it('loads saved rules from the relative backend endpoint', async () => {
  const request = vi
    .fn()
    .mockResolvedValue(new Response(JSON.stringify([listed]), { status: 200 }));
  vi.stubGlobal('fetch', request);

  await expect(fetchBackupRules()).resolves.toEqual([listed]);
  expect(request).toHaveBeenCalledWith('api/rules', undefined);
});

it('refuses a rule without how its runs went', async () => {
  for (const broken of [
    rule,
    { ...listed, running: 'no' },
    { ...listed, nextRunAt: 'soon' },
    { ...listed, lastRun: { at: 1, status: 'maybe', message: null, undated: 0 } },
    { ...listed, lastRun: { at: 1, status: 'ok', message: null } },
    { ...listed, name: 3 },
    { ...listed, syncMode: 'move' },
    { ...listed, filters: [{ ...listed.filters[0], action: 'keep' }] },
  ]) {
    vi.stubGlobal(
      'fetch',
      vi.fn().mockResolvedValue(new Response(JSON.stringify([broken]), { status: 200 })),
    );
    await expect(fetchBackupRules()).rejects.toThrow('Elenco delle regole ricevuto non valido');
  }
});

it('refuses saved rules whose folders are not paths', async () => {
  vi.stubGlobal(
    'fetch',
    vi
      .fn()
      .mockResolvedValue(
        new Response(JSON.stringify([{ ...listed, folders: { origin: 1 } }]), { status: 200 }),
      ),
  );

  await expect(fetchBackupRules()).rejects.toThrow('Elenco delle regole ricevuto non valido');
});

it('sends all configured rule options in one save request', async () => {
  const request = vi
    .fn()
    .mockImplementation(() => Promise.resolve(new Response(JSON.stringify(rule), { status: 201 })));
  vi.stubGlobal('fetch', request);

  await expect(saveBackupRule({ ...rule, name: '  Photos ' })).resolves.toEqual(rule);
  expect(request).toHaveBeenCalledWith('api/rules', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify(rule),
  });

  await saveBackupRule(rule, true);
  expect(request).toHaveBeenLastCalledWith(
    'api/rules/rule-1',
    expect.objectContaining({ method: 'PUT' }),
  );
});

it('switches, runs, stops and deletes a rule at its own address', async () => {
  const request = vi
    .fn()
    .mockImplementation(() => Promise.resolve(new Response(null, { status: 204 })));
  vi.stubGlobal('fetch', request);

  await switchBackupRule('a b', false);
  expect(request).toHaveBeenLastCalledWith('api/rules/a%20b', {
    method: 'PATCH',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ enabled: false }),
  });
  await runBackupRule('a');
  expect(request).toHaveBeenLastCalledWith('api/rules/a/run', { method: 'POST' });
  await stopBackupRule('a');
  expect(request).toHaveBeenLastCalledWith('api/rules/a/stop', { method: 'POST' });
  await deleteBackupRule('a');
  expect(request).toHaveBeenLastCalledWith('api/rules/a', { method: 'DELETE' });
  await deleteBackupRule('a', 'key password');
  expect(request).toHaveBeenLastCalledWith('api/rules/a', {
    method: 'DELETE',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ keyPassword: 'key password' }),
  });
  await changeRulePassword('a b', 'old password', 'new password');
  expect(request).toHaveBeenLastCalledWith('api/rules/a%20b/encryption/password', {
    method: 'POST',
    headers: { 'Content-Type': 'application/json' },
    body: JSON.stringify({ current: 'old password', new: 'new password' }),
  });

  request.mockResolvedValueOnce(
    new Response(JSON.stringify({ error: 'The rule is running already.' }), { status: 409 }),
  );
  await expect(runBackupRule('a')).rejects.toThrow('The rule is running already.');
  request.mockResolvedValueOnce(new Response('{', { status: 200 }));
  await expect(stopBackupRule('a')).rejects.toThrow('Risposta del servizio non valida');
  request.mockResolvedValueOnce(new Response('', { status: 500 }));
  await expect(deleteBackupRule('a')).rejects.toThrow('HTTP 500');
});

it('asks each kind of backup for its folders', () => {
  expect(requiredFolders('scheduled')).toEqual(['origin', 'destination']);
  expect(requiredFolders('rtl')).toEqual(['origin', 'destination']);
  expect(requiredFolders('rtl', true)).toEqual(['origin']);
  expect(requiredFolders('cloud')).toEqual(['origin', 'cloud']);
});

it('tells the rules that follow the changes from the scheduled ones', () => {
  const schedule: RuleSchedule = {
    frequency: 'daily',
    time: '02:00',
    weekday: null,
    day: null,
    month: null,
  };
  expect(isRealTime({ type: 'rtl', schedule: null })).toBe(true);
  expect(isRealTime({ type: 'cloud', schedule: null })).toBe(true);
  expect(isRealTime({ type: 'cloud', schedule })).toBe(false);
  expect(isRealTime({ type: 'scheduled', schedule: null })).toBe(false);
});

it('reads and writes the folder of a cloud disk', () => {
  expect(cloudTarget('/c-1/Backup/Photos')).toEqual({ disk: 'c-1', folder: 'Backup/Photos' });
  expect(cloudTarget(null)).toEqual({ disk: '', folder: '' });
  expect(cloudPath('c-1', ' /Backup//Photos/ ')).toBe('/c-1/Backup/Photos');
  expect(cloudPath('c-1', ' / ')).toBeNull();
  expect(cloudPath('c-1', 'Backup/../x')).toBeNull();
  expect(cloudPath('', 'Backup')).toBeNull();
});

it('checks the filters as the backend does', () => {
  expect(extensionsValid(' * ')).toBe(true);
  expect(extensionsValid('.jpg, .PNG')).toBe(true);
  expect(extensionsValid('jpg')).toBe(false);
  expect(extensionsValid('')).toBe(false);
  expect(extensionsValid(Array.from({ length: 33 }, (_, index) => `.e${index}`).join(','))).toBe(
    false,
  );
  const filter = (changes: Partial<OriginFilterRule>): OriginFilterRule => ({
    id: 1,
    action: 'include',
    fileType: '*',
    status: 'size',
    operator: 'greater',
    value: '1,5',
    ...changes,
  });
  expect(filtersComplete([filter({})])).toBe(true);
  expect(filtersComplete([filter({ value: '' })])).toBe(false);
  expect(filtersComplete([filter({ value: 'big' })])).toBe(false);
  expect(filtersComplete([filter({ fileType: 'pdf' })])).toBe(false);
  expect(filtersComplete([filter({ status: 'name', operator: null, value: ' ' })])).toBe(false);
  expect(filtersComplete([filter({ status: 'name', operator: null, value: '*.tmp' })])).toBe(true);
  expect(filtersComplete([filter({ status: 'updated', operator: 'before', value: 'today' })])).toBe(
    true,
  );
});

it('reports backend validation errors', async () => {
  vi.stubGlobal(
    'fetch',
    vi
      .fn()
      .mockResolvedValue(
        new Response(JSON.stringify({ error: 'Unknown backup rule type.' }), { status: 400 }),
      ),
  );

  await expect(saveBackupRule(rule)).rejects.toThrow('Unknown backup rule type.');
});

it('accepts a schedule with exactly the fields its frequency uses', () => {
  const at = (schedule: Partial<RuleSchedule>): RuleSchedule => ({
    frequency: 'daily',
    time: '02:00',
    weekday: null,
    day: null,
    month: null,
    ...schedule,
  });

  expect(scheduleComplete(at({}))).toBe(true);
  expect(scheduleComplete(at({ time: '' }))).toBe(false);
  expect(scheduleComplete(at({ weekday: 1 }))).toBe(false);
  expect(scheduleComplete(at({ frequency: 'weekly', weekday: 7 }))).toBe(true);
  expect(scheduleComplete(at({ frequency: 'weekly' }))).toBe(false);
  expect(scheduleComplete(at({ frequency: 'monthly', day: 31 }))).toBe(true);
  expect(scheduleComplete(at({ frequency: 'monthly', day: 0 }))).toBe(false);
  expect(scheduleComplete(at({ frequency: 'yearly', day: 29, month: 2 }))).toBe(true);
  expect(scheduleComplete(at({ frequency: 'yearly', day: 30, month: 2 }))).toBe(false);
  expect(scheduleComplete(at({ frequency: 'yearly', day: 1, month: 13 }))).toBe(false);
  expect(scheduleComplete(at({ frequency: 'yearly', day: 1.5, month: 1 }))).toBe(false);
});

it('loads a scheduled rule and refuses a schedule that does not match its frequency', async () => {
  const scheduled = {
    ...listed,
    type: 'scheduled',
    folders: { origin: '/Photos', destination: '/Backup', cloud: null },
    schedule: { frequency: 'weekly', time: '02:00', weekday: 1, day: null, month: null },
    nextRunAt: 1_790_000_000_000,
  };
  vi.stubGlobal(
    'fetch',
    vi.fn().mockResolvedValue(new Response(JSON.stringify([scheduled]), { status: 200 })),
  );
  await expect(fetchBackupRules()).resolves.toEqual([scheduled]);

  vi.stubGlobal(
    'fetch',
    vi
      .fn()
      .mockResolvedValue(
        new Response(
          JSON.stringify([{ ...scheduled, schedule: { ...scheduled.schedule, weekday: null } }]),
          { status: 200 },
        ),
      ),
  );
  await expect(fetchBackupRules()).rejects.toThrow('Elenco delle regole ricevuto non valido');
});

it('loads an encrypting rule whose password the backend never sends back', async () => {
  const encrypting = {
    ...listed,
    operations: ['encrypt'],
    operationConfigurations: {
      batchRename: null,
      archive: null,
      encrypt: { lock: 'rule', key: 'bphotos-1' },
    },
  };
  vi.stubGlobal(
    'fetch',
    vi.fn().mockResolvedValue(new Response(JSON.stringify([encrypting]), { status: 200 })),
  );
  await expect(fetchBackupRules()).resolves.toEqual([encrypting]);

  const unknownLock = {
    ...encrypting,
    operationConfigurations: { ...encrypting.operationConfigurations, encrypt: { lock: 'x' } },
  };
  vi.stubGlobal(
    'fetch',
    vi.fn().mockResolvedValue(new Response(JSON.stringify([unknownLock]), { status: 200 })),
  );
  await expect(fetchBackupRules()).rejects.toThrow('Elenco delle regole ricevuto non valido');
});

it('tells whether rules can encrypt, and answers no when the backend cannot tell', async () => {
  const request = vi
    .fn()
    .mockResolvedValueOnce(new Response(JSON.stringify({ ready: true }), { status: 200 }))
    .mockResolvedValueOnce(new Response(JSON.stringify({ ready: 'yes' }), { status: 200 }))
    .mockResolvedValueOnce(new Response('', { status: 502 }));
  vi.stubGlobal('fetch', request);

  await expect(readEncryptionReady()).resolves.toBe(true);
  await expect(readEncryptionReady()).resolves.toBe(false);
  await expect(readEncryptionReady()).resolves.toBe(false);
  expect(request).toHaveBeenCalledWith('api/encryption', undefined);
});

it('tells whether a rule encrypts with a key of its own', () => {
  const encrypting = (encrypt: BackupRule['operationConfigurations']['encrypt']) => ({
    ...rule,
    operationConfigurations: { ...rule.operationConfigurations, encrypt },
  });

  expect(hasOwnKey(rule)).toBe(false);
  expect(hasOwnKey(encrypting({ lock: 'default', key: null }))).toBe(false);
  expect(hasOwnKey(encrypting({ lock: 'rule', key: null }))).toBe(false);
  expect(hasOwnKey(encrypting({ lock: 'rule', key: 'bkey' }))).toBe(true);
});

it('checks rules on the NAS and refuses an answer that does not match them', async () => {
  const answer = [{ valid: true, missing: ['origin'] }];
  const fetcher = vi.fn(async () => new Response(JSON.stringify(answer)));
  vi.stubGlobal('fetch', fetcher);
  expect(await checkBackupRules([backupRule()])).toEqual(answer);
  expect(fetcher).toHaveBeenCalledWith(
    'api/rules/check',
    expect.objectContaining({ method: 'POST' }),
  );
  await expect(checkBackupRules([])).rejects.toThrow();
  vi.unstubAllGlobals();
});

it('imports rules and reads the reasons of the refused ones', async () => {
  const fetcher = vi.fn(async () => new Response(JSON.stringify([null, 'Refused'])));
  vi.stubGlobal('fetch', fetcher);
  expect(await importBackupRules([backupRule(), backupRule()])).toEqual([null, 'Refused']);
  expect(fetcher).toHaveBeenCalledWith(
    'api/rules/import',
    expect.objectContaining({ method: 'POST' }),
  );
  await expect(importBackupRules([backupRule()])).rejects.toThrow();
});

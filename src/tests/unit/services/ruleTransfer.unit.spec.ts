import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { setLocale } from '@/i18n';
import {
  checkedRules,
  exportedRules,
  MAX_RULES,
  readRulesFile,
  refused,
  saveRulesFile,
  withPassword,
} from '@/services/ruleTransfer';
import { archivedRule, backupRule, encryptedRule } from '@/tests/component/helpers/rules';
import type { BackupRule } from '@/types/backup';
import type { ImportContext, RuleCheck } from '@/types/transfer';

const fine: RuleCheck = { valid: true, missing: [] };

function found(rules: BackupRule[], context: Partial<ImportContext> = {}) {
  const candidates = readRulesFile(exportedRules(rules));
  return checkedRules(candidates, {
    existing: [],
    checks: rules.map(() => fine),
    offRanges: [],
    encryptionReady: true,
    ...context,
  }).map((item) => item.issues.map((issue) => `${issue.level} ${issue.text}`));
}

beforeEach(() => setLocale('it'));
afterEach(() => vi.restoreAllMocks());

describe('the file', () => {
  it('leaves out passwords, keys and identities, and reads the rules back as new ones', () => {
    const rules = [archivedRule(), encryptedRule('rule', { id: 'two', name: 'Documents' })];
    const text = exportedRules(rules);
    expect(text).not.toContain('archive-secret');
    expect(text).not.toContain('rule-key-1');
    expect(text).not.toContain('createdAt');

    const [archive, encrypt] = readRulesFile(text);
    expect(archive).toMatchObject({ name: 'Photos', password: 'archive' });
    expect(archive?.rule?.id).not.toBe('photos');
    expect(archive?.rule?.folders).toEqual(rules[0]?.folders);
    expect(encrypt?.password).toBe('encrypt');
    expect(readRulesFile(exportedRules([encryptedRule('default')]))[0]?.password).toBeNull();
  });

  it('never takes a password or a key written in a file by hand', () => {
    const rule = encryptedRule('rule');
    const text = JSON.stringify({
      format: 'nas-backup-rules',
      version: 1,
      rules: [archivedRule(), rule],
    });
    const [archive, encrypt] = readRulesFile(text);
    expect(archive?.rule?.operationConfigurations.archive?.password).toBe('');
    expect(encrypt?.rule?.operationConfigurations.encrypt?.key).toBeNull();
  });

  it.each([
    ['{', 'non contiene regole di backup esportate'],
    ['{"rules":[]}', 'non contiene regole di backup esportate'],
    ['{"format":"nas-backup-rules","version":2,"rules":[]}', 'versione diversa'],
    ['{"format":"nas-backup-rules","version":1,"rules":[]}', 'non contiene regole.'],
    [
      JSON.stringify({
        format: 'nas-backup-rules',
        version: 1,
        rules: Array.from({ length: MAX_RULES + 1 }, () => ({})),
      }),
      '200 regole',
    ],
  ])('refuses a file that is not an export', (text, reason) => {
    expect(() => readRulesFile(text)).toThrow(reason);
  });

  it('is downloaded with the date in its name', () => {
    URL.createObjectURL = vi.fn(() => 'blob:rules');
    URL.revokeObjectURL = vi.fn();
    let name = '';
    vi.spyOn(HTMLAnchorElement.prototype, 'click').mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      name = this.download;
    });
    saveRulesFile([backupRule()]);
    expect(name).toMatch(/^nas-backup-rules-\d{4}-\d\d-\d\d\.json$/);
  });
});

describe('the checks', () => {
  it('finds nothing to say about a rule apart from the others', () => {
    const other = backupRule({
      name: 'Other',
      folders: { origin: '/disk/Photos', destination: '/backup/Photos 2', cloud: null },
      schedule: { frequency: 'weekly', time: '03:00', weekday: 1, day: null, month: null },
    });
    expect(found([backupRule()], { existing: [other] })).toEqual([[]]);
  });

  it('warns about names, folders and times shared with a rule of the NAS or of the file', () => {
    const inside = backupRule({
      name: 'Inside',
      folders: { origin: '/disk/Other', destination: '/backup/Photos/2026', cloud: null },
      schedule: { frequency: 'monthly', time: '02:00', weekday: null, day: 5, month: null },
    });
    expect(found([backupRule(), inside], { existing: [backupRule()] })).toEqual([
      [
        'warning Esiste già una regola con questo nome.',
        'warning Cartella di destinazione in comune con Photos.',
        'warning Stesso orario di Photos.',
      ],
      [
        'warning Cartella di destinazione in comune con Photos.',
        'warning Stesso orario di Photos.',
      ],
    ]);
  });

  it('keeps apart schedules on different days', () => {
    const weekly = (weekday: number, name: string) =>
      backupRule({
        name,
        folders: { origin: '/disk/A', destination: `/backup/${name}`, cloud: null },
        schedule: { frequency: 'weekly', time: '02:00', weekday, day: null, month: null },
      });
    expect(found([weekly(1, 'Monday'), weekly(2, 'Tuesday')])).toEqual([[], []]);
  });

  it('warns about a time the NAS is off and about folders and disks that are missing', () => {
    const offRanges = Array.from({ length: 7 }, (_, day) =>
      day === 0 ? [{ from: 0, to: 420 }] : [],
    );
    expect(
      found([backupRule()], {
        offRanges,
        checks: [{ valid: true, missing: ['origin', 'destination'] }],
      }),
    ).toEqual([
      [
        'warning Alle 02:00 il NAS è spento (lunedì).',
        'warning Cartella origine non disponibile.',
        'warning Disco di destinazione non disponibile.',
      ],
    ]);
  });

  it('refuses a cloud folder of another rule and warns about a missing cloud disk', () => {
    const cloud = (name: string, path: string) =>
      backupRule({
        name,
        type: 'cloud',
        schedule: null,
        folders: { origin: '/disk/Photos', destination: null, cloud: path },
        duplicateResolution: null,
      });
    expect(
      found(
        [cloud('A', '/c-1/Backup'), cloud('B', '/c-1/Backup/2026'), cloud('C', '/c-9/Backup')],
        {
          checks: [fine, fine, { valid: true, missing: ['cloud'] }],
        },
      ),
    ).toEqual([
      [],
      ['error Cartella cloud già usata da A, non verrà importata.'],
      ['warning Disco cloud non disponibile.'],
    ]);
  });

  it('refuses rules the NAS does not accept or could not encrypt', () => {
    const text = JSON.stringify({
      format: 'nas-backup-rules',
      version: 1,
      rules: [{ name: 'Broken' }, 'nothing', backupRule()],
    });
    const items = checkedRules(readRulesFile(text), {
      existing: [],
      checks: [{ ...fine, valid: false }],
      offRanges: [],
      encryptionReady: true,
    });
    expect(items.map((item) => item.name)).toEqual(['Broken', 'Regola senza nome', 'Photos']);
    expect(items.every(refused)).toBe(true);

    const [own, shared] = found(
      [
        encryptedRule('rule', { schedule: null, type: 'rtl' }),
        encryptedRule('default', {
          name: 'Other',
          schedule: null,
          type: 'rtl',
          folders: { origin: '/disk/A', destination: '/backup/A', cloud: null },
        }),
      ],
      { encryptionReady: false },
    );
    expect(own).toEqual(['error Il motore di cifratura non è attivo.']);
    expect(shared).toEqual(['warning Il motore di cifratura non è attivo.']);
  });
});

it('gives the password only to the operation that needs it', () => {
  expect(withPassword(archivedRule(), 'one').operationConfigurations.archive?.password).toBe('one');
  expect(withPassword(encryptedRule('rule'), 'two').operationConfigurations.encrypt?.password).toBe(
    'two',
  );
  expect(
    withPassword(encryptedRule('default'), 'three').operationConfigurations.encrypt,
  ).not.toHaveProperty('password');
});

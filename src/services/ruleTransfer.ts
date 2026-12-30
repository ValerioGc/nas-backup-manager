import {
  describeSchedule,
  minuteOf,
  offAt,
  randomUuid,
  weekdayName,
} from '@valeriogc/nas-base-app';
import { scheduleWeekdays } from '@/composables/usePowerSchedule';
import { locale, messages } from '@/i18n';
import { cloudTarget, isBackupRule, ruleBody } from '@/services/backupRules';
import type { BackupRule, RuleSchedule } from '@/types/backup';
import type {
  ImportCandidate,
  ImportContext,
  ImportIssue,
  ImportPassword,
  RuleCheck,
} from '@/types/transfer';

const FORMAT = 'nas-backup-rules';
const VERSION = 1;
export const MAX_RULES = 200;
export const MAX_FILE_BYTES = 1024 * 1024;

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

/** The rules as a file for this or another NAS, without passwords and keys. */
export function exportedRules(rules: BackupRule[]): string {
  const exported = rules.map((rule) => {
    const body = ruleBody(rule);
    const { archive, encrypt, batchRename } = body.operationConfigurations;
    return {
      ...body,
      // Every import gives a rule an identity of its own.
      id: undefined,
      createdAt: undefined,
      operationConfigurations: {
        batchRename,
        archive: archive && { ...archive, password: '' },
        encrypt: encrypt && { lock: encrypt.lock, key: null },
      },
    };
  });
  return `${JSON.stringify({ format: FORMAT, version: VERSION, rules: exported }, null, 2)}\n`;
}

export function saveRulesFile(rules: BackupRule[]): void {
  const url = URL.createObjectURL(new Blob([exportedRules(rules)], { type: 'application/json' }));
  const link = document.createElement('a');
  link.href = url;
  link.download = `nas-backup-rules-${new Date().toISOString().slice(0, 10)}.json`;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 0);
}

function passwordOf(rule: BackupRule): ImportPassword | null {
  if (rule.operationConfigurations.archive) {
    return 'archive';
  }
  return rule.operationConfigurations.encrypt?.lock === 'rule' ? 'encrypt' : null;
}

function candidate(entry: unknown, key: number): ImportCandidate {
  const named = isRecord(entry) && typeof entry.name === 'string' ? entry.name.trim() : '';
  const name = named.slice(0, 80) || messages[locale.value].transfer.unnamed;
  const complete = isRecord(entry)
    ? { ...entry, id: randomUuid(), createdAt: new Date().toISOString() }
    : null;
  if (!isBackupRule(complete)) {
    return { key, name, rule: null, password: null, issues: [] };
  }
  const rule = ruleBody(complete);
  const { archive, encrypt } = rule.operationConfigurations;
  if (archive) {
    archive.password = '';
  }
  if (encrypt) {
    rule.operationConfigurations.encrypt = { lock: encrypt.lock, key: null };
  }
  return { key, name, rule, password: passwordOf(rule), issues: [] };
}

/** The rules of a file, always as new ones. */
export function readRulesFile(text: string): ImportCandidate[] {
  const errors = messages[locale.value].transfer;
  let content: unknown;
  try {
    content = JSON.parse(text);
  } catch {
    throw new Error(errors.notRules);
  }
  if (!isRecord(content) || content.format !== FORMAT || !Array.isArray(content.rules)) {
    throw new Error(errors.notRules);
  }
  if (content.version !== VERSION) {
    throw new Error(errors.newerFile);
  }
  if (content.rules.length === 0) {
    throw new Error(errors.noRules);
  }
  if (content.rules.length > MAX_RULES) {
    throw new Error(errors.tooMany.replace('{count}', String(MAX_RULES)));
  }
  return content.rules.map((entry, key) => candidate(entry, key));
}

/** Section, time and state of a rule, as the lists of the export and the import show them. */
export function describeRule(rule: BackupRule): string {
  const text = messages[locale.value];
  const parts = [
    rule.schedule
      ? describeSchedule(rule.schedule, locale.value, text.scheduleSummary)
      : text.realTime,
    rule.enabled ? text.ruleOn : text.ruleOff,
  ];
  if (rule.type !== 'rtl') {
    parts.unshift(text.sections[rule.type]);
  }
  return parts.join(' · ');
}

const contains = (outer: string, inner: string) =>
  inner === outer || inner.startsWith(outer.endsWith('/') ? outer : `${outer}/`);
const overlap = (one: string | null, other: string | null) =>
  one !== null && other !== null && (contains(one, other) || contains(other, one));

const target = (rule: BackupRule) =>
  rule.sameDestination ? rule.folders.origin : rule.folders.destination;

/** Whether two schedules can fall at the same moment of the same day. */
function sameMoment(one: RuleSchedule | null, other: RuleSchedule | null): boolean {
  if (!one || !other || one.time !== other.time) {
    return false;
  }
  return (['weekday', 'day', 'month'] as const).every(
    (field) => one[field] === null || other[field] === null || one[field] === other[field],
  );
}

function issuesOf(
  rule: BackupRule,
  check: RuleCheck | undefined,
  others: BackupRule[],
  context: ImportContext,
): ImportIssue[] {
  const text = messages[locale.value].transfer;
  const issues: ImportIssue[] = [];
  const add = (level: ImportIssue['level'], message: string) =>
    issues.push({ level, text: message });
  const sharing = (level: ImportIssue['level'], message: string, found: BackupRule[]) => {
    if (found.length) {
      const names = [...new Set(found.map((other) => other.name))].join(', ');
      add(
        level,
        message.replace('{names}', () => names),
      );
    }
  };

  if (!check?.valid) {
    add('error', text.invalid);
    return issues;
  }
  const encrypt = rule.operationConfigurations.encrypt;
  if (encrypt && !context.encryptionReady) {
    add(encrypt.lock === 'rule' ? 'error' : 'warning', text.encryptionOff);
  }
  sharing(
    'error',
    text.sameCloudFolder,
    others.filter((other) => overlap(rule.folders.cloud, other.folders.cloud)),
  );
  if (others.some((other) => other.name === rule.name)) {
    add('warning', text.sameName);
  }
  sharing(
    'warning',
    text.sameDestination,
    others.filter((other) => overlap(target(rule), target(other))),
  );
  sharing(
    'warning',
    text.sameTime,
    others.filter((other) => sameMoment(rule.schedule, other.schedule)),
  );
  const minute = rule.schedule && minuteOf(rule.schedule.time);
  const off =
    rule.schedule && minute !== null
      ? offAt(context.offRanges, scheduleWeekdays(rule.schedule), minute)
      : [];
  if (off.length) {
    const days = off.map((day) => weekdayName(locale.value, day, 'long')).join(', ');
    add(
      'warning',
      text.off.replace('{time}', rule.schedule?.time ?? '').replace('{days}', () => days),
    );
  }
  if (!check.origin) {
    add('warning', text.missingOrigin);
  }
  if (!check.destination) {
    add('warning', text.missingDestination);
  }
  if (
    rule.folders.cloud !== null &&
    !context.cloudDisks.includes(cloudTarget(rule.folders.cloud).disk)
  ) {
    add('warning', text.missingCloud);
  }
  return issues;
}

export const refused = (item: ImportCandidate) =>
  item.issues.some((issue) => issue.level === 'error');

/** Every rule against those of the NAS and the chosen ones before it in the file. */
export function checkedRules(
  candidates: ImportCandidate[],
  context: ImportContext,
  chosen: number[] = candidates.map((item) => item.key),
): ImportCandidate[] {
  const others = [...context.existing];
  const checks = [...context.checks];
  return candidates.map((item) => {
    const { rule } = item;
    if (!rule) {
      const text = messages[locale.value].transfer.invalid;
      return { ...item, issues: [{ level: 'error', text }] };
    }
    const checked = { ...item, issues: issuesOf(rule, checks.shift(), others, context) };
    if (!refused(checked) && chosen.includes(item.key)) {
      others.push(rule);
    }
    return checked;
  });
}

export function withPassword(rule: BackupRule, password: string): BackupRule {
  const { archive, encrypt } = rule.operationConfigurations;
  return {
    ...rule,
    operationConfigurations: {
      ...rule.operationConfigurations,
      archive: archive && { ...archive, password },
      encrypt: encrypt?.lock === 'rule' ? { ...encrypt, password } : encrypt,
    },
  };
}

import type {
  ArchiveScope,
  BackupRule,
  DuplicateResolution,
  FolderKind,
  FileOperation,
  FileOperationConfigurations,
  LastRun,
  ListedRule,
  OriginFilterAction,
  OriginFilterOperator,
  OriginFilterRule,
  OriginFilterStatus,
  RuleFolders,
  RuleSchedule,
  RunStatus,
  ScheduleFrequency,
  SectionCode,
  SyncMode,
} from '@/types/backup';
import type { RuleCheck } from '@/types/transfer';
import { minuteOf } from '@valeriogc/nas-base-app';
import { locale, messages } from '@/i18n';
import { reach } from '@/services/reach';

const endpoint = 'api/rules';
const folderKinds = new Set<FolderKind>(['origin', 'destination', 'cloud']);
const sectionCodes = new Set<SectionCode>(['scheduled', 'cloud', 'rtl']);
const fileOperations = new Set<FileOperation>(['batchRename', 'archive', 'encrypt']);
const archiveScopes = new Set<ArchiveScope>(['folder', 'files']);
const filterStatuses = new Set<OriginFilterStatus>(['updated', 'created', 'size', 'name']);
const filterActions = new Set<OriginFilterAction>(['include', 'exclude']);
const syncModes = new Set<SyncMode>(['mirror', 'copy']);
const runStatuses = new Set<RunStatus>(['ok', 'failed', 'interrupted']);
const filterOperators = new Set<OriginFilterOperator>(['before', 'after', 'greater', 'less', null]);
const duplicateResolutions = new Set<DuplicateResolution | null>([
  'overwrite',
  'ignore',
  'copy',
  null,
]);
const frequencies = new Set<ScheduleFrequency>(['daily', 'weekly', 'monthly', 'yearly']);

const monthDays = [31, 29, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

/** Last day of a month, February 29th included, or 31 without a month. */
export function lastDayOf(month: number | null): number {
  return monthDays[(month ?? 1) - 1] ?? 31;
}

function failure(
  key: 'invalidAnswer' | 'requestFailed' | 'invalidList' | 'invalidRule',
  status = 0,
) {
  return new Error(messages[locale.value].errors[key].replace('{status}', String(status)));
}

/** A real-time rule without a destination writes into its origin. */
export function requiredFolders(section: SectionCode, sameDestination = false): FolderKind[] {
  if (section === 'cloud') {
    return ['origin', 'cloud'];
  }
  return section === 'rtl' && sameDestination ? ['origin'] : ['origin', 'destination'];
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

/** Accepts `*` or 1 to 32 extensions like `.jpg, .png`, as the backend does. */
export function extensionsValid(value: string): boolean {
  if (value.trim() === '*') {
    return true;
  }

  const parts = value
    .split(',')
    .map((part) => part.trim())
    .filter(Boolean);

  return (
    parts.length > 0 &&
    parts.length <= 32 &&
    parts.every((part) => /^\.[A-Za-z0-9]{1,16}$/.test(part))
  );
}

/** The filter of a rule without others, which takes every file. */
export const everyFile = (): OriginFilterRule => ({
  id: 1,
  action: 'include',
  fileType: '*',
  status: 'name',
  operator: null,
  value: '*',
});

export function takesEveryFile(filter: OriginFilterRule): boolean {
  return (
    filter.action === 'include' &&
    filter.fileType.trim() === '*' &&
    filter.status === 'name' &&
    filter.value.trim() === '*'
  );
}

export function filterComplete(filter: OriginFilterRule): boolean {
  if (!extensionsValid(filter.fileType)) {
    return false;
  }

  switch (filter.status) {
    case 'size': {
      const megabytes = Number(filter.value.trim().replace(',', '.'));
      return filter.value.trim() !== '' && Number.isFinite(megabytes) && megabytes >= 0;
    }
    case 'name':
      return filter.value.trim().length > 0 && filter.value.length <= 255;
    default:
      return filter.value !== '';
  }
}

export function filtersComplete(filters: OriginFilterRule[]): boolean {
  return filters.every(filterComplete);
}

function within(value: number | null, last: number): boolean {
  return value !== null && Number.isInteger(value) && value >= 1 && value <= last;
}

/** The same check of the backend, a valid time and exactly the fields the frequency uses. */
export function scheduleComplete(schedule: RuleSchedule): boolean {
  const { frequency, weekday, day, month } = schedule;
  if (minuteOf(schedule.time) === null) {
    return false;
  }

  switch (frequency) {
    case 'daily':
      return weekday === null && day === null && month === null;
    case 'weekly':
      return within(weekday, 7) && day === null && month === null;
    case 'monthly':
      return weekday === null && within(day, 31) && month === null;
    case 'yearly':
      return weekday === null && within(month, 12) && within(day, lastDayOf(month));
  }
}

function isRuleSchedule(value: unknown): value is RuleSchedule {
  return (
    isRecord(value) &&
    frequencies.has(value.frequency as ScheduleFrequency) &&
    typeof value.time === 'string' &&
    (['weekday', 'day', 'month'] as const).every(
      (field) => value[field] === null || typeof value[field] === 'number',
    ) &&
    scheduleComplete(value as RuleSchedule)
  );
}

function isOriginFilter(value: unknown): value is OriginFilterRule {
  if (!isRecord(value)) {
    return false;
  }

  return (
    typeof value.id === 'number' &&
    Number.isInteger(value.id) &&
    filterActions.has(value.action as OriginFilterAction) &&
    typeof value.fileType === 'string' &&
    filterStatuses.has(value.status as OriginFilterStatus) &&
    filterOperators.has(value.operator as OriginFilterOperator) &&
    typeof value.value === 'string'
  );
}

function isFileOperationConfigurations(value: unknown): value is FileOperationConfigurations {
  if (!isRecord(value)) {
    return false;
  }

  const batchRename = value.batchRename;
  const archive = value.archive;
  const encrypt = value.encrypt;

  return (
    (batchRename === null ||
      (isRecord(batchRename) &&
        typeof batchRename.filename === 'string' &&
        (batchRename.separator === '-' || batchRename.separator === '_') &&
        typeof batchRename.prefix === 'string' &&
        (batchRename.position === 'prefix' || batchRename.position === 'suffix'))) &&
    (archive === null ||
      (isRecord(archive) &&
        typeof archive.archiveName === 'string' &&
        typeof archive.password === 'string' &&
        typeof archive.encryptFileInfo === 'boolean' &&
        typeof archive.verifyArchive === 'boolean' &&
        archiveScopes.has(archive.scope as ArchiveScope) &&
        (archive.maxPartMb === null || typeof archive.maxPartMb === 'number'))) &&
    (encrypt === null ||
      (isRecord(encrypt) &&
        (encrypt.lock === 'default' || encrypt.lock === 'rule') &&
        (encrypt.key === null || typeof encrypt.key === 'string') &&
        (encrypt.password === undefined || typeof encrypt.password === 'string')))
  );
}

function isRuleFolders(value: unknown): value is RuleFolders {
  return (
    isRecord(value) &&
    (['origin', 'destination', 'cloud'] as const).every(
      (kind) => value[kind] === null || typeof value[kind] === 'string',
    )
  );
}

export function isBackupRule(value: unknown): value is BackupRule {
  if (
    !isRecord(value) ||
    typeof value.id !== 'string' ||
    !sectionCodes.has(value.type as SectionCode) ||
    typeof value.name !== 'string' ||
    typeof value.enabled !== 'boolean' ||
    typeof value.createdAt !== 'string' ||
    !isRuleFolders(value.folders) ||
    typeof value.sameDestination !== 'boolean' ||
    !syncModes.has(value.syncMode as SyncMode) ||
    !(value.schedule === null || isRuleSchedule(value.schedule)) ||
    !duplicateResolutions.has(value.duplicateResolution as DuplicateResolution | null) ||
    typeof value.verifyArchivedFiles !== 'boolean' ||
    !Array.isArray(value.filters) ||
    !value.filters.every(isOriginFilter) ||
    !Array.isArray(value.operations) ||
    !value.operations.every((operation) => fileOperations.has(operation as FileOperation)) ||
    new Set(value.operations).size !== value.operations.length ||
    !isFileOperationConfigurations(value.operationConfigurations)
  ) {
    return false;
  }

  const configurations = value.operationConfigurations;
  return (
    (configurations.batchRename === null || value.operations.includes('batchRename')) &&
    (configurations.archive === null || value.operations.includes('archive')) &&
    (configurations.encrypt === null || value.operations.includes('encrypt'))
  );
}

async function responseBody(response: Response): Promise<unknown> {
  const text = await response.text();
  if (!text) {
    return null;
  }

  try {
    return JSON.parse(text) as unknown;
  } catch {
    throw failure('invalidAnswer', response.status);
  }
}

function isLastRun(value: unknown): value is LastRun {
  return (
    isRecord(value) &&
    typeof value.at === 'number' &&
    runStatuses.has(value.status as RunStatus) &&
    (value.message === null || typeof value.message === 'string') &&
    typeof value.undated === 'number'
  );
}

function isFolderKinds(value: unknown): value is FolderKind[] {
  return Array.isArray(value) && value.every((kind) => folderKinds.has(kind as FolderKind));
}

function isListedRule(value: unknown): value is ListedRule {
  if (!isBackupRule(value)) {
    return false;
  }

  const listed: Record<string, unknown> = value;
  return (
    (listed.lastRun === null || isLastRun(listed.lastRun)) &&
    (listed.nextRunAt === null || typeof listed.nextRunAt === 'number') &&
    typeof listed.running === 'boolean' &&
    typeof listed.missingPassword === 'boolean' &&
    isFolderKinds(listed.missingFolders)
  );
}

async function send(path: string, init?: RequestInit): Promise<unknown> {
  const response = await reach(path, init);
  const payload = await responseBody(response);
  if (!response.ok) {
    throw isRecord(payload) && typeof payload.error === 'string'
      ? new Error(payload.error)
      : failure('requestFailed', response.status);
  }

  return payload;
}

const json = (method: string, body: unknown): RequestInit => ({
  method,
  headers: { 'Content-Type': 'application/json' },
  body: JSON.stringify(body),
});

export async function fetchBackupRules(): Promise<ListedRule[]> {
  const payload = await send(endpoint);
  if (!Array.isArray(payload) || !payload.every(isListedRule)) {
    throw failure('invalidList');
  }

  return payload;
}

/** Only what is saved of a rule, without the state a listed one carries. */
export function ruleBody(rule: BackupRule): BackupRule {
  return {
    id: rule.id,
    type: rule.type,
    name: rule.name.trim(),
    enabled: rule.enabled,
    createdAt: rule.createdAt,
    folders: { ...rule.folders },
    sameDestination: rule.sameDestination,
    syncMode: rule.syncMode,
    schedule: rule.schedule ? { ...rule.schedule } : null,
    filters: rule.filters.map((filter) => ({ ...filter })),
    operations: [...rule.operations],
    operationConfigurations: {
      batchRename: rule.operationConfigurations.batchRename
        ? { ...rule.operationConfigurations.batchRename }
        : null,
      archive: rule.operationConfigurations.archive
        ? { ...rule.operationConfigurations.archive }
        : null,
      encrypt: rule.operationConfigurations.encrypt
        ? { ...rule.operationConfigurations.encrypt }
        : null,
    },
    duplicateResolution: rule.duplicateResolution,
    verifyArchivedFiles: rule.verifyArchivedFiles,
  };
}

export async function saveBackupRule(rule: BackupRule, existing = false): Promise<BackupRule> {
  const payload = await send(
    existing ? `${endpoint}/${encodeURIComponent(rule.id)}` : endpoint,
    json(existing ? 'PUT' : 'POST', ruleBody(rule)),
  );

  if (!isBackupRule(payload)) {
    throw failure('invalidRule');
  }

  return payload;
}

function isRuleCheck(value: unknown): value is RuleCheck {
  return isRecord(value) && typeof value.valid === 'boolean' && isFolderKinds(value.missing);
}

/** Whether the NAS accepts each rule and holds its folders, without saving anything. */
export async function checkBackupRules(rules: BackupRule[]): Promise<RuleCheck[]> {
  const payload = await send(`${endpoint}/check`, json('POST', rules.map(ruleBody)));
  if (!Array.isArray(payload) || payload.length !== rules.length || !payload.every(isRuleCheck)) {
    throw failure('invalidList');
  }

  return payload;
}

/** Adds the rules of a file. Answers for each the reason the NAS refused it, null when added. */
export async function importBackupRules(rules: BackupRule[]): Promise<(string | null)[]> {
  const payload = await send(`${endpoint}/import`, json('POST', rules.map(ruleBody)));
  if (
    !Array.isArray(payload) ||
    payload.length !== rules.length ||
    !payload.every((reason) => reason === null || typeof reason === 'string')
  ) {
    throw failure('invalidList');
  }

  return payload;
}

const ruleAddress = (id: string, action = '') =>
  `${endpoint}/${encodeURIComponent(id)}` + (action ? '/' + action : '');

/** Deletes a rule, and its own encryption key too when the password of that key comes along. */
export async function deleteBackupRule(id: string, keyPassword = ''): Promise<void> {
  await send(ruleAddress(id), keyPassword ? json('DELETE', { keyPassword }) : { method: 'DELETE' });
}

export async function changeRulePassword(id: string, current: string, next: string): Promise<void> {
  await send(ruleAddress(id, 'encryption/password'), json('POST', { current, new: next }));
}

export function hasOwnKey(rule: BackupRule): boolean {
  const encrypt = rule.operationConfigurations.encrypt;
  return encrypt?.lock === 'rule' && encrypt.key !== null;
}

export async function switchBackupRule(id: string, enabled: boolean): Promise<void> {
  await send(ruleAddress(id), json('PATCH', { enabled }));
}

export async function runBackupRule(id: string): Promise<void> {
  await send(ruleAddress(id, 'run'), { method: 'POST' });
}

export async function stopBackupRule(id: string): Promise<void> {
  await send(ruleAddress(id, 'stop'), { method: 'POST' });
}

export function isRealTime(rule: Pick<BackupRule, 'type' | 'schedule'>): boolean {
  return rule.type === 'rtl' || (rule.type === 'cloud' && rule.schedule === null);
}

/** Splits `/<cloud disk id>/Backup/Photos` into the disk and the folder in it. */
export function cloudTarget(path: string | null): { disk: string; folder: string } {
  const [disk = '', ...folder] = path?.split('/').slice(1) ?? [];
  return { disk, folder: folder.join('/') };
}

/** The path of a folder of a cloud disk, null until both are there and the folder is valid. */
export function cloudPath(disk: string, folder: string): string | null {
  const parts = folder
    .split('/')
    .map((part) => part.trim())
    .filter(Boolean);
  const valid = parts.length > 0 && parts.every((part) => part !== '.' && part !== '..');
  return disk && valid ? `/${disk}/${parts.join('/')}` : null;
}

/** Whether rules can encrypt their copies, false when the backend cannot tell. */
export async function readEncryptionReady(): Promise<boolean> {
  try {
    const payload = await send('api/encryption');
    return isRecord(payload) && payload.ready === true;
  } catch {
    return false;
  }
}

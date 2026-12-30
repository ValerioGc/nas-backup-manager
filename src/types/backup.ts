export type SectionCode = 'scheduled' | 'cloud' | 'rtl';

export type ListColumn = { key: string; label: string };

export type FolderKind = 'origin' | 'destination' | 'cloud';
export type RuleFolders = Record<FolderKind, string | null>;

export type SyncMode = 'mirror' | 'copy';

export type NewBackupRule = {
  type: SectionCode;
  name: string;
  enabled: boolean;
  folders: RuleFolders;
  sameDestination: boolean;
  syncMode: SyncMode;
  schedule: RuleSchedule | null;
  filters: OriginFilterRule[];
  operations: FileOperation[];
  operationConfigurations: FileOperationConfigurations;
  duplicateResolution: DuplicateResolution | null;
  verifyArchivedFiles: boolean;
};

export type ScheduleFrequency = 'daily' | 'weekly' | 'monthly' | 'yearly';

/**
 * `time` is `HH:MM` in NAS local time, `weekday` goes from 1 for Monday to 7. Fields the frequency
 * does not use are null.
 */
export type RuleSchedule = {
  frequency: ScheduleFrequency;
  time: string;
  weekday: number | null;
  day: number | null;
  month: number | null;
};

export type DuplicateResolution = 'overwrite' | 'ignore' | 'copy';
export type FileOperation = 'batchRename' | 'archive' | 'encrypt';

export type BatchRenameConfiguration = {
  filename: string;
  separator: '-' | '_';
  prefix: string;
  position: 'prefix' | 'suffix';
};

/** One archive with the whole folder or one for each file. */
export type ArchiveScope = 'folder' | 'files';

export type ArchiveConfiguration = {
  archiveName: string;
  password: string;
  encryptFileInfo: boolean;
  verifyArchive: boolean;
  scope: ArchiveScope;
  /** Decimal megabytes over which the archive is divided, null for an archive never divided. */
  maxPartMb: number | null;
};

export type CryptConfiguration = {
  lock: 'default' | 'rule';
  /** Key of the rule in the encryption engine, set by the backend once it exists. */
  key: string | null;
  /** Password of a new key of the rule, sent once and never read back. */
  password?: string;
  /** Password of the saved key of the rule, sent to remove it when moving to the default one. */
  forget?: string;
};

export type FileOperationConfigurations = {
  batchRename: BatchRenameConfiguration | null;
  archive: ArchiveConfiguration | null;
  encrypt: CryptConfiguration | null;
};

export type StepId =
  'folders' | 'schedule' | 'filtering' | 'operations' | 'destination' | 'summary';

/** Rule as the form edits it, always with a schedule to fill. */
export type RuleForm = Omit<NewBackupRule, 'type' | 'enabled' | 'schedule'> & {
  schedule: RuleSchedule;
  realTime: boolean;
};

export type BackupRule = NewBackupRule & {
  id: string;
  createdAt: string;
};

export type RunStatus = 'ok' | 'failed' | 'interrupted';

/** Outcome of the last run of a rule, with `at` in Unix milliseconds. */
export type LastRun = {
  at: number;
  status: RunStatus;
  message: string | null;
  /** Photos that kept their name because they have no dates. */
  undated: number;
};

/** Never with its passwords. The next run is in Unix milliseconds. */
export type ListedRule = BackupRule & {
  lastRun: LastRun | null;
  nextRunAt: number | null;
  running: boolean;
  /** Imported without its password, it stays off until the password is entered. */
  missingPassword: boolean;
  /** Imported without these folders, it stays off until they are there or others are chosen. */
  missingFolders: FolderKind[];
};

export type OriginFilterStatus = 'updated' | 'created' | 'size' | 'name';
export type OriginFilterOperator = 'before' | 'after' | 'greater' | 'less' | null;

export type OriginFilterAction = 'include' | 'exclude';

export type OriginFilterRule = {
  id: number;
  action: OriginFilterAction;
  fileType: string;
  status: OriginFilterStatus;
  operator: OriginFilterOperator;
  value: string;
};

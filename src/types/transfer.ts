import type { MinuteRange } from '@valeriogc/nas-base-app';
import type { BackupRule, FolderKind } from './backup';

/** What the backend finds of a rule on this NAS. */
export type RuleCheck = {
  valid: boolean;
  /** Folders the NAS does not have, without which the rule comes in turned off. */
  missing: FolderKind[];
};

export type ImportIssue = { level: 'error' | 'warning'; text: string };

export type ImportPassword = 'archive' | 'encrypt';

export type ImportCandidate = {
  key: number;
  name: string;
  /** Null for an entry of the file that is not a rule. */
  rule: BackupRule | null;
  password: ImportPassword | null;
  issues: ImportIssue[];
};

/** A rule in the lists of the export and the import. */
export type Choice = {
  key: number;
  name: string;
  detail: string;
  disabled?: boolean;
};

/** The NAS the rules are checked against. */
export type ImportContext = {
  existing: BackupRule[];
  checks: RuleCheck[];
  offRanges: MinuteRange[][];
  encryptionReady: boolean;
};

import type { MinuteRange } from '@valeriogc/nas-base-app';
import type { BackupRule } from './backup';

/** What the backend finds of a rule on this NAS. */
export type RuleCheck = {
  valid: boolean;
  origin: boolean;
  destination: boolean;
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

/** The NAS the rules are checked against. */
export type ImportContext = {
  existing: BackupRule[];
  checks: RuleCheck[];
  offRanges: MinuteRange[][];
  cloudDisks: string[];
  encryptionReady: boolean;
};

import type { BackupRule } from '@/types/backup';

export function backupRule(changes: Partial<BackupRule> = {}): BackupRule {
  return {
    id: 'photos',
    type: 'scheduled',
    name: 'Photos',
    enabled: true,
    createdAt: '2026-12-01T10:00:00.000Z',
    folders: { origin: '/disk/Photos', destination: '/backup/Photos', cloud: null },
    sameDestination: false,
    syncMode: 'copy',
    schedule: { frequency: 'daily', time: '02:00', weekday: null, day: null, month: null },
    filters: [
      { id: 1, action: 'include', fileType: '*', status: 'name', operator: null, value: '*' },
    ],
    operations: [],
    operationConfigurations: { batchRename: null, archive: null, encrypt: null },
    duplicateResolution: 'ignore',
    verifyArchivedFiles: false,
    ...changes,
  };
}

export const archivedRule = (changes: Partial<BackupRule> = {}) =>
  backupRule({
    operations: ['archive'],
    operationConfigurations: {
      batchRename: null,
      archive: {
        archiveName: 'photos',
        password: 'archive-secret',
        encryptFileInfo: true,
        verifyArchive: true,
        scope: 'folder',
        maxPartMb: null,
      },
      encrypt: null,
    },
    ...changes,
  });

export const encryptedRule = (lock: 'default' | 'rule', changes: Partial<BackupRule> = {}) =>
  backupRule({
    operations: ['encrypt'],
    operationConfigurations: {
      batchRename: null,
      archive: null,
      encrypt: { lock, key: lock === 'rule' ? 'rule-key-1' : null },
    },
    ...changes,
  });

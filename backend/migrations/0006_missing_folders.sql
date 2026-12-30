-- Imported without a folder or a disk this NAS has, the rule stays off until they are there.
ALTER TABLE backup_rules ADD COLUMN folders_missing INTEGER NOT NULL DEFAULT 0;

-- The copy of a file on the cloud disk, NULL for one on a disk of the NAS.
ALTER TABLE rule_files ADD COLUMN cloud_id TEXT;
-- The folder of the rule on the cloud disk. Another one means the old copies are gone.
ALTER TABLE backup_rules ADD COLUMN cloud_folder TEXT;

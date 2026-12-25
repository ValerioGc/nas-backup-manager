-- When the copies of a cloud rule were last compared with the cloud disk, in Unix milliseconds.
ALTER TABLE backup_rules ADD COLUMN cloud_checked_at INTEGER;

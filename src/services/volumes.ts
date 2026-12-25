import type { CloudDisk, ReadableFolder, VolumeName } from '@/types/nas';

function isVolumeName(value: unknown): value is VolumeName {
  return (
    typeof value === 'object' &&
    value !== null &&
    typeof (value as VolumeName).id === 'string' &&
    typeof (value as VolumeName).name === 'string'
  );
}

export async function fetchVolumeNames(): Promise<VolumeName[]> {
  try {
    const response = await fetch('api/volumes');
    const names: unknown = response.ok ? await response.json() : [];
    return Array.isArray(names) ? names.filter(isVolumeName) : [];
  } catch {
    return [];
  }
}

function isCloudDisk(value: unknown): value is CloudDisk {
  return isVolumeName(value) && typeof (value as unknown as CloudDisk).connected === 'boolean';
}

/** The cloud disks connected in the disk manager, none when they cannot be read. */
export async function fetchCloudDisks(): Promise<CloudDisk[]> {
  try {
    const response = await fetch('api/cloud');
    const answer: unknown = response.ok ? await response.json() : null;
    const disks = (answer as { disks?: unknown } | null)?.disks;
    return Array.isArray(disks) ? disks.filter(isCloudDisk) : [];
  } catch {
    return [];
  }
}

/** Splits `/<disk id>/Photos/2026` into the disk name and `Photos/2026`, or keeps a path on an unknown disk. */
export function readableFolder(path: string, names: VolumeName[]): ReadableFolder {
  const [first = '', ...rest] = path.split('/').filter(Boolean);
  const volume = names.find((item) => item.id === first);
  return volume
    ? { disk: volume.name, path: rest.join('/') }
    : { disk: null, path: [first, ...rest].filter(Boolean).join('/') };
}

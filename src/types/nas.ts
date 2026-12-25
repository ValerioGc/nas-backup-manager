export type CloudDisk = { id: string; name: string; connected: boolean };

export type VolumeName = { id: string; name: string };

export type ReadableFolder = { disk: string | null; path: string };

export type PowerState = 'loading' | 'unavailable' | 'alwaysOn' | 'ready';

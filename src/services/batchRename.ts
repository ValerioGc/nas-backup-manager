import type { BatchRenameConfiguration } from '@/types/backup';

/** The dates of a photo the added text may hold, with a sample of how they are written. */
export const photoDates = [
  { id: 'takenDate', placeholder: '{date}', sample: '2026-03-15' },
  { id: 'takenTime', placeholder: '{time}', sample: '18-30-05' },
  { id: 'modifiedDate', placeholder: '{modified-date}', sample: '2026-04-02' },
  { id: 'modifiedTime', placeholder: '{modified-time}', sample: '09-15-40' },
] as const;

export const usesPhotoDates = (text: string) =>
  photoDates.some(({ placeholder }) => text.includes(placeholder));

/** The name a file would get, as the backend builds it. */
export function renamedExample(rename: BatchRenameConfiguration): string {
  const { filename, separator, position } = rename;
  const text = photoDates.reduce(
    (added, { placeholder, sample }) => added.replaceAll(placeholder, sample),
    rename.prefix.trim(),
  );
  if (!text) {
    return filename;
  }
  if (position === 'prefix') {
    return `${text}${separator}${filename}`;
  }
  const dot = filename.lastIndexOf('.');
  return dot > 0
    ? `${filename.slice(0, dot)}${separator}${text}${filename.slice(dot)}`
    : `${filename}${separator}${text}`;
}

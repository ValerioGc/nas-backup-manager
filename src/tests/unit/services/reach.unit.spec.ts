import { afterEach, expect, it, vi } from 'vitest';
import { setLocale } from '@/i18n';
import { reach } from '@/services/reach';

afterEach(() => vi.unstubAllGlobals());

it('says in the language of the app that the NAS does not answer', async () => {
  vi.stubGlobal('fetch', vi.fn().mockRejectedValue(new TypeError('Failed to fetch')));
  setLocale('it');
  await expect(reach('api/state')).rejects.toThrow('Il NAS non risponde.');
  setLocale('en');
  await expect(reach('api/state')).rejects.toThrow('The NAS does not answer.');
});

it('gives back an answer and leaves a request given up as it is', async () => {
  const answer = new Response('ok');
  const aborted = new DOMException('aborted', 'AbortError');
  vi.stubGlobal('fetch', vi.fn().mockResolvedValueOnce(answer).mockRejectedValueOnce(aborted));
  expect(await reach('api/state')).toBe(answer);
  await expect(reach('api/state')).rejects.toBe(aborted);
});

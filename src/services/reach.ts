import { locale, messages } from '@/i18n';

/** A `fetch` that says in the language of the app that the NAS does not answer. */
export async function reach(input: string, init?: RequestInit): Promise<Response> {
  try {
    return await fetch(input, init);
  } catch (cause) {
    if ((cause as { name?: string } | null)?.name === 'AbortError') {
      throw cause;
    }
    throw new Error(messages[locale.value].nasUnreachable, { cause });
  }
}

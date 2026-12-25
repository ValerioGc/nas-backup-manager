import { flushPromises, type VueWrapper } from '@vue/test-utils';
import { vi } from 'vitest';
import { pickNasFolder } from '@/services/nasShell';
import type { CloudDisk } from '@/types/nas';

export function answerPickers() {
  let picked = 0;
  vi.mocked(pickNasFolder).mockImplementation(async () => {
    picked += 1;
    return { files: [{ name: `Folder ${picked}`, path: `/Folder ${picked}` }], cancelled: false };
  });
}

export async function chooseFolders(wrapper: VueWrapper, name = 'Rule') {
  await flushPromises();
  const field = wrapper.find('[data-testid="rule_name"]');
  if (field.exists()) {
    await field.setValue(name);
  }
  for (const button of wrapper.findAll('.folder_card button')) {
    await button.trigger('click');
    await flushPromises();
  }
}

/** Answers the request of the cloud disks, and leaves the other ones without an answer. */
export function answerCloudDisks(disks: CloudDisk[]) {
  vi.stubGlobal(
    'fetch',
    vi.fn(async (path: string) =>
      path === 'api/cloud'
        ? new Response(JSON.stringify({ disks }))
        : new Response('', { status: 503 }),
    ),
  );
}

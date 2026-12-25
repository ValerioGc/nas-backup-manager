import { readonly, ref } from 'vue';
import { fetchCloudDisks } from '@/services/volumes';
import type { CloudDisk } from '@/types/nas';

const disks = ref<CloudDisk[] | null>(null);

/** The cloud disks, null until they are read. They are read again at every visit of the section. */
export function useCloudDisks() {
  async function load() {
    disks.value = await fetchCloudDisks();
  }

  return { disks: readonly(disks), load };
}

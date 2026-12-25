<script setup lang="ts">

import { computed, onMounted, ref, watch } from 'vue';
import { useI18n } from '@/i18n';
import { useCloudDisks } from '@/composables/useCloudDisks';
import { cloudPath, cloudTarget } from '@/services/backupRules';

/** Disk and folder of a cloud backup as one path, null until both are valid. */
const path = defineModel<string | null>({ required: true });

const { t } = useI18n();
const { disks, load } = useCloudDisks();
const target = cloudTarget(path.value);
const disk = ref(target.disk);
const folder = ref(target.folder);

/** The saved disk stays in the list when it is no longer connected, so it is not changed unseen. */
const choices = computed(() => {
  const known = disks.value ?? [];
  const missing = target.disk && !known.some((item) => item.id === target.disk);
  return missing ? [...known, { id: target.disk, name: t.value.cloudDisks.missing }] : known;
});

onMounted(load);
watch(
  choices,
  ([first]) => {
    if (!disk.value && first) {
      disk.value = first.id;
    }
  },
  { immediate: true },
);
watch([disk, folder], () => {
  path.value = cloudPath(disk.value, folder.value);
});

</script>

<template>
  <div class="cloud_fields">
    <label class="cloud_label">
      {{ t.cloudDisks.disk }}
      <select v-model="disk" class="cloud_input" name="cloud_disk" data-testid="cloud_disk">
        <option v-for="item in choices" :key="item.id" :value="item.id">{{ item.name }}</option>
      </select>
    </label>
    <label class="cloud_label">
      {{ t.cloudDisks.folder }}
      <input
        v-model="folder"
        class="cloud_input"
        name="cloud_folder"
        type="text"
        maxlength="200"
        autocomplete="off"
        required
        :placeholder="t.cloudDisks.folderPlaceholder"
        data-testid="cloud_folder"
      />
    </label>
  </div>
</template>

<style scoped lang="scss">

.cloud_fields {
  display: grid;
  gap: 14px;
}

.cloud_label {
  @extend %field_label;
}

.cloud_input {
  @extend %field_control;
  font-weight: 400;
}

</style>

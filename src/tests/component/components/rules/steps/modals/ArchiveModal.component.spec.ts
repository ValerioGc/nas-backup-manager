import { expect, it } from 'vitest';
import { mount } from '@vue/test-utils';
import ArchiveModal from '@/components/rules/steps/modals/ArchiveModal.vue';
import type { ArchiveConfiguration } from '@/types/backup';

it('configures an archive with metadata encryption and final verification', async () => {
  const wrapper = mount(ArchiveModal);

  expect(wrapper.find('#archive-name').exists()).toBe(true);
  expect(wrapper.findAll('input[type="checkbox"]')).toHaveLength(3);

  await wrapper.get('#archive-name').setValue('daily');
  await wrapper.get('#operation-password').setValue('secret');
  await wrapper.get('#operation-password-confirmation').setValue('secret');
  await wrapper.get('[data-testid="encrypt_file_info"]').setValue(true);
  await wrapper.get('[data-testid="verify_archive"]').setValue(true);
  await wrapper.get('form').trigger('submit');

  expect(wrapper.emitted('save')?.[0]?.[0]).toEqual({
    archiveName: 'daily',
    password: 'secret',
    encryptFileInfo: true,
    verifyArchive: true,
    scope: 'folder',
    maxPartMb: null,
  });
});

const saved: ArchiveConfiguration = {
  archiveName: 'daily',
  password: '',
  encryptFileInfo: false,
  verifyArchive: false,
  scope: 'folder',
  maxPartMb: null,
};

const mountSaved = (changes: Partial<ArchiveConfiguration> = {}) =>
  mount(ArchiveModal, {
    props: { initialValue: { ...saved, ...changes }, keepPassword: true },
  });

it('divides the archive over the maximum size, in megabytes or gigabytes', async () => {
  const wrapper = mountSaved();
  const size = () => wrapper.get<HTMLInputElement>('[data-testid="archive_part_size"]');
  const submit = async () => {
    await wrapper.get('form').trigger('submit');
    return wrapper.emitted<[ArchiveConfiguration]>('save')!.at(-1)![0].maxPartMb;
  };

  expect(wrapper.find('[data-testid="archive_part_size"]').exists()).toBe(false);
  await wrapper.get('[data-testid="split_archive"]').setValue(true);
  expect(size().element.value).toBe('4');
  expect(await submit()).toBe(4000);
  await wrapper.get('[data-testid="archive_part_size_increase"]').trigger('click');
  expect(await submit()).toBe(5000);

  const unit = wrapper.get('[data-testid="archive_part_unit"]');
  await unit.setValue('MB');
  expect(size().element.value).toBe('5000');
  await size().setValue('700');
  expect(await submit()).toBe(700);
  await unit.setValue('GB');
  expect(size().element.value).toBe('1');

  await wrapper.get('[data-testid="split_archive"]').setValue(false);
  expect(await submit()).toBeNull();
});

it('opens again with the saved size', () => {
  const size = (maxPartMb: number) => {
    const wrapper = mountSaved({ maxPartMb });
    return [
      wrapper.get<HTMLInputElement>('[data-testid="archive_part_size"]').element.value,
      wrapper.get<HTMLSelectElement>('[data-testid="archive_part_unit"]').element.value,
    ];
  };
  expect(size(700)).toEqual(['700', 'MB']);
  expect(size(25_000)).toEqual(['25', 'GB']);
});

it('encrypts the single files without a name, divided when they are large', async () => {
  const wrapper = mountSaved({ archiveName: '', maxPartMb: 700 });
  expect(wrapper.get('button[type="submit"]').attributes('disabled')).toBeDefined();
  await wrapper.get('#archive-scope').setValue('files');
  expect(wrapper.find('#archive-name').exists()).toBe(false);
  expect(wrapper.find('[data-testid="encrypt_file_info"]').exists()).toBe(false);
  await wrapper.get('form').trigger('submit');
  expect(wrapper.emitted('save')?.[0]?.[0]).toMatchObject({ scope: 'files', maxPartMb: 700 });
});

it('shows each password from its own field', async () => {
  const wrapper = mountSaved();
  expect(wrapper.get('#operation-password').attributes('required')).toBeUndefined();
  expect(wrapper.get('#operation-password').attributes('autocomplete')).toBe('new-password');
  const toggle = wrapper.get('[data-testid="operation-password-toggle"]');
  expect(toggle.attributes('aria-label')).toBe('Mostra password');
  await toggle.trigger('click');
  expect(toggle.attributes('aria-label')).toBe('Nascondi password');
  expect(toggle.attributes('aria-pressed')).toBe('true');
  expect(wrapper.get('#operation-password').attributes('type')).toBe('text');
  expect(wrapper.get('#operation-password-confirmation').attributes('type')).toBe('password');
  expect(wrapper.emitted('save')).toBeUndefined();
});

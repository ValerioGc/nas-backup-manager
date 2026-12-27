import { expect, it } from 'vitest';
import { mount } from '@vue/test-utils';
import BatchRenameModal from '@/components/rules/steps/modals/BatchRenameModal.vue';

it('previews and saves the configured batch rename', async () => {
  const wrapper = mount(BatchRenameModal, { props: { initialValue: null } });

  await wrapper.get('#rename-filename').setValue('report.csv');
  await wrapper.get('#rename-prefix').setValue('2026');
  await wrapper.get('#rename-separator').setValue('_');
  await wrapper.get('#rename-position').setValue('suffix');

  expect(wrapper.find('.rename_preview code').text()).toBe('report_2026.csv');

  await wrapper.get('form').trigger('submit');
  expect(wrapper.emitted('save')?.[0]?.[0]).toEqual({
    filename: 'report.csv',
    separator: '_',
    prefix: '2026',
    position: 'suffix',
  });
});

it('writes the dates of the photos where the cursor is and previews them', async () => {
  const wrapper = mount(BatchRenameModal, {
    props: {
      initialValue: { filename: 'IMG_1.jpg', separator: '_', prefix: 'NAS', position: 'prefix' },
    },
    attachTo: document.body,
  });
  const text = wrapper.get<HTMLInputElement>('#rename-prefix');
  expect(wrapper.find('.photo_hint').exists()).toBe(false);
  text.element.setSelectionRange(0, 0);
  await wrapper.get('[data-testid="rename_takenDate"]').trigger('click');
  await wrapper.get('[data-testid="rename_modifiedTime"]').trigger('click');

  expect(text.element.value).toBe('{date}{modified-time}NAS');
  expect(wrapper.find('.photo_hint').exists()).toBe(true);
  expect(wrapper.get('.rename_preview code').text()).toBe('2026-03-1509-15-40NAS_IMG_1.jpg');
  await wrapper.get('form').trigger('submit');
  expect(wrapper.emitted('save')?.[0]?.[0]).toMatchObject({ prefix: '{date}{modified-time}NAS' });
  wrapper.unmount();
});

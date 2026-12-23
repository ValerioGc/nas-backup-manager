import { expect, it } from 'vitest';
import { mount } from '@vue/test-utils';
import DeleteRuleDialog from '@/components/rules/DeleteRuleDialog.vue';

const submit = () => 'button[type="submit"]';

it('deletes the rule and keeps its key by default', async () => {
  const wrapper = mount(DeleteRuleDialog, {
    props: { message: 'La regola Foto verrà eliminata.' },
  });

  expect(wrapper.get('h2').text()).toBe('Eliminare la regola?');
  expect(wrapper.text()).toContain('La regola Foto verrà eliminata.');
  expect(wrapper.get(submit()).text()).toBe('Elimina');
  expect(wrapper.find('#rule-delete-key-password').exists()).toBe(false);
  await wrapper.get('form').trigger('submit');

  expect(wrapper.emitted('confirm')?.[0]).toEqual(['']);
});

it('asks for the password of the key before removing it with the rule', async () => {
  const wrapper = mount(DeleteRuleDialog, {
    props: { message: 'La regola Foto verrà eliminata.' },
  });

  await wrapper.get('[data-testid="rule_delete_key"]').setValue(true);
  expect(wrapper.get(submit()).attributes('disabled')).toBeDefined();
  expect(wrapper.text()).toContain('Le copie cifrate restano nella destinazione');
  await wrapper.get('#rule-delete-key-password').setValue('the rule password');
  await wrapper.get('form').trigger('submit');

  expect(wrapper.emitted('confirm')?.[0]).toEqual(['the rule password']);
});

it('closes without deleting', async () => {
  const wrapper = mount(DeleteRuleDialog, {
    props: { message: 'La regola Foto verrà eliminata.' },
  });

  await wrapper.get('button[type="button"]').trigger('click');

  expect(wrapper.emitted('cancel')).toHaveLength(1);
  expect(wrapper.emitted('confirm')).toBeUndefined();
});

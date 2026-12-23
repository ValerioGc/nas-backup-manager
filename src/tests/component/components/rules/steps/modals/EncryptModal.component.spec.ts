import { beforeEach, expect, it, vi } from 'vitest';
import { flushPromises, mount } from '@vue/test-utils';
import EncryptModal from '@/components/rules/steps/modals/EncryptModal.vue';
import { changeRulePassword } from '@/services/backupRules';

vi.mock('@/services/backupRules', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/services/backupRules')>()),
  changeRulePassword: vi.fn().mockResolvedValue(undefined),
}));

beforeEach(() => vi.clearAllMocks());

const withKey = { lock: 'rule' as const, key: 'bphotos-1', password: '' };

const submit = () => 'button[type="submit"]';

it('asks for a password of the rule of at least 14 characters, typed twice', async () => {
  const wrapper = mount(EncryptModal);

  await wrapper.get('[data-testid="encrypt_use_default"]').setValue(false);
  expect(wrapper.get(submit()).attributes('disabled')).toBeDefined();

  await wrapper.get('#encrypt-password').setValue('too short');
  expect(wrapper.get('[role="alert"]').text()).toBe('La password richiede almeno 14 caratteri.');

  await wrapper.get('#encrypt-password').setValue('a long rule password');
  await wrapper.get('#encrypt-password-confirmation').setValue('another password');
  expect(wrapper.get('[role="alert"]').text()).toBe('Le password non corrispondono.');
  expect(wrapper.get(submit()).attributes('disabled')).toBeDefined();

  await wrapper.get('#encrypt-password-confirmation').setValue('a long rule password');
  await wrapper.get('[data-testid="encrypt_show_password"]').trigger('click');
  expect(wrapper.get('#encrypt-password').attributes('type')).toBe('text');
  await wrapper.get('form').trigger('submit');

  expect(wrapper.emitted('save')?.[0]?.[0]).toEqual({
    lock: 'rule',
    key: null,
    password: 'a long rule password',
  });
});

it('keeps the key of a rule and can move it back to the default password', async () => {
  const wrapper = mount(EncryptModal, { props: { initialValue: withKey } });

  expect(wrapper.text()).toContain('La regola ha una propria password.');
  expect(wrapper.find('[data-testid="encrypt_change_password"]').exists()).toBe(false);
  expect(wrapper.find('#encrypt-password').exists()).toBe(false);
  await wrapper.get('form').trigger('submit');
  expect(wrapper.emitted('save')?.[0]?.[0]).toEqual({
    lock: 'rule',
    key: 'bphotos-1',
    password: '',
  });

  await wrapper.get('[data-testid="encrypt_use_default"]').setValue(true);
  await wrapper.get('form').trigger('submit');
  expect(wrapper.emitted('save')?.[1]?.[0]).toEqual({
    lock: 'default',
    key: 'bphotos-1',
    password: '',
  });
});

it('removes the key of the rule with its password when moving to the default password', async () => {
  const wrapper = mount(EncryptModal, { props: { initialValue: withKey } });

  await wrapper.get('[data-testid="encrypt_use_default"]').setValue(true);
  expect(wrapper.text()).toContain('Alla prossima esecuzione le copie vengono cifrate di nuovo');
  await wrapper.get('[data-testid="encrypt_forget_key"]').setValue(true);
  expect(wrapper.get('button[type="submit"]').attributes('disabled')).toBeDefined();
  await wrapper.get('#encrypt-forget-password').setValue('the rule password');
  await wrapper.get('form').trigger('submit');
  expect(wrapper.emitted('save')?.[0]?.[0]).toEqual({
    lock: 'default',
    key: 'bphotos-1',
    password: '',
    forget: 'the rule password',
  });
});

it('opens again with the removal of the key still chosen', () => {
  const wrapper = mount(EncryptModal, {
    props: {
      initialValue: { lock: 'default', key: 'bphotos-1', password: '', forget: 'kept password' },
    },
  });

  expect(wrapper.get<HTMLInputElement>('#encrypt-forget-password').element.value).toBe(
    'kept password',
  );
});

it('changes the password of a saved rule at once', async () => {
  const wrapper = mount(EncryptModal, { props: { initialValue: withKey, ruleId: 'photos' } });

  await wrapper.get('[data-testid="encrypt_change_password"]').trigger('click');
  const apply = () => wrapper.get('[data-testid="encrypt_apply_password"]');
  expect(apply().attributes('disabled')).toBeDefined();
  await wrapper.get('#encrypt-current-password').setValue('the old password');
  await wrapper.get('#encrypt-new-password').setValue('short');
  expect(wrapper.get('[role="alert"]').text()).toBe('La password richiede almeno 14 caratteri.');
  await wrapper.get('#encrypt-new-password').setValue('a long new password');
  await wrapper.get('#encrypt-new-password-confirmation').setValue('another password');
  expect(wrapper.get('[role="alert"]').text()).toBe('Le password non corrispondono.');
  await wrapper.get('#encrypt-new-password-confirmation').setValue('a long new password');
  await apply().trigger('click');
  await flushPromises();

  expect(changeRulePassword).toHaveBeenCalledWith(
    'photos',
    'the old password',
    'a long new password',
  );
  expect(wrapper.get('[role="status"]').text()).toContain('Password della regola aggiornata.');
  expect(wrapper.find('#encrypt-current-password').exists()).toBe(false);
  expect(wrapper.emitted('save')).toBeUndefined();
});

it('says why the password of a rule did not change', async () => {
  vi.mocked(changeRulePassword).mockRejectedValueOnce(
    new Error('The password of the encryption is wrong.'),
  );
  const wrapper = mount(EncryptModal, { props: { initialValue: withKey, ruleId: 'photos' } });

  await wrapper.get('[data-testid="encrypt_change_password"]').trigger('click');
  await wrapper.get('#encrypt-current-password').setValue('wrong password');
  await wrapper.get('#encrypt-new-password').setValue('a long new password');
  await wrapper.get('#encrypt-new-password-confirmation').setValue('a long new password');
  await wrapper.get('[data-testid="encrypt_apply_password"]').trigger('click');
  await flushPromises();

  expect(wrapper.get('[role="alert"]').text()).toBe('The password of the encryption is wrong.');
  expect(wrapper.find('[role="status"]').exists()).toBe(false);
  expect(wrapper.find('#encrypt-current-password').exists()).toBe(true);
});

import { beforeEach, expect, it, vi } from 'vitest';
import { flushPromises, mount } from '@vue/test-utils';
import FileOperationsStep from '@/components/rules/steps/FileOperationsStep.vue';
import { readEncryptionReady } from '@/services/backupRules';
import type { FileOperation, FileOperationConfigurations } from '@/types/backup';

vi.mock('@/services/backupRules', async (importOriginal) => ({
  ...(await importOriginal<typeof import('@/services/backupRules')>()),
  readEncryptionReady: vi.fn(),
}));

beforeEach(() => {
  vi.mocked(readEncryptionReady).mockResolvedValue(true);
});

const empty: FileOperationConfigurations = { batchRename: null, archive: null, encrypt: null };

async function mountStep(
  operations: FileOperation[],
  configurations: FileOperationConfigurations = empty,
  required = false,
) {
  const wrapper = mount(FileOperationsStep, { props: { operations, configurations, required } });
  await flushPromises();
  return wrapper;
}

it('selects an operation only after its required settings are saved', async () => {
  const wrapper = mount(FileOperationsStep, {
    props: {
      operations: [],
      configurations: { batchRename: null, archive: null, encrypt: null },
    },
  });
  const cards = wrapper.findAll('.operation_card');

  expect(cards).toHaveLength(4);
  expect(cards.some((card) => card.attributes('aria-pressed') === 'true')).toBe(false);
  const convert = wrapper.get('[data-testid="operation_convert"]');
  expect(convert.attributes('disabled')).toBeDefined();
  expect(convert.text()).toBe('ConvertiNon disponibile');
  expect(wrapper.find('.operation_note').exists()).toBe(true);

  await cards[1].trigger('click');
  expect(wrapper.find('#archive-name').exists()).toBe(true);
  expect(wrapper.emitted('update:operations')).toBeUndefined();
  expect(wrapper.get('button[type="submit"]').attributes('disabled')).toBeDefined();

  await wrapper.get('#archive-name').setValue('daily');
  await wrapper.get('#operation-password').setValue('secret');
  await wrapper.get('#operation-password-confirmation').setValue('secret');
  await wrapper.get('[data-testid="verify_archive"]').setValue(true);
  await wrapper.get('form').trigger('submit');

  expect(wrapper.emitted('update:operations')?.at(-1)).toEqual([['archive']]);
  expect(wrapper.emitted('update:configurations')?.at(-1)?.[0]).toMatchObject({
    archive: {
      archiveName: 'daily',
      password: 'secret',
      verifyArchive: true,
    },
  });
  expect(wrapper.find('dialog').exists()).toBe(false);
});

it('does not select an operation when its modal is cancelled', async () => {
  const wrapper = mount(FileOperationsStep, {
    props: {
      operations: [],
      configurations: { batchRename: null, archive: null, encrypt: null },
    },
  });

  await wrapper.findAll('.operation_card')[1]!.trigger('click');
  await wrapper.get('.dialog_actions button[type="button"]').trigger('click');

  expect(wrapper.emitted('update:operations')).toBeUndefined();
  expect(wrapper.emitted('update:configurations')).toBeUndefined();
  expect(wrapper.find('dialog').exists()).toBe(false);
});

it('deselects an existing operation when its reconfiguration is cancelled', async () => {
  const wrapper = mount(FileOperationsStep, {
    props: {
      operations: ['archive'],
      configurations: {
        batchRename: null,
        archive: {
          archiveName: 'daily',
          password: 'secret',
          encryptFileInfo: false,
          verifyArchive: false,
          scope: 'folder',
          maxPartMb: null,
        },
        encrypt: null,
      },
    },
  });

  await wrapper.findAll('.operation_card')[1]!.trigger('click');
  await wrapper.get('.dialog_actions button[type="button"]').trigger('click');

  expect(wrapper.emitted('update:operations')?.at(-1)).toEqual([[]]);
  expect(wrapper.emitted('update:configurations')?.at(-1)?.[0]).toEqual({
    batchRename: null,
    archive: null,
    encrypt: null,
  });
});

it('asks for an operation when the rule works in its origin, and keeps a saved password', async () => {
  const wrapper = mount(FileOperationsStep, {
    props: {
      operations: [],
      configurations: {
        batchRename: null,
        archive: {
          archiveName: 'daily',
          password: '',
          encryptFileInfo: false,
          verifyArchive: false,
          scope: 'folder',
          maxPartMb: null,
        },
        encrypt: null,
      },
      required: true,
      keepPassword: true,
    },
  });
  expect(wrapper.get('[role="alert"]').text()).toContain('operazione');

  await wrapper.findAll('.operation_card')[1]!.trigger('click');
  expect(wrapper.get('#operation-password').attributes('placeholder')).toBe(
    'Campo vuoto per mantenere la password salvata',
  );
  expect(wrapper.get('button[type="submit"]').attributes('disabled')).toBeUndefined();
  await wrapper.get('form').trigger('submit');
  expect(wrapper.emitted('update:configurations')?.at(-1)?.[0]).toMatchObject({
    archive: { archiveName: 'daily', password: '' },
  });
});

it('encrypts the copies with the default password of the NAS', async () => {
  const wrapper = await mountStep([]);

  await wrapper.get('[data-testid="operation_encrypt"]').trigger('click');
  expect(wrapper.find('#encrypt-password').exists()).toBe(false);
  await wrapper.get('form').trigger('submit');

  expect(wrapper.emitted('update:operations')?.at(-1)).toEqual([['encrypt']]);
  expect(wrapper.emitted('update:configurations')?.at(-1)?.[0]).toMatchObject({
    encrypt: { lock: 'default', key: null, password: '' },
  });
});

it('keeps encryption and an archive apart', async () => {
  const encrypting = await mountStep(['encrypt'], {
    ...empty,
    encrypt: { lock: 'default', key: null, password: '' },
  });
  const archive = encrypting.get('[data-testid="operation_archive"]');
  expect(archive.attributes('disabled')).toBeDefined();
  expect(archive.text()).toContain('Non disponibile insieme alla cifratura.');
  expect(
    encrypting.get('[data-testid="operation_encrypt"]').attributes('disabled'),
  ).toBeUndefined();

  const archiving = await mountStep(['archive'], {
    ...empty,
    archive: {
      archiveName: 'daily',
      password: 'x',
      encryptFileInfo: false,
      verifyArchive: false,
      scope: 'folder',
      maxPartMb: null,
    },
  });
  const encrypt = archiving.get('[data-testid="operation_encrypt"]');
  expect(encrypt.attributes('disabled')).toBeDefined();
  expect(encrypt.text()).toContain('Non disponibile insieme a un archivio.');
});

it('offers encryption only with an active engine and outside the origin', async () => {
  const inPlace = await mountStep([], empty, true);
  expect(inPlace.get('[data-testid="operation_encrypt"]').text()).toContain(
    'regola che agisce nella cartella origine',
  );

  vi.mocked(readEncryptionReady).mockResolvedValue(false);
  const inactive = await mountStep([]);
  const encrypt = inactive.get('[data-testid="operation_encrypt"]');
  expect(encrypt.attributes('disabled')).toBeDefined();
  expect(encrypt.text()).toContain('il motore di cifratura non è attivo');
});

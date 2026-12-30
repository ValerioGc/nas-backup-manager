import { expect, test, type Page } from '@playwright/test';
import { existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { storage } from '../../../playwright.config';
import type { BackupRule } from '@/types/backup';

function rule(id: string, name: string): BackupRule {
  return {
    id,
    type: 'scheduled',
    name,
    enabled: true,
    createdAt: new Date().toISOString(),
    folders: { origin: `/${id}/origin`, destination: `/${id}/backup/copy`, cloud: null },
    sameDestination: false,
    syncMode: 'mirror',
    schedule: { frequency: 'daily', time: '03:00', weekday: null, day: null, month: null },
    filters: [
      {
        id: 1,
        action: 'exclude',
        fileType: '*',
        status: 'name',
        operator: null,
        value: '*.tmp',
      },
    ],
    operations: ['batchRename'],
    operationConfigurations: {
      batchRename: { filename: 'x.txt', separator: '_', prefix: 'bak', position: 'suffix' },
      archive: null,
      encrypt: null,
    },
    duplicateResolution: 'overwrite',
    verifyArchivedFiles: true,
  };
}

function seed(id: string, files: Record<string, string>) {
  for (const [path, content] of Object.entries(files)) {
    const file = join(storage, id, 'origin', path);
    mkdirSync(join(file, '..'), { recursive: true });
    writeFileSync(file, content);
  }
}

test('opens the nas-backup-manager interface', async ({ page }) => {
  await page.goto('/');
  await expect(page.getByRole('main')).toBeVisible();
  await expect(page.getByRole('navigation', { name: 'Tipi di backup' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Cloud', exact: true })).toBeVisible();
});

test('the Cloud page points to the cloud disks and adds no rule without one', async ({ page }) => {
  await page.goto('/');
  await page.getByRole('button', { name: 'Cloud', exact: true }).click();

  const notice = page.getByTestId('cloud_disk_notice');
  await expect(notice).toContainText('Nessun disco cloud configurato');
  await expect(notice).toContainText('Dischi cloud');
  await expect(notice).not.toContainText('rete');
  await expect(page.getByTestId('cloud_disks_open')).toHaveText('Apri Dischi cloud');
  await expect(page.getByTestId('rule_add')).toHaveCount(0);
});

test('adds a cloud rule that follows the changes', async ({ page }) => {
  await page.route('**/api/cloud', (route) =>
    route.fulfill({ json: { disks: [{ id: 'c-0123456789ab', name: 'Drive', connected: true }] } }),
  );
  const next = page.getByRole('button', { name: 'Avanti' });
  const cloudRule = {
    ...rule('cloudy', 'Cloud photos'),
    type: 'cloud',
    enabled: false,
    folders: { origin: '/cloudy/origin', destination: null, cloud: '/c-0123456789ab/Photos' },
    duplicateResolution: null,
  };
  const created = await page.request.post('/api/rules', { data: cloudRule });
  expect(created.status(), await created.text()).toBe(201);

  await page.goto('/');
  await page.getByRole('button', { name: 'Cloud', exact: true }).click();
  await expect(page.getByTestId('rule_add')).toBeVisible();
  await page.getByTestId('rule_edit_cloudy').click();
  await expect(page.getByTestId('cloud_disk')).toHaveValue('c-0123456789ab');
  await page.getByTestId('cloud_folder').fill('Backup/Photos');
  await next.click();
  await page.getByTestId('cloud_real_time').check({ force: true });
  await next.click();
  await next.click();
  await expect(page.getByTestId('operation_archive')).toBeDisabled();
  await expect(page.getByTestId('cloud_readable')).toBeVisible();
  await next.click();
  await page.getByRole('button', { name: 'Salva' }).click();

  await expect(page.getByRole('row', { name: /Cloud photos/ })).toContainText('In tempo reale');
  const rules = (await (await page.request.get('/api/rules')).json()) as BackupRule[];
  expect(rules.find((item) => item.id === 'cloudy')).toMatchObject({
    folders: { cloud: '/c-0123456789ab/Backup/Photos' },
    schedule: null,
  });
});

test('divides the archive of a rule or archives each file', async ({ page }) => {
  const archived = {
    ...rule('archived', 'Archived photos'),
    enabled: false,
    filters: [],
    operations: ['archive'],
    operationConfigurations: {
      batchRename: null,
      archive: {
        archiveName: 'photos',
        password: 'a test password',
        encryptFileInfo: true,
        verifyArchive: false,
        scope: 'folder',
        maxPartMb: null,
      },
      encrypt: null,
    },
  };
  const created = await page.request.post('/api/rules', { data: archived });
  expect(created.status(), await created.text()).toBe(201);
  const next = page.getByRole('button', { name: 'Avanti' });
  const edit = async (change: () => Promise<void>) => {
    await page.goto('/');
    await page.getByTestId('rule_edit_archived').click();
    await next.click();
    await next.click();
    await expect(page.getByRole('button', { name: 'Rimuovi filtro 1' })).toBeDisabled();
    await next.click();
    await page.getByTestId('operation_archive').click();
    await change();
    const dialog = page.getByRole('dialog', { name: 'Crea archivio' });
    await dialog.getByRole('button', { name: 'Salva' }).click();
    await expect(dialog).toHaveCount(0);
    await next.click();
    await page.getByRole('button', { name: 'Salva' }).click();
    await expect(page.getByRole('row', { name: /Archived photos/ })).toBeVisible();
    const rules = (await (await page.request.get('/api/rules')).json()) as BackupRule[];
    return rules.find((item) => item.id === 'archived')?.operationConfigurations.archive;
  };

  const divided = await edit(async () => {
    await page.getByTestId('split_archive').check({ force: true });
    await page.getByTestId('archive_part_unit').selectOption('MB');
    await page.getByLabel('Dimensione massima', { exact: true }).fill('700');
    await page.getByLabel('Password', { exact: true }).fill('another');
    await page.getByLabel('Conferma password').fill('another');
    await page.getByRole('button', { name: 'Mostra password' }).first().click();
    await expect(page.getByLabel('Password', { exact: true })).toHaveAttribute('type', 'text');
  });
  expect(divided).toMatchObject({ scope: 'folder', maxPartMb: 700, password: '' });

  const each = await edit(async () => {
    await page.getByLabel('Cifratura').selectOption('files');
  });
  expect(each).toMatchObject({ scope: 'files', maxPartMb: 700 });
});

/** Opens the application in a page that answers its folder picker as the launcher does. */
async function openInShell(page: Page, folders: string[]) {
  await page.route('**/backup-shell', (route) =>
    route.fulfill({
      contentType: 'text/html',
      body: `<iframe src="/?lang=it" style="position:fixed;inset:0;width:100%;height:100%;border:0"></iframe>
        <script>
          const folders = ${JSON.stringify(folders)};
          addEventListener('message', ({ data, source }) => {
            const answer = (content) =>
              source.postMessage({ nas: 1, requestId: data.requestId, type: data.type + '-result', ...content }, '*');
            if (data?.type === 'pick-files') {
              const path = folders.shift();
              answer({ success: true, cancelled: false, files: [{ name: path.split('/').at(-1), path }] });
            } else if (data?.type === 'power-schedule') {
              answer({ success: true, schedule: { enabled: false, rules: [] } });
            }
          });
        </script>`,
    }),
  );
  await page.goto('/backup-shell');
  return page.frameLocator('iframe');
}

test('sums up a new rule before saving it', async ({ page }) => {
  const app = await openInShell(page, ['/fresh/origin', '/fresh/backup/copy']);
  const next = app.getByRole('button', { name: 'Avanti' });
  await app.getByTestId('rule_add').click();
  await app.getByTestId('rule_name').fill('Fresh photos');
  await app.getByRole('button', { name: 'Seleziona: Cartella origine' }).click();
  await app.getByRole('button', { name: 'Seleziona: Cartella destinazione' }).click();
  await next.click();
  await app.getByTestId('schedule_time').fill('03:00');
  await next.click();
  await next.click();
  await app.getByTestId('operation_batchRename').click();
  await app.getByLabel('Nome di esempio').fill('IMG_1.jpg');
  await app.getByTestId('rename_takenDate').click();
  await expect(app.locator('.rename_preview code')).toHaveText('2026-03-15-IMG_1.jpg');
  await app.getByRole('dialog').getByRole('button', { name: 'Salva' }).click();
  await app.getByTestId('operation_archive').click();
  await app.getByLabel('Nome archivio').fill('photos');
  await app.getByLabel('Password', { exact: true }).fill('a test password');
  await app.getByLabel('Conferma password').fill('a test password');
  await app.getByTestId('split_archive').check({ force: true });
  await app.getByRole('dialog').getByRole('button', { name: 'Salva' }).click();
  await next.click();
  await expect(app.getByRole('button', { name: 'Salva' })).toHaveCount(0);
  await next.click();

  await expect(app.getByRole('heading', { name: 'Riepilogo' })).toBeVisible();
  await expect(app.getByTestId('summary_origin')).toContainText('/fresh/origin');
  await expect(app.getByTestId('summary_batchRename')).toContainText('2026-03-15-IMG_1.jpg');
  await expect(app.getByTestId('summary_archive')).toContainText('Dimensione massima · 4 GB');
  await expect(app.locator('body')).not.toContainText('a test password');
  await app.getByRole('button', { name: 'Salva' }).click();
  await expect(app.getByRole('row', { name: /Fresh photos/ })).toBeVisible();
});

test('runs a rule from its row and shows how it went', async ({ page }) => {
  seed('run', { 'report.pdf': 'report', 'sub/photo.jpg': 'photo', 'draft.tmp': 'draft' });
  const created = await page.request.post('/api/rules', { data: rule('run', 'Documents') });
  expect(created.status(), await created.text()).toBe(201);

  await page.goto('/');
  const row = page.getByRole('row', { name: /Documents/ });
  await expect(row).toBeVisible();
  await expect(row.getByTestId('run_status_never')).toBeVisible();
  await row.getByTestId('rule_run_run').click();
  await expect(row.getByTestId('run_status_ok')).toBeVisible({ timeout: 15_000 });

  const copy = join(storage, 'run', 'backup', 'copy');
  expect(readFileSync(join(copy, 'report_bak.pdf'), 'utf8')).toBe('report');
  expect(readFileSync(join(copy, 'sub', 'photo_bak.jpg'), 'utf8')).toBe('photo');
  expect(existsSync(join(copy, 'draft_bak.tmp'))).toBe(false);

  await row.getByTestId('run_status_ok').hover();
  await expect(page.getByRole('tooltip')).toContainText('Completata');
  await expect(page.getByRole('tooltip')).toContainText('Ultima esecuzione');
  await expect(row.getByRole('cell').nth(1)).toHaveText('Giornaliero · 03:00');
  await expect(row.getByTitle('Ogni giorno alle 03:00')).toBeVisible();
  await expect(row.getByRole('cell').nth(4)).toContainText('/');
  await page.screenshot({ path: '/tmp/nas-backup-rules.png' });
});

test('warns about the photos without a date and leaves their names', async ({ page }) => {
  seed('undated', { 'a.jpg': 'no dates', 'b.jpg': 'no dates', 'notes.txt': 'text' });
  const dated = {
    ...rule('undated', 'Dated photos'),
    operationConfigurations: {
      batchRename: { filename: 'x.jpg', separator: '_', prefix: '{date}', position: 'prefix' },
      archive: null,
      encrypt: null,
    },
  };
  const created = await page.request.post('/api/rules', { data: dated });
  expect(created.status(), await created.text()).toBe(201);

  await page.goto('/');
  await page.getByTestId('rule_run_undated').click();
  const status = page.getByTestId('run_status_warning');
  await expect(status).toBeVisible({ timeout: 15_000 });
  await status.hover();
  await expect(page.getByRole('tooltip')).toContainText('2 foto senza data, nomi non modificati');
  expect(existsSync(join(storage, 'undated', 'backup', 'copy', 'a.jpg'))).toBe(true);
});

test('turns a rule off, edits its name and removes it', async ({ page }) => {
  seed('edit', { 'a.txt': 'a' });
  const created = await page.request.post('/api/rules', { data: rule('edit', 'Old name') });
  expect(created.status(), await created.text()).toBe(201);

  await page.goto('/');
  const row = page.getByRole('row', { name: /Old name/ });
  await row.getByTestId('rule_enabled_edit').uncheck();
  await expect(row.getByRole('cell').nth(4)).toHaveText('Disattivata');

  await row.getByTestId('rule_edit_edit').click();
  await expect(page.getByRole('heading', { name: 'Modifica regola' })).toBeVisible();
  await page.getByTestId('rule_name').fill('New name');
  for (let step = 0; step < 4; step += 1) {
    await page.getByRole('button', { name: 'Avanti' }).click();
  }
  await page.getByRole('button', { name: 'Salva' }).click();
  const renamed = page.getByRole('row', { name: /New name/ });
  await expect(renamed).toBeVisible();
  await expect(renamed.getByTestId('rule_enabled_edit')).not.toBeChecked();

  await renamed.getByTestId('rule_delete_edit').click();
  await page.getByRole('button', { name: 'Elimina', exact: true }).click();
  await expect(page.getByRole('row', { name: /New name/ })).toHaveCount(0);
  const listed = await (await page.request.get('/api/rules')).json();
  expect(listed.some((item: { id: string }) => item.id === 'edit')).toBe(false);
});

test('exports the rules and imports them as new ones after the recap', async ({ page }) => {
  seed('transfer', { 'a.txt': 'a' });
  const created = await page.request.post('/api/rules', { data: rule('transfer', 'Shared') });
  expect(created.status(), await created.text()).toBe(201);

  const paused = { ...rule('transfer-off', 'Paused'), enabled: false };
  expect((await page.request.post('/api/rules', { data: paused })).status()).toBe(201);

  await page.goto('/');
  await page.getByTestId('rules_export').click();
  const choice = page.getByRole('dialog', { name: 'Esporta regole' });
  await choice.getByTestId('export_rule_all_switch').click();
  await expect(choice.getByRole('button', { name: 'Esporta 0 regole' })).toBeDisabled();
  await choice.getByRole('listitem').filter({ hasText: 'Shared' }).locator('label').click();
  await choice.getByRole('listitem').filter({ hasText: 'Paused' }).locator('label').click();
  await page.screenshot({ path: test.info().outputPath('export.png') });
  const waiting = page.waitForEvent('download');
  await choice.getByRole('button', { name: 'Esporta 2 regole' }).click();
  const download = await waiting;
  expect(download.suggestedFilename()).toMatch(/^nas-backup-rules-.*\.json$/);
  const file = JSON.parse(readFileSync(await download.path(), 'utf8'));
  expect(file.rules.map((item: BackupRule) => [item.name, item.enabled]).sort()).toEqual([
    ['Paused', false],
    ['Shared', true],
  ]);

  await page.getByTestId('rules_import_file').setInputFiles({
    name: 'rules.json',
    mimeType: 'application/json',
    buffer: Buffer.from(JSON.stringify(file)),
  });
  const recap = page.getByRole('dialog', { name: 'Importa regole' });
  await expect(recap.locator('label').filter({ hasText: 'Shared' })).toBeVisible();
  await page.screenshot({ path: test.info().outputPath('import.png') });
  await recap.locator('label').filter({ hasText: 'Paused' }).click();
  await expect(recap).toContainText('Esiste già una regola con questo nome.');
  await recap.getByRole('button', { name: 'Importa 1 regola' }).click();
  await expect(recap).toHaveCount(0);
  await expect(page.getByRole('row', { name: /Shared/ })).toHaveCount(2);
});

test('imports turned off a rule whose folder is missing, until another one is there', async ({
  page,
}) => {
  const lost = { ...rule('lost', 'Lost'), id: undefined, createdAt: undefined };
  await page.goto('/');
  await page.getByTestId('rules_import_file').setInputFiles({
    name: 'rules.json',
    mimeType: 'application/json',
    buffer: Buffer.from(JSON.stringify({ format: 'nas-backup-rules', version: 1, rules: [lost] })),
  });
  const recap = page.getByRole('dialog', { name: 'Importa regole' });
  await expect(recap).toContainText('Cartella origine non disponibile');
  await page.screenshot({ path: test.info().outputPath('import-missing.png') });
  await recap.getByRole('button', { name: 'Importa 1 regola' }).click();
  await expect(recap).toHaveCount(0);

  const row = page.getByRole('row', { name: /Lost/ });
  await expect(row).toContainText('Cartella origine non disponibile');
  await expect(row.getByRole('switch')).toBeDisabled();
  await page.screenshot({ path: test.info().outputPath('list-missing.png') });

  mkdirSync(join(storage, 'lost', 'origin'), { recursive: true });
  mkdirSync(join(storage, 'lost', 'backup'), { recursive: true });
  await page.reload();
  await expect(row).not.toContainText('non disponibile');
  await expect(row.getByRole('switch')).toBeEnabled();
  await expect(row.getByRole('switch')).not.toBeChecked();
});

test('in the dark theme of the launcher every icon is drawn light', async ({ page }) => {
  await page.route('**/backup-shell', (route) =>
    route.fulfill({
      contentType: 'text/html',
      body: '<iframe src="/?lang=it&theme=dark" style="position:fixed;inset:0;width:100%;height:100%;border:0"></iframe>',
    }),
  );
  await page.route('**/api/rules', (route) => route.fulfill({ json: [] }));
  await page.goto('/backup-shell');
  const app = page.frameLocator('iframe');
  await app.getByRole('button', { name: 'Cloud' }).click();
  await expect(app.locator('.empty_icon')).toBeVisible();

  const filters = await app
    .locator('html')
    .evaluate((root) =>
      [...root.querySelectorAll('img')]
        .filter((icon) => !icon.closest('.app_button--primary'))
        .map((icon) => getComputedStyle(icon).filter),
    );
  expect(filters.length).toBeGreaterThan(3);
  expect(filters.every((filter) => filter.includes('invert(1)'))).toBe(true);
  await expect(app.locator('.nas_empty_badge')).toHaveCSS('filter', 'none');
});

import { expect, test } from '@playwright/test';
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

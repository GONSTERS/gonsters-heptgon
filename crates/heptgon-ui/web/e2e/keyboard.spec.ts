import type { Page } from '@playwright/test';
import { expect, test } from './gateway';

/** Presses a key until the element with this name has the focus, and checks that one can see it. */
async function reach(page: Page, name: string, key = 'Tab') {
  const seen: string[] = [];
  for (let i = 0; i < 30; i++) {
    await page.keyboard.press(key);
    const now = await page.evaluate(() => {
      const e = document.activeElement as HTMLElement;
      const { outlineStyle, outlineWidth } = getComputedStyle(e);
      const { left, top, width, height } = e.getBoundingClientRect();
      const [x, y] = [left + width / 2, top + height / 2];
      const label = (e as HTMLInputElement).labels?.[0]?.textContent;
      return {
        name: (e.getAttribute('aria-label') ?? label ?? e.textContent ?? '').trim(),
        ring: outlineStyle !== 'none' && parseFloat(outlineWidth) >= 2,
        // Nothing lies on it, and it is in the window.
        uncovered: e.contains(document.elementFromPoint(x, y)),
      };
    });
    expect(now, `after ${seen.join(', ')}`).toMatchObject({ ring: true, uncovered: true });
    if (now.name.startsWith(name)) return;
    seen.push(now.name);
  }
  throw new Error(`${name} is not reached: ${seen.join(', ')}`);
}

for (const width of [390, 1280]) {
  test(`with the keyboard only, from the sign-in to the topic of a point, ${width} px`, async ({ page, gateway }) => {
    await page.setViewportSize({ width, height: 800 });
    await page.goto(gateway.url);
    await expect(page.getByLabel('User name')).toBeFocused();
    await page.keyboard.type(gateway.user);
    await reach(page, 'Password');
    await page.keyboard.type(gateway.password);
    await reach(page, 'Sign in');
    await page.keyboard.press('Enter');
    await expect(page.getByRole('navigation')).toBeVisible();

    // The focus is on the title now, and the navigation stands before it.
    const title = page.getByRole('heading', { level: 1 });
    await expect(title).toBeFocused();
    await reach(page, 'Connections', 'Shift+Tab');
    await page.keyboard.press('Enter');
    await expect(title).toHaveText('Connections');
    await expect(title).toBeFocused();
    await expect(page.getByRole('link', { name: 'press-01' })).toBeVisible();
    await reach(page, 'press-01');
    await page.keyboard.press('Enter');
    await expect(title).toHaveText('press-01');
    await expect(title).toBeFocused();
    await expect(page.getByRole('button', { name: 'spindle/speed' })).toBeVisible();
    await reach(page, 'spindle/speed');
    await page.keyboard.press('Enter');
    await reach(page, 'Copy topic');
    await page.keyboard.press('Enter');
    await expect(page.getByText('Copied')).toBeVisible();
    const topic = `${gateway.enterprise}/demo/line1/press01/data/spindle/speed`;
    expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(topic);
    // And back to the row.
    await reach(page, 'Close', 'Shift+Tab');
    await page.keyboard.press('Enter');
    await expect(page.getByRole('button', { name: 'spindle/speed' })).toBeFocused();
  });
}

for (const width of [390, 1280]) {
  test(`the focus goes through the frame as one reads it, ${width} px`, async ({ page, gateway }) => {
    await page.setViewportSize({ width, height: 800 });
    await gateway.signIn(page);
    await page.reload();
    await expect(page.getByRole('navigation')).toBeVisible();
    await reach(page, 'Skip to content');
    await page.keyboard.press('Enter');
    await expect(page.getByRole('main')).toBeFocused();
    await expect(page).toHaveURL(`${gateway.url}#overview`);

    const places: { x: number; y: number; name: string }[] = [];
    const stops = page.locator('header a, header summary');
    await stops.first().focus();
    for (let i = await stops.count(); i > 0; i--) {
      places.push(
        await page.evaluate(() => {
          const { x, y } = document.activeElement!.getBoundingClientRect();
          return { x, y, name: document.activeElement!.textContent!.trim() };
        }),
      );
      await page.keyboard.press('Tab');
    }
    // Rows of links are not at the same height to the pixel.
    const read = places.toSorted((a, b) => (Math.abs(a.y - b.y) > 20 ? a.y - b.y : a.x - b.x));
    expect(places.map((p) => p.name)).toEqual(read.map((p) => p.name));
  });
}

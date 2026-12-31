import { expect, test } from "@playwright/test";
import { readFileSync } from "fs";
import { resolve } from "path";

test.use({ channel: "chrome", locale: "ru-RU" });

const RUSSIAN =
  "handy-computer/gigaam-v4-e2e-rnnt-gguf/gigaam-v4-e2e-rnnt-Q8_0.gguf";

test("a new user who picks Russian gets GigaAM v4", async ({ page }) => {
  await page.setViewportSize({ width: 790, height: 592 });
  await page.addInitScript((o) => (window.__MOCK_OPTIONS__ = o), {
    newUser: true,
  });
  await page.addInitScript({ path: resolve("tests/tauriMock.js") });
  await page.goto("/");

  // Through the welcome tour to the step with the permissions and the model.
  const russian = page.getByRole("button", { name: "Русский" });
  const next = page.getByRole("button", { name: /Далее|Продолжить|Начать/ });
  for (let i = 0; i < 10 && !(await russian.isVisible()); i++) {
    await next.first().click();
    await page.waitForTimeout(300);
  }
  await russian.click();
  await expect
    .poll(() => page.evaluate(() => window.mock.called("download_model")))
    .toEqual([{ modelId: RUSSIAN }]);
});

test("the Russian preset is in the catalog", () => {
  const catalog = readFileSync("src-tauri/src/catalog/catalog.json", "utf8");
  const [, repo, file] = RUSSIAN.match(/^(.+)\/([^/]+)$/) ?? [];
  expect(catalog).toContain(`"${repo}"`);
  expect(catalog).toContain(`"${file}"`);
});

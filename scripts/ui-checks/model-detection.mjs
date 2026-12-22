import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";

const modulePath = process.env.CODEX_TOOLS_PLAYWRIGHT_MODULE;
const { chromium } = await import(modulePath ? pathToFileURL(modulePath).href : "playwright");
const browser = await chromium.launch({ headless: true, executablePath: process.env.CODEX_TOOLS_CHROME_PATH });
const url = new URL(process.env.CODEX_TOOLS_UI_BASE_URL ?? "http://127.0.0.1:5199/tests/ui/preview.html");
url.searchParams.set("proxy", "bound");

try {
  const page = await browser.newPage({ locale: "zh-CN" });
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  const navigate = name => page.locator(".sidebarNavigation").getByRole("button", { name, exact: true }).click();
  await page.goto(url.href);
  await page.locator(".classicAccountsWorkspace").waitFor();
  await navigate("设置");
  const section = page.getByRole("region", { name: "Codex · 降智检测" });
  const account = section.locator(".detectionAccount").filter({ hasText: "daily@example.com" });
  const automatic = section.getByRole("switch");
  const detect = account.getByRole("button", { name: "立即检测" });
  assert.equal(await automatic.isChecked(), false);
  assert.equal(await section.getByText("自定义 API").count(), 0);
  await account.getByRole("checkbox").check();
  await section.getByLabel("检测周期").selectOption("12");
  await section.getByLabel("最低置信度").selectOption("95");
  await automatic.click();
  const config = await page.evaluate(() =>
    window.__previewCalls.filter(call => call.command === "update_app_settings").at(-1).payload.patch.modelDetection);
  assert.deepEqual(config, {
    enabled: true, accountIds: ["daily"], model: "gpt-6.2-sol", intervalHours: 12, minConfidence: 95,
  });
  await automatic.click();
  await detect.click();
  await account.getByText("疑似降智").waitFor();
  assert.equal(await automatic.isChecked(), false);
  assert.match(await account.innerText(), /gpt-6-luna/);

  await navigate("账号");
  const warning = page.locator(".accountRow .modelWarningBadge");
  await warning.waitFor();
  assert.match(await warning.getAttribute("title"), /gpt-6.2-sol → gpt-6-luna/);
  await page.getByRole("button", { name: "daily@example.com", exact: true }).click();
  await page.locator(".accountDetailPanel .modelWarningBadge").waitFor();
  await page.keyboard.press("Escape");
  await navigate("设置");
  await section.getByLabel("预期模型").selectOption("gpt-6-luna");
  await detect.click();
  await account.getByText("指纹匹配").waitFor();
  await navigate("账号");
  await page.locator(".accountRow").first().waitFor();
  assert.equal(await warning.count(), 0);

  await navigate("API 反代");
  await page.getByRole("tab", { name: "配置" }).click();
  const fast = page.getByRole("switch", { name: "快速模式" });
  await fast.check();
  await fast.uncheck();
  assert.deepEqual(errors, []);
  console.log("Model check scheduling, manual detection, warnings, match and Fast mode passed");
} finally {
  await browser.close();
}

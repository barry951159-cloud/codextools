import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { pathToFileURL } from "node:url";

const modulePath = process.env.CODEX_TOOLS_PLAYWRIGHT_MODULE;
const { chromium } = await import(modulePath ? pathToFileURL(modulePath).href : "playwright");
const browser = await chromium.launch({
  headless: true,
  executablePath: process.env.CODEX_TOOLS_CHROME_PATH,
});
const errors = [];
try {
  const page = await browser.newPage({ locale: "zh-CN" });
  page.on("pageerror", error => errors.push(error.message));
  await page.goto(process.env.CODEX_TOOLS_UI_BASE_URL ?? "http://127.0.0.1:5199/tests/ui/preview.html");
  await page.getByRole("button", { name: /添加账号/ }).click();
  await page.getByRole("button", { name: "邮箱密码 + 2FA" }).click();
  const line = page.locator('textarea[name="credentials"]');
  const token = page.locator('input[name="token"]');
  const start = page.getByRole("button", { name: "登录并导入" });
  const saveConfig = page.getByRole("button", { name: "保存配置" });
  const openConfig = page.getByRole("button", { name: "打开配置文件" });
  const reloadConfig = page.getByRole("button", { name: "重新读取" });
  await line.fill("demo@example.org----preview----MZXW6");
  await saveConfig.click();
  await page.getByText("已保存", { exact: true }).waitFor();
  await openConfig.click();
  await line.fill("unsaved@example.org----pw----MZXW6");
  await reloadConfig.click();
  assert.equal(await line.inputValue(), "demo@example.org----preview----MZXW6");

  await page.getByText("短信接码（SMSPool / 5SIM）").click();
  assert.equal(await token.getAttribute("type"), "password");
  await token.fill("preview-only-token");
  await page.getByRole("button", { name: "保存密钥到本机" }).click();
  await page.getByPlaceholder("已保存，留空使用本机密钥").waitFor();
  assert.equal(await token.inputValue(), "");
  await page.locator('input[name="orderId"]').fill("ORD101");
  await page.getByRole("button", { name: "查询短信" }).click();
  await page.getByText(/暂未收到短信/).waitFor();
  await start.click();
  const totp = page.getByRole("button", { name: "查看动态码" });
  await totp.click();
  assert.equal(await line.inputValue(), "demo@example.org----preview----MZXW6");
  await page.getByText("012345", { exact: true }).waitFor();
  await page.locator(".addAuthDialog form").getByRole("button", { name: "手动刷新" }).click();
  await page.getByText("001234", { exact: true }).waitFor();
  const dialog = page.locator(".addAuthDialog");
  if (process.env.CODEX_TOOLS_LOGIN_SNAPSHOT) {
    await dialog.screenshot({ path: process.env.CODEX_TOOLS_LOGIN_SNAPSHOT, animations: "disabled" });
  }
  await page.setViewportSize({ width: 640, height: 500 });
  assert.ok(await dialog.evaluate(el => el.scrollWidth <= el.clientWidth && el.clientHeight <= innerHeight));
  await dialog.getByRole("button", { name: "取消" }).click();
  await totp.waitFor({ state: "hidden" });
  assert.equal(await page.locator(".notice.ok").count(), 0);

  // Batch multi-account concurrent login with per-account TOTP and non-blocking cancel
  await page.setViewportSize({ width: 1280, height: 800 });
  const batchInput = [
    "first.user@example.test----Fixture-Only^%#----JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP",
    "second@example.org----pw2----MZXW6",
  ].join("\n");
  await line.fill(batchInput);
  await page.getByText("2 个账号", { exact: true }).waitFor();
  await saveConfig.click();
  await page.getByText("已保存", { exact: true }).waitFor();
  await start.click();
  await page.getByText("first.user@example.test", { exact: true }).waitFor();
  await page.getByText("second@example.org", { exact: true }).waitFor();
  const batchTotpButtons = dialog.getByRole("button", { name: "查看动态码" });
  assert.equal(await batchTotpButtons.count(), 2);
  await batchTotpButtons.nth(1).click();
  await page.getByText("654321", { exact: true }).waitFor();
  // One flow entering "importing" must not disable Cancel while the second browser is still waiting.
  await page.evaluate(() => window.__credentialLoginProgress("importing", { flowId: "flow-1", email: "first.user@example.test" }));
  await dialog.getByText("登录完成，正在保存账号…", { exact: true }).first().waitFor();
  assert.ok(await dialog.getByRole("button", { name: "取消" }).isEnabled());
  await page.evaluate(() => window.__credentialLoginProgress("importing", { flowId: "flow-2", email: "second@example.org" }));
  await dialog.getByText("登录完成，正在保存账号…", { exact: true }).nth(1).waitFor();
  assert.ok(await dialog.getByRole("button", { name: "取消" }).isDisabled());
  await page.evaluate(() => window.__finishCredentialLogin("added"));
  await dialog.waitFor({ state: "detached" });
  assert.match(await page.locator(".notice.ok").innerText(), /新增 2 个/);

  // Reopen dialog and verify saved config is automatically reloaded
  await page.getByRole("button", { name: /添加账号/ }).click();
  await page.getByRole("button", { name: "邮箱密码 + 2FA" }).click();
  assert.equal(await line.inputValue(), batchInput);

  for (const outcome of ["failed", "added", "updated"]) {
    if (outcome === "updated") {
      await page.getByRole("button", { name: /添加账号/ }).click();
      await page.getByRole("button", { name: "邮箱密码 + 2FA" }).click();
      await page.getByText("短信接码（SMSPool / 5SIM）").click();
      await page.getByPlaceholder("已保存，留空使用本机密钥").waitFor();
      await page.getByRole("button", { name: "5SIM", exact: true }).click();
      await page.locator('input[name="token"]').fill("preview-fivesim-token");
      await page.getByRole("button", { name: "保存密钥到本机" }).click();
      await page.getByPlaceholder("已保存，留空使用本机密钥").waitFor();
      await page.getByRole("button", { name: "SMSPool", exact: true }).click();
    }
    await line.fill("demo@example.org----preview----MZXW6");
    await start.click();
    await totp.waitFor();
    if (outcome === "added") {
      await page.evaluate(() => window.__credentialLoginProgress("importing"));
      await page.getByText("登录完成，正在保存账号…", { exact: true }).waitFor();
      assert.ok(await dialog.getByRole("button", { name: "取消" }).isDisabled());
    }
    await page.evaluate(value => window.__finishCredentialLogin(value), outcome);
    if (outcome === "failed") {
      await page.locator(".notice.error").waitFor();
      assert.ok(await dialog.isVisible());
    } else {
      await dialog.waitFor({ state: "detached" });
      const message = await page.locator(".notice.ok").innerText();
      assert.match(message, outcome === "added" ? /新增 1 个/ : /更新 1 个/);
    }
  }
  assert.ok(await page.evaluate(() => !JSON.stringify(window.__previewCalls).includes("preview-only-token")));

  const login = await browser.newPage();
  login.on("pageerror", error => errors.push(error.message));
  const script = await readFile(new URL("../../src-tauri/src/account_login/login.js", import.meta.url), "utf8");
  await login.addInitScript(() => {
    const values = { email: "demo@example.org", password: "preview", totp: "012345" };
    window.__TAURI_INTERNALS__ = {
      invoke: async (_command, { field }) => window.__codexFill(field, values[field]),
    };
  });
  await login.addInitScript({ content: script });
  // Fulfil all requests locally, including navigation and iframe requests.
  let body = "";
  await login.route("**/*", route => route.fulfill({ contentType: "text/html", body }));
  const origin = "https://auth.openai.com";
  body = '<input type="email"><iframe srcdoc="<input type=email>"></iframe>';
  await login.goto(origin + ".example.org/log-in");
  assert.equal(await login.locator("input").inputValue(), "");
  await login.goto(origin + "/log-in");
  assert.equal(await login.locator("input").inputValue(), "demo@example.org");
  assert.equal(await login.frameLocator("iframe").locator("input").inputValue(), "");
  await login.evaluate(() => {
    history.replaceState(null, "", "/log-in/password");
    document.body.innerHTML = '<input type="password">';
  });
  await login.waitForFunction(() => document.querySelector("input").value === "preview");
  body = '<p>Enter a code from your authenticator app</p><form><input name="code"></form>';
  await login.goto(origin + "/mfa-challenge");
  assert.equal(await login.locator("input").inputValue(), "012345");
  body = '<p>Check your SMS</p><input name="code" autocomplete="one-time-code"><button>Use authenticator app instead</button>';
  await login.goto(origin + "/mfa-challenge/sms");
  assert.equal(await login.locator("input").inputValue(), "");
  await login.goto(origin + "/mfa-challenge");
  assert.equal(await login.locator("input").inputValue(), "");
  await login.goto(origin + "/email-verification");
  assert.equal(await login.locator("input").inputValue(), "");
  assert.deepEqual(errors, []);
  console.log("Credential dialog and isolated sign-in form checks passed");
} finally {
  await browser.close();
}

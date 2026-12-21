import assert from "node:assert/strict";
import { pathToFileURL } from "node:url";

const modulePath = process.env.CODEX_TOOLS_PLAYWRIGHT_MODULE;
const { chromium } = await import(modulePath ? pathToFileURL(modulePath).href : "playwright");
const browser = await chromium.launch({
  headless: true,
  executablePath: process.env.CODEX_TOOLS_CHROME_PATH,
});

const button = (root, name) => root.getByRole("button", { name, exact: true });
const calls = (page, command) => page.evaluate(name =>
  window.__previewCalls.filter(call => call.command === name).map(call => call.payload), command);

async function checkImport(page) {
  await page.getByRole("button", { name: /添加账号/ }).click();
  const dialog = page.getByRole("dialog", { name: "添加账号" });
  await button(dialog, "批量导入").click();
  const start = button(dialog, "开始导入");
  const queue = dialog.locator(".addUploadFilePath");
  const choose = async (...files) => {
    const [chooser] = await Promise.all([
      page.waitForEvent("filechooser"),
      button(dialog, "选择文件").click(),
    ]);
    await chooser.setFiles(files);
  };
  const json = (name, id) => ({
    name, mimeType: "application/json", buffer: Buffer.from(JSON.stringify({ id })),
  });
  const backup = {
    name: "backup.zip", mimeType: "application/zip",
    buffer: Buffer.from("504b0506" + "00".repeat(18), "hex"),
  };
  assert.ok(await start.isDisabled());
  await choose(json("accounts.json", "discard"), backup);
  await button(dialog, "移除 backup.zip").click();
  assert.deepEqual(await queue.allTextContents(), ["accounts.json"]);
  await button(dialog, "清空").click();
  assert.equal(await queue.count(), 0);
  assert.ok(await start.isDisabled());

  await choose(json("auth.json", "first"));
  await choose(json("auth.json", "second"), backup, json("remove.json", "unused"));
  await button(dialog, "移除 remove.json").click();
  const sources = ["auth.json", "auth.json (2)", "backup.zip"];
  assert.deepEqual(await queue.allTextContents(), sources);
  assert.deepEqual(await calls(page, "import_auth_json_accounts"), []);
  await start.click();
  await dialog.waitFor({ state: "detached" });
  assert.deepEqual(await calls(page, "import_auth_json_accounts"), [
    { sources, archives: ["backup.zip"] },
  ]);
}

async function checkDelete(page) {
  const search = page.getByPlaceholder("搜索账号 / 邮箱");
  const plan = page.getByRole("combobox", { name: "所有套餐" });
  const open = button(page, "批量删除");
  const dialog = page.getByRole("alertdialog", { name: "批量删除" });
  const all = dialog.getByRole("checkbox", { name: /全选/ });
  const team = dialog.getByRole("checkbox", { name: /team@example\.com.*TEAM/ });
  const pro = dialog.getByRole("checkbox", { name: /team@example\.com.*PRO/ });
  const none = button(dialog, "确认删除 0 个账号");
  const cancel = async () => {
    await button(dialog, "取消").click();
    await page.locator(".batchDeleteDialog").waitFor({ state: "detached" });
    assert.deepEqual(await calls(page, "delete_accounts"), []);
  };
  await search.fill("team@example.com");
  await open.click();
  assert.ok(await none.isDisabled());
  assert.equal(await dialog.getByRole("checkbox").count(), 3);
  await all.check();
  assert.ok(await team.isChecked());
  assert.ok(await pro.isChecked());
  assert.ok(await button(dialog, "确认删除 2 个账号").isEnabled());
  await all.uncheck();
  assert.ok(await none.isDisabled());
  await all.check();
  await cancel();

  await plan.selectOption("pro");
  assert.deepEqual(await page.locator(".accountNameButton").allTextContents(), ["team@example.com"]);
  const badges = page.locator(".accountPlanBadges");
  assert.equal(await badges.getByRole("button").count(), 1);
  assert.ok(await button(badges, "PRO").isVisible());
  await open.click();
  assert.ok(await none.isDisabled());
  assert.equal(await dialog.getByRole("checkbox").count(), 2);
  await all.check();
  assert.ok(await pro.isChecked());
  assert.ok(await button(dialog, "确认删除 1 个账号").isEnabled());
  await cancel();

  await plan.selectOption("all");
  await search.clear();
  await open.click();
  assert.ok(await none.isDisabled());
  await pro.check();
  assert.equal(await team.isChecked(), false);
  assert.ok(await all.evaluate(input => input.indeterminate));
  await dialog.getByRole("checkbox", { name: /backup@example\.com/ }).check();
  await button(dialog, "确认删除 2 个账号").click();
  await page.getByText("已删除 2 个账号", { exact: true }).waitFor();
  assert.deepEqual(await calls(page, "delete_accounts"), [{ ids: ["team-pro", "backup"] }]);
  assert.deepEqual(await calls(page, "delete_account"), []);
  assert.equal(await button(page, "backup@example.com").count(), 0);

  await search.fill("team@example.com");
  await button(page, "TEAM").waitFor();
  assert.equal(await button(page, "PRO").count(), 0);
  await button(page, "team@example.com · 快捷操作").click();
  await page.getByRole("menuitem", { name: "删除账号" }).click();
  const single = page.getByRole("alertdialog", { name: "确认删除账号" });
  await button(single, "确认删除").click();
  await page.getByText("账号已删除", { exact: true }).waitFor();
  assert.deepEqual(await calls(page, "delete_account"), [{ id: "team" }]);
  assert.equal((await calls(page, "delete_accounts")).length, 1);
  assert.equal(await button(page, "team@example.com").count(), 0);
}

try {
  const page = await browser.newPage({ locale: "zh-CN" });
  page.setDefaultTimeout(6000);
  const errors = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.goto(process.env.CODEX_TOOLS_UI_BASE_URL ?? "http://127.0.0.1:5199/tests/ui/preview.html");
  await checkImport(page);
  await checkDelete(page);
  assert.deepEqual(errors, []);
  console.log("Batch import, filtered batch deletion and single deletion passed");
} finally {
  await browser.close();
}

import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { pathToFileURL } from "node:url";

const modulePath = process.env.CODEX_TOOLS_PLAYWRIGHT_MODULE
  ?? "C:/Python314/Lib/site-packages/playwright/driver/package/index.mjs";
const { chromium } = await import(pathToFileURL(modulePath).href);
const loginScript = await readFile(new URL("../../src-tauri/src/account_login/login.js", import.meta.url), "utf8");
const origin = "https://auth.openai.com";
const callback = "http://localhost:1455/auth/callback?code=fixture-only&state=fixture-only";
const credentials = {
  email: "demo@example.org", password: "fixture-password", totp: "012345",
  phone: "+447700900123", sms: "001234",
};
const browser = await chromium.launch({
  headless: true,
  executablePath: process.env.CODEX_TOOLS_CHROME_PATH,
});

function html(script, options) {
  return `<!doctype html><html><head><meta charset="utf-8"><title>Local login fixture</title></head><body><script>(${script})(${JSON.stringify(options)});</script></body></html>`;
}

function flowDocument(options) {
  const fields = {
    email: '<input name="username" type="email" autocomplete="username" required>',
    password: '<input name="password" type="password" autocomplete="current-password" required>',
    totp: '<input name="totp" autocomplete="one-time-code" pattern="[0-9]{6}" maxlength="6" required>',
    phone: `${options.country ? '<select name="country"><option value="US" selected>United States (+1)</option><option value="GB">United Kingdom (+44)</option></select>' : ''}<input name="phoneNumber" type="tel" autocomplete="tel" required>`,
    sms: '<input name="code" autocomplete="one-time-code" pattern="[0-9]{6}" maxlength="6" required>',
  };
  const paths = {
    email: "/log-in", password: "/log-in/password", totp: "/mfa-challenge/totp",
    phone: "/add-phone", sms: "/phone-verification",
  };
  const stages = options.phone ? Object.keys(fields) : ["email", "password", "totp"];
  function render(stage) {
    history.replaceState(null, "", paths[stage]);
    document.body.innerHTML = `<h1>${stage === "totp" ? "Enter your authenticator app code" : stage}</h1>
      <button type="button" data-decoy>Continue</button>
      <form id="unrelated"><button type="submit" data-decoy>Continue</button></form>
      <form id="login">${fields[stage]}
        <button type="button" data-decoy>Continue</button>
        <button type="submit" data-stage="${stage}" disabled>Proceed with ${stage}</button>
      </form>`;
    document.querySelectorAll("[data-decoy]").forEach(button => {
      button.addEventListener("click", event => {
        event.preventDefault();
        void window.__record({ kind: "decoy", stage });
      });
    });
    const form = document.querySelector("#login");
    const input = form.querySelector("input");
    if (stage === "phone" && options.phoneEdit) {
      input.addEventListener("input", event => {
        if (event.isTrusted) void window.__record({ kind: "phone-edit", trusted: true, value: input.value });
      });
    }
    form.querySelector("select")?.addEventListener("change", event => {
      void window.__record({ kind: "country", value: event.target.value });
    });
    input.addEventListener("input", () => {
      if (stage === "phone" && options.phoneEdit) return;
      setTimeout(() => {
        form.querySelector('[type="submit"]').disabled = false;
        void window.__record({ kind: "enabled", stage });
      }, 80);
    }, { once: true });
    let submissions = 0;
    form.addEventListener("submit", async event => {
      event.preventDefault();
      submissions += 1;
      await window.__record({
        kind: "submit", stage, value: input.value,
        submitter: event.submitter?.dataset.stage,
        disabled: event.submitter?.disabled,
        ...(form.querySelector("select") ? { country: form.querySelector("select").value } : {}),
      });
      if (submissions > 1) return;
      const redraw = () => {
        form.querySelector('[type="submit"]').outerHTML = `<button type="submit" data-stage="${stage}" disabled>Loading…</button>`;
      };
      redraw();
      const loading = setInterval(redraw, 15);
      setTimeout(() => {
        clearInterval(loading);
        const next = stages[stages.indexOf(stage) + 1];
        if (!next) location.assign(options.callback);
        else if (options.mode === "spa") render(next);
        else location.assign(paths[next]);
      }, 110);
    });
    if (stage === "sms" && options.phoneEdit) {
      setTimeout(() => { window.__fixtureSettled = true; }, 200);
    }
  }
  // The first form arrives after DOMContentLoaded, as on an SPA login route.
  setTimeout(() => render(options.stage), 35);
}

function errorDocument({ field = "email", rejected = false } = {}) {
  const inputMarkup = field === "phone" ? '<input name="phoneNumber" type="tel" required>' : '<input name="username" type="email" required>';
  document.body.innerHTML = `<form>${inputMarkup}<button type="submit">Proceed</button></form>`;
  const form = document.querySelector("form");
  const input = form.querySelector("input");
  let submissions = 0;
  form.addEventListener("submit", async event => {
    event.preventDefault();
    submissions += 1;
    await window.__record({ kind: "submit", stage: field, value: input.value });
    if (submissions > 1) return;
    let redraws = 0;
    const loading = setInterval(() => {
      form.querySelector("button").outerHTML = '<button type="submit" disabled>Loading…</button>';
      if (++redraws < 4) return;
      clearInterval(loading);
      form.innerHTML = `<p role="alert">${rejected ? "This phone number cannot receive SMS. Use another number." : "Unable to continue. Try again."}</p>${inputMarkup}<button type="submit">Proceed</button>`;
      form.querySelector("input").value = input.value;
      // An enabled replacement button and repeated unrelated DOM updates must not retry.
      let mutations = 0;
      const updates = setInterval(() => {
        document.body.append(document.createElement("span"));
        if (++mutations < 5) return;
        clearInterval(updates);
        window.__fixtureSettled = true;
      }, 25);
    }, 20);
  });
}

function refreshDocument({ field }) {
  const markup = field === "phone"
    ? '<input name="phoneNumber" type="tel" required>'
    : '<input name="code" autocomplete="one-time-code" pattern="[0-9]{6}" required>';
  document.body.innerHTML = `<form>${markup}<button type="submit">Continue</button></form>`;
  document.querySelector("form").addEventListener("submit", event => {
    event.preventDefault();
    void window.__record({
      kind: "submit", stage: field, value: document.querySelector("input").value,
      persisted: sessionStorage.getItem("codex-tools-submitted-" + field),
    });
  });
  let mutations = 0;
  const updates = setInterval(() => {
    document.body.append(document.createElement("span"));
    if (++mutations < 8) return;
    clearInterval(updates);
    window.__fixtureSettled = true;
  }, 25);
}

function manualDocument(options) {
  document.body.innerHTML = `<h1>${options.heading}</h1><p>${options.instructions}</p>
    <form>${options.field}<button type="submit">Continue</button></form>
    <button type="button">Use authenticator app instead</button>`;
  document.querySelector("form").addEventListener("submit", event => {
    event.preventDefault();
    void window.__record({ kind: "submit", stage: "manual" });
  });
  document.querySelectorAll("button").forEach(button => button.addEventListener("click", () => {
    void window.__record({ kind: "click", stage: "manual" });
  }));
  setTimeout(() => {
    document.body.append(document.createElement("span"));
    setTimeout(() => { window.__fixtureSettled = true; }, 150);
  }, 50);
}

function totpContinueDocument({ layout, redraw = false, hiddenSubmit = false }) {
  const field = '<label for="mfa-code">6 位验证码</label><input id="mfa-code" name="code" autocomplete="one-time-code" inputmode="numeric" pattern="[0-9]{6}" maxlength="6" required>';
  const button = `<button type="${layout === "associated-form" ? "submit" : "button"}" data-continue style="background: black; color: white">Continue</button>`;
  const challenge = layout === "without-form"
    ? `<div class="challenge-content"><div>${field}</div>${button}</div>`
    : `<form id="mfa-form">${field}${layout === "associated-form" ? button : ""}</form>${layout === "outside-form" ? button : ""}`;
  document.body.innerHTML = `<aside aria-label="Other panel">
      <button type="button" data-decoy>Continue</button>
      <button type="button" data-decoy>找不到验证码?</button>
      <button type="button" data-decoy>Use SMS</button>
      <button type="button" data-decoy>Verify you are human</button>
    </aside>
    <main><section aria-labelledby="mfa-heading">
      <h1 id="mfa-heading">查看你的身份验证器应用</h1>
      <p>输入身份验证器应用生成的 6 位验证码</p>
      ${challenge}
      <button type="button" data-decoy>找不到验证码?</button>
      <button type="button" data-decoy>Use SMS</button>
      <button type="button" data-decoy>Verify you are human</button>
    </section></main>`;
  const form = document.querySelector("#mfa-form");
  if (hiddenSubmit) form.insertAdjacentHTML("beforeend", '<button type="submit" hidden data-decoy>Continue</button>');
  if (redraw) {
    document.querySelector("#mfa-code").addEventListener("input", event => {
      const replacement = event.target.cloneNode(true);
      replacement.value = event.target.value;
      event.target.replaceWith(replacement);
      void window.__record({ kind: "redraw", value: replacement.value });
    }, { once: true });
  }
  const recordSubmission = () => {
    void window.__record({ kind: "submit", stage: "totp", value: document.querySelector("#mfa-code").value });
  };
  document.querySelector("[data-continue]").addEventListener("click", () => {
    void window.__record({ kind: "click", target: "continue" });
    if (layout !== "associated-form") recordSubmission();
  });
  form?.addEventListener("submit", event => {
    event.preventDefault();
    recordSubmission();
  });
  document.querySelectorAll("[data-decoy]").forEach(button => button.addEventListener("click", () => {
    void window.__record({ kind: "decoy", text: button.textContent });
  }));
  let mutations = 0;
  const updates = setInterval(() => {
    document.body.append(document.createElement("span"));
    if (++mutations < 12) return;
    clearInterval(updates);
    window.__fixtureSettled = true;
  }, 25);
}

function totpCommitDocument({ disabled }) {
  document.body.innerHTML = `<main>
    <h1>查看你的身份验证器应用</h1>
    <form>
      <label>验证码<input name="code" autocomplete="one-time-code" required pattern="[0-9]{6}"></label>
      <fieldset>
        <button type="submit" name="intent" value="verify"><span>继续</span></button>
      </fieldset>
      <button type="submit" name="intent" value="recover" formnovalidate>找不到验证码?</button>
    </form>
  </main>`;
  const form = document.querySelector("form");
  const input = form.elements.code;
  const pending = disabled && form.querySelector(disabled);
  if (pending) pending.disabled = true;
  let code = "";
  input.addEventListener(pending ? "input" : "blur", () => {
    setTimeout(() => {
      code = input.value;
      if (pending) pending.disabled = false;
    }, pending ? 50 : 0);
  });
  form.addEventListener("click", event => {
    const button = event.target.closest("button");
    if (button) void window.__record({ kind: "click", target: button.value });
  });
  form.addEventListener("submit", async event => {
    event.preventDefault();
    await window.__record({ kind: "submit", value: code, intent: event.submitter.value });
    window.__fixtureSettled = true;
  });
}

function throttledEmailDocument() {
  window.requestAnimationFrame = () => 1;
  document.body.innerHTML = `<form><input name="username" type="email" required>
    <fieldset disabled><button type="submit">Continue</button></fieldset>
    <button type="submit" formnovalidate>Recover</button></form>`;
  const form = document.querySelector("form");
  const input = form.querySelector("input");
  const button = form.querySelector("button");
  let filledAt;
  let enabledAt;
  input.addEventListener("input", () => {
    filledAt = performance.now();
    void window.__record({ kind: "filled", disabled: button.matches(":disabled") });
    setTimeout(() => {
      enabledAt = performance.now();
      form.querySelector("fieldset").disabled = false;
      void window.__record({ kind: "enabled", stage: "email" });
    }, 25);
  }, { once: true });
  form.addEventListener("submit", event => {
    event.preventDefault();
    void window.__record({
      kind: "submit", stage: "email", value: input.value, disabled: button.matches(":disabled"),
      submitter: event.submitter.innerText,
      elapsed: performance.now() - filledAt, waitedForEnable: enabledAt !== undefined,
    });
  });
  setTimeout(() => { window.__fixtureSettled = true; }, 200);
}

async function controlledReactDocument() {
  const { build } = await import("esbuild");
  const result = await build({
    stdin: {
      contents: `
        import React, { useState } from "react";
        import { createRoot } from "react-dom/client";
        const expected = ${JSON.stringify(credentials)};
        function App() {
          const [stage, setStage] = useState("email");
          const [value, setValue] = useState("");
          if (stage === "done") return <p>Complete</p>;
          const proceed = event => {
            event.preventDefault();
            void window.__record({ kind: "submit", stage, value });
            if (value !== expected[stage]) return;
            if (stage === "email") {
              history.replaceState(null, "", "/mfa-challenge");
              setValue("");
              setStage("totp");
            } else {
              setStage("done");
              window.__fixtureSettled = true;
            }
          };
          const input = <input key={stage} name={stage === "email" ? "username" : "code"}
            type={stage === "email" ? "email" : "text"} required value={value}
            autoComplete={stage === "email" ? "username" : "one-time-code"}
            pattern={stage === "totp" ? "[0-9]{6}" : undefined}
            onChange={event => setValue(event.target.value)} />;
          const button = <button type={stage === "email" ? "submit" : "button"}
            disabled={!value} onClick={proceed}>Continue</button>;
          return <main><section><h1>{stage === "totp" ? "查看你的身份验证器应用" : "Email"}</h1>
            {stage === "email" ? <form>{input}{button}</form> : <div>{input}{button}</div>}
          </section></main>;
        }
        createRoot(document.getElementById("root")).render(<App />);
      `,
      loader: "jsx", resolveDir: process.cwd(), sourcefile: "controlled-login-fixture.jsx",
    },
    bundle: true, write: false, format: "iife", platform: "browser",
    define: { "process.env.NODE_ENV": '"production"' },
  });
  return `<!doctype html><meta charset="utf-8"><div id="root"></div><script>${result.outputFiles[0].text}</script>`;
}

function phoneRetryDocument({ callback, rejectCount, reuseAlert = false, country = false }) {
  const countrySelect = country
    ? '<select name="country"><option value="US" selected>United States (+1)</option><option value="GB">United Kingdom (+44)</option><option value="PL">Poland (+48)</option><option value="PH">Philippines (+63)</option><option value="BR">Brazil (+55)</option></select>'
    : "";
  document.body.innerHTML = `<form id="phone-form">
    ${reuseAlert ? '<p role="alert" hidden></p>' : ""}
    ${countrySelect}
    <input name="phoneNumber" type="tel" autocomplete="tel" required>
    <button type="submit">Send SMS</button>
  </form>`;
  const form = document.querySelector("#phone-form");
  let attempts = 0;
  form.addEventListener("submit", async event => {
    event.preventDefault();
    const input = form.querySelector('input[name="phoneNumber"]');
    const select = form.querySelector("select");
    const button = form.querySelector('button[type="submit"]');
    attempts += 1;
    await window.__record({
      kind: "submit",
      stage: "phone",
      attempt: attempts,
      value: input.value,
      ...(select ? { country: select.value } : {}),
    });
    button.disabled = true;
    setTimeout(() => {
      if (attempts <= rejectCount) {
        if (reuseAlert) {
          const alert = form.querySelector('[role="alert"]');
          alert.textContent = "该手机号不可用，请更换其他手机号";
          alert.hidden = false;
          button.disabled = false;
        } else {
          form.innerHTML = `<p role="alert">This phone number cannot receive SMS. Use another number.</p>${countrySelect}<input name="phoneNumber" type="tel" autocomplete="tel" required><button type="submit">Send SMS</button>`;
          form.querySelector('input[name="phoneNumber"]').value = input.value;
          if (select) form.querySelector("select").value = select.value;
        }
        return;
      }
      history.replaceState(null, "", "/phone-verification");
      document.body.innerHTML = `<form id="sms-form"><input name="code" autocomplete="one-time-code" pattern="[0-9]{6}" required><button type="submit">Verify</button></form>`;
      document.querySelector("#sms-form").addEventListener("submit", async smsEvent => {
        smsEvent.preventDefault();
        await window.__record({
          kind: "submit",
          stage: "sms",
          value: document.querySelector('input[name="code"]').value,
        });
        location.assign(callback);
      });
    }, 45);
  });
}

async function withFixture(fixture, run, { holdFields = [], replacementPhones = [], initialPhone = null } = {}) {
  const context = await browser.newContext({ serviceWorkers: "block" });
  const page = await context.newPage();
  page.setDefaultTimeout(5000);
  const events = [];
  const errors = [];
  const requests = [];
  page.on("pageerror", error => errors.push(error.message));
  await page.exposeFunction("__record", event => { events.push(event); });
  await context.route("**/*", async route => {
    requests.push(route.request().url());
    await route.fulfill({ contentType: "text/html", body: fixture(new URL(route.request().url())) });
  });
  await page.addInitScript({ content: `
    window.__fixtureRequests = [];
    const __replacements = ${JSON.stringify(replacementPhones)};
    const __initialPhone = ${JSON.stringify(initialPhone)};
    window.__TAURI_INTERNALS__ = {
      invoke: async (command, { field, pageId, loginKey }) => {
        window.__fixtureRequests.push({ field, pageId });
        await window.__record({ kind: "request", command, field, pageId, loginKey });
        if (field === "rejected") {
          if (!__replacements.length) {
            throw new Error("Fixture phone number rejected; order cancelled and login stopped");
          }
          const next = __replacements.shift();
          await new Promise(resolve => setTimeout(resolve, 20));
          if (typeof next === "string") {
            window.__codexFill("rejected", next, pageId);
          } else {
            window.__codexFill("rejected", next.phone, pageId, next.meta);
          }
          return;
        }
        if (${JSON.stringify(holdFields)}.includes(field)) return;
        await new Promise(resolve => setTimeout(resolve, 20));
        if (field === "phone" && __initialPhone) {
          window.__codexFill("phone", __initialPhone.phone, pageId, __initialPhone.meta);
          return;
        }
        window.__codexFill(field, ${JSON.stringify(credentials)}[field], pageId);
      },
    };
    ${loginScript}
  ` });
  try {
    await run({ page, events, requests });
    assert.deepEqual(errors, [], "page errors");
    for (const event of events.filter(event => event.kind === "request")) {
      assert.equal(event.loginKey, "__CODEX_LOGIN_KEY__", "login key placeholder reaches the isolated mock");
    }
  } finally {
    await context.close();
  }
}

async function flow(mode, phone = false, country = false) {
  const stages = phone ? Object.keys(credentials) : ["email", "password", "totp"];
  const stagesByPath = {
    "/log-in": "email", "/log-in/password": "password", "/mfa-challenge/totp": "totp",
    "/add-phone": "phone", "/phone-verification": "sms",
  };
  await withFixture(url => url.origin === origin
    ? html(flowDocument, { mode, stage: stagesByPath[url.pathname], callback, phone, country })
    : '<!doctype html><form><input type="email"><button type="submit">Continue</button></form>',
  async ({ page, events, requests }) => {
    await page.goto(`${origin}/log-in`);
    await page.waitForURL(callback);
    await page.waitForLoadState("domcontentloaded");
    assert.equal(await page.locator("input").inputValue(), "", "callback must remain untouched");
    const fieldRequests = events.filter(event => event.kind === "request");
    assert.deepEqual(fieldRequests.map(({ kind, command, field }) => ({ kind, command, field })), stages.map(field => ({
      kind: "request", command: "request_login_field", field,
    })), "one credential request per stage, in order");
    for (const request of fieldRequests) assert.match(request.pageId, /^[0-9a-f-]{36}$/i, "request page identity");
    assert.deepEqual(events.filter(event => event.kind === "submit"), stages.map(stage => ({
      kind: "submit", stage,
      value: stage === "phone" && country ? credentials.phone.replace(/^\+44/, "") : credentials[stage],
      submitter: stage, disabled: false,
      ...(stage === "phone" && country ? { country: "GB" } : {}),
    })), "native form submit order, values, enabled submitters, and counts");
    assert.deepEqual(events.filter(event => event.kind === "country"), country ? [{ kind: "country", value: "GB" }] : [], "country selection change event");
    assert.equal(events.filter(event => event.kind === "decoy").length, 0, "unrelated Continue buttons");
    for (const stage of stages) {
      assert.ok(events.findIndex(event => event.kind === "enabled" && event.stage === stage)
        < events.findIndex(event => event.kind === "submit" && event.stage === stage), `${stage} waits for enabled button`);
    }
    assert.equal(requests.filter(url => url === callback).length, 1, "one callback navigation");
  });
}

const checks = [
  ["SPA email → password → TOTP → localhost callback", () => flow("spa")],
  ["document navigation email → password → TOTP → localhost callback", () => flow("document")],
  ["SPA email → password → TOTP → phone → SMS → localhost callback", () => flow("spa", true)],
  ["phone country select switches to GB and strips +44 before SMS", () => flow("document", true, true)],
  ...[
    ["Chinese authenticator MFA clicks its button once without a form", "without-form", false],
    ["authenticator MFA clicks Continue outside the input form in the same panel", "outside-form", false],
    ["authenticator MFA submits after an input event replaces the code input", "associated-form", true],
    ["an associated MFA form ignores Continue and alternate actions in other panels", "associated-form", false],
    ["a hidden native MFA submit does not block the visible Continue button", "outside-form", false, true],
  ].map(([name, layout, redraw, hiddenSubmit]) => [name, async () => {
    await withFixture(() => html(totpContinueDocument, { layout, redraw, hiddenSubmit }), async ({ page, events }) => {
      await page.goto(`${origin}/mfa-challenge`);
      await page.waitForFunction(() => window.__fixtureSettled);
      assert.equal(await page.locator('input[name="code"]').inputValue(), credentials.totp, "synthetic TOTP reaches the current input");
      assert.deepEqual(events.filter(event => event.kind === "request").map(event => event.field), ["totp"], "one TOTP request");
      assert.deepEqual(events.filter(event => event.kind === "click"), [{ kind: "click", target: "continue" }], "only the primary Continue is clicked once");
      assert.deepEqual(events.filter(event => event.kind === "submit"), [
        { kind: "submit", stage: "totp", value: credentials.totp },
      ], "Continue submits the current six-digit code once");
      assert.deepEqual(events.filter(event => event.kind === "decoy"), [], "other panels and alternate MFA actions stay untouched");
      assert.deepEqual(events.filter(event => event.kind === "redraw"), redraw ? [
        { kind: "redraw", value: credentials.totp },
      ] : [], "replacement input preserves the code");
    });
  }]),
  ...[
    ["Chinese MFA Continue submits the code committed on blur"],
    ["MFA waits for 继续 instead of submitting 找不到验证码", "button"],
    ["MFA waits for the fieldset containing 继续 to be enabled", "fieldset"],
  ].map(([name, disabled]) => [name, async () => {
    await withFixture(() => html(totpCommitDocument, { disabled }), async ({ page, events }) => {
      await page.goto(`${origin}/mfa-challenge`);
      await page.waitForFunction(() => window.__fixtureSettled);
      assert.equal(await page.locator('input[name="code"]').inputValue(), credentials.totp);
      assert.deepEqual(events.filter(event => event.kind !== "request"), [
        { kind: "click", target: "verify" },
        { kind: "submit", value: credentials.totp, intent: "verify" },
      ]);
    });
  }]),
  ["unfocused concurrent window still dispatches blur/focusout and clicks Continue on 2FA", async () => {
    const doc = () => `<!doctype html><html><head><meta charset="utf-8"></head><body>
      <main>
        <h1>查看你的身份验证器应用</h1>
        <form>
          <input name="code" autocomplete="one-time-code" required pattern="[0-9]{6}">
          <button type="submit" name="intent" value="verify" data-disabled="true"><span>继续</span></button>
          <button type="submit" name="intent" value="recover" formnovalidate>找不到验证码?</button>
        </form>
      </main>
      <script>
        document.hasFocus = () => false;
        const form = document.querySelector("form");
        const input = form.elements.code;
        const verify = form.querySelector('button[value="verify"]');
        let committed = "";
        input.addEventListener("focusout", () => {
          committed = input.value;
          verify.removeAttribute("data-disabled");
        });
        form.addEventListener("submit", async event => {
          event.preventDefault();
          await window.__record({ kind: "submit", value: committed, intent: event.submitter?.value });
          window.__fixtureSettled = true;
        });
      </script>
    </body></html>`;
    await withFixture(doc, async ({ page, events }) => {
      await page.goto(`${origin}/mfa-challenge`);
      await page.waitForFunction(() => window.__fixtureSettled);
      assert.deepEqual(events.filter(event => event.kind === "submit"), [
        { kind: "submit", value: credentials.totp, intent: "verify" },
      ]);
    });
  }],
  ["2FA submits when Continue is type=button alongside a formnovalidate recover submit and formatted input", async () => {
    const doc = () => `<!doctype html><html><head><meta charset="utf-8"></head><body>
      <main>
        <section>
          <h1>查看你的身份验证器应用</h1>
          <form novalidate>
            <input name="code" autocomplete="one-time-code" pattern="[0-9]{6}" required>
            <button type="submit" name="intent" value="recover" formnovalidate>找不到验证码?</button>
          </form>
        </section>
        <div>
          <button type="button" data-continue>继续</button>
        </div>
      </main>
      <script>
        const input = document.querySelector('input[name="code"]');
        input.addEventListener("input", () => {
          const digits = input.value.replace(/\\D/g, "");
          if (digits.length === 6) input.value = digits.slice(0, 3) + " " + digits.slice(3);
        });
        document.querySelector("[data-continue]").addEventListener("click", async () => {
          await window.__record({ kind: "submit", value: input.value });
          window.__fixtureSettled = true;
        });
      </script>
    </body></html>`;
    await withFixture(doc, async ({ page, events }) => {
      await page.goto(`${origin}/mfa-challenge`);
      await page.waitForFunction(() => window.__fixtureSettled);
      assert.deepEqual(events.filter(event => event.kind === "submit"), [
        { kind: "submit", value: "012 345" },
      ]);
    });
  }],
  ["2FA submits when Conform dispatches an internal __intent__ validate requestSubmit during input/blur", async () => {
    const doc = () => `<!doctype html><html><head><meta charset="utf-8"></head><body>
      <main>
        <h1>查看你的身份验证器应用</h1>
        <form novalidate>
          <input name="code" autocomplete="one-time-code">
          <button type="submit" name="intent" value="verify" disabled aria-disabled="true">继续</button>
          <button type="button">找不到验证码？</button>
        </form>
      </main>
      <script>
        const form = document.querySelector("form");
        const input = form.elements.code;
        const verify = form.querySelector('button[value="verify"]');
        input.addEventListener("blur", () => {
          const internal = document.createElement("button");
          internal.type = "submit";
          internal.name = "__intent__";
          internal.value = JSON.stringify({ type: "validate", payload: { name: "code" } });
          internal.hidden = true;
          form.appendChild(internal);
          form.requestSubmit(internal);
          internal.remove();
        });
        form.addEventListener("submit", async event => {
          event.preventDefault();
          if (event.submitter?.name === "__intent__") {
            verify.disabled = false;
            verify.setAttribute("aria-disabled", "false");
            return;
          }
          await window.__record({ kind: "submit", value: input.value, intent: event.submitter?.value });
          window.__fixtureSettled = true;
        });
      </script>
    </body></html>`;
    await withFixture(doc, async ({ page, events }) => {
      await page.goto(`${origin}/mfa-challenge/6af4148655808191aac407cd3c954985`);
      await page.waitForFunction(() => window.__fixtureSettled);
      assert.deepEqual(events.filter(event => event.kind === "submit"), [
        { kind: "submit", value: credentials.totp, intent: "verify" },
      ]);
    });
  }],
  ["phone verification clicks Send via SMS instead of Send via WhatsApp", async () => {
    const doc = () => `<!doctype html><html><head><meta charset="utf-8"></head><body>
      <main>
        <form>
          <select name="country"><option value="US" selected>US (+1)</option><option value="PL">Poland (+48)</option></select>
          <input name="phoneNumber" type="tel" autocomplete="tel" required>
          <button type="submit" name="intent" value="whatsapp">通过 WhatsApp 发送验证码</button>
          <button type="submit" name="intent" value="sms">通过短信发送验证码</button>
        </form>
      </main>
      <script>
        const form = document.querySelector("form");
        form.addEventListener("submit", async event => {
          event.preventDefault();
          await window.__record({
            kind: "submit",
            intent: event.submitter?.value,
            country: form.querySelector("select").value,
            value: form.querySelector("input").value,
          });
          window.__fixtureSettled = true;
        });
      </script>
    </body></html>`;
    await withFixture(doc, async ({ page, events }) => {
      await page.goto(`${origin}/add-phone`);
      await page.waitForFunction(() => window.__fixtureSettled);
      assert.deepEqual(events.filter(event => event.kind === "submit"), [
        { kind: "submit", intent: "sms", country: "PL", value: "501234567" },
      ]);
    }, { initialPhone: { phone: "+48501234567", meta: { iso: "PL", prefix: "+48" } } });
  }],
  ["phone verification switches channel radio from WhatsApp to SMS before clicking Continue", async () => {
    const doc = () => `<!doctype html><html><head><meta charset="utf-8"></head><body>
      <main>
        <form>
          <input name="phoneNumber" type="tel" autocomplete="tel" required>
          <label><input type="radio" name="channel" value="whatsapp" checked>通过 WhatsApp 发送</label>
          <label><input type="radio" name="channel" value="sms">通过短信发送验证码</label>
          <button type="submit">继续</button>
        </form>
      </main>
      <script>
        const form = document.querySelector("form");
        form.addEventListener("submit", async event => {
          event.preventDefault();
          const channel = form.querySelector('input[name="channel"]:checked')?.value;
          await window.__record({ kind: "submit", channel, value: form.querySelector('input[type="tel"]').value });
          window.__fixtureSettled = true;
        });
      </script>
    </body></html>`;
    await withFixture(doc, async ({ page, events }) => {
      await page.goto(`${origin}/add-phone`);
      await page.waitForFunction(() => window.__fixtureSettled);
      assert.deepEqual(events.filter(event => event.kind === "submit"), [
        { kind: "submit", channel: "sms", value: "+639171234567" },
      ]);
    }, { initialPhone: { phone: "+639171234567", meta: { iso: "PH", prefix: "+63" } } });
  }],
  ["phone verification answers No to 'Do you have WhatsApp?' before clicking Send via SMS", async () => {
    const doc = () => `<!doctype html><html><head><meta charset="utf-8"></head><body>
      <main>
        <form>
          <input name="phoneNumber" type="tel" autocomplete="tel" required>
          <fieldset>
            <legend>您有 WhatsApp 吗？</legend>
            <label><input type="radio" name="hasWhatsapp" value="yes" checked>是</label>
            <label><input type="radio" name="hasWhatsapp" value="no">否</label>
          </fieldset>
          <button type="submit" id="send">通过 WhatsApp 发送验证码</button>
        </form>
      </main>
      <script>
        const form = document.querySelector("form");
        const button = document.getElementById("send");
        for (const radio of form.querySelectorAll('input[name="hasWhatsapp"]')) {
          radio.addEventListener("change", () => {
            button.textContent = radio.value === "no" ? "通过短信发送验证码" : "通过 WhatsApp 发送验证码";
          });
        }
        form.addEventListener("submit", async event => {
          event.preventDefault();
          await window.__record({
            kind: "submit",
            hasWhatsapp: form.querySelector('input[name="hasWhatsapp"]:checked')?.value,
            buttonText: button.textContent,
          });
          window.__fixtureSettled = true;
        });
      </script>
    </body></html>`;
    await withFixture(doc, async ({ page, events }) => {
      await page.goto(`${origin}/add-phone`);
      await page.waitForFunction(() => window.__fixtureSettled);
      assert.deepEqual(events.filter(event => event.kind === "submit"), [
        { kind: "submit", hasWhatsapp: "no", buttonText: "通过短信发送验证码" },
      ]);
    }, { initialPhone: { phone: "+6281234567890", meta: { iso: "ID", prefix: "+62" } } });
  }],
  ["SMS verification resends via SMS (not WhatsApp) after countdown and submits code when received", async () => {
    const doc = () => `<!doctype html><html><head><meta charset="utf-8"></head><body>
      <main>
        <form id="sms-form">
          <input name="code" autocomplete="one-time-code" pattern="[0-9]{6}" maxlength="6" required>
          <button type="submit">继续</button>
          <button type="button" id="resend-wa">通过 WhatsApp 重新发送</button>
          <button type="button" id="resend-sms" disabled>重新发送验证码 (2s)</button>
        </form>
      </main>
      <script>
        sessionStorage.setItem("codex-tools-automatic-phone", "+48501234567");
        const form = document.getElementById("sms-form");
        const resendWa = document.getElementById("resend-wa");
        const resendSms = document.getElementById("resend-sms");
        resendWa.addEventListener("click", () => void window.__record({ kind: "resend", channel: "whatsapp" }));
        resendSms.addEventListener("click", () => {
          void window.__record({ kind: "resend", channel: "sms" });
          window.__resent = true;
        });
        form.addEventListener("submit", async event => {
          event.preventDefault();
          await window.__record({ kind: "submit", code: form.querySelector("input").value });
          window.__fixtureSettled = true;
        });
      </script>
    </body></html>`;
    await withFixture(doc, async ({ page, events }) => {
      await page.goto(`${origin}/phone-verification`);
      await page.waitForFunction(() => window.__fixtureRequests.some(request => request.field === "sms"));
      const pageId = await page.evaluate(() => window.__fixtureRequests.find(request => request.field === "sms").pageId);

      // Trigger resend while countdown/disabled is still active.
      await page.evaluate(() => window.__codexResendSms());
      await page.waitForTimeout(40);
      assert.equal(events.filter(event => event.kind === "resend").length, 0, "must wait until countdown clears and resend enables");

      // Enable SMS resend button and clear countdown text.
      await page.evaluate(() => {
        const btn = document.getElementById("resend-sms");
        btn.disabled = false;
        btn.textContent = "重新发送验证码";
      });
      await page.waitForFunction(() => window.__resent);
      assert.deepEqual(events.filter(event => event.kind === "resend"), [
        { kind: "resend", channel: "sms" },
      ]);

      // Deliver SMS code after resend and verify submission.
      await page.evaluate(({ value, current }) => window.__codexFill("sms", value, current), {
        value: credentials.sms,
        current: pageId,
      });
      await page.waitForFunction(() => window.__fixtureSettled);
      assert.deepEqual(events.filter(event => event.kind === "submit"), [
        { kind: "submit", code: credentials.sms },
      ]);
    }, { holdFields: ["sms"] });
  }],
  ["email submission stays under 100ms without animation frames and waits for an enabled button", async () => {
    await withFixture(() => html(throttledEmailDocument), async ({ page, events }) => {
      await page.goto(`${origin}/log-in`);
      await page.waitForFunction(() => window.__fixtureSettled, null, { polling: 10 });
      assert.deepEqual(events.filter(event => event.kind === "request").map(event => event.field), ["email"]);
      assert.deepEqual(events.filter(event => event.kind === "filled"), [{ kind: "filled", disabled: true }]);
      const submissions = events.filter(event => event.kind === "submit");
      assert.equal(submissions.length, 1, "one automatic submission without an animation callback");
      const { elapsed, ...submission } = submissions[0];
      assert.deepEqual(submission, {
        kind: "submit", stage: "email", value: credentials.email, disabled: false, submitter: "Continue", waitedForEnable: true,
      });
      assert.ok(elapsed < 100, `local fill-to-submit took ${elapsed.toFixed(1)}ms`);
      assert.ok(events.findIndex(event => event.kind === "enabled") < events.findIndex(event => event.kind === "submit"), "submit waits for asynchronous enablement");
    });
  }],
  ["React 19 controlled email and TOTP click handlers receive the latest state", async () => {
    const document = await controlledReactDocument();
    await withFixture(() => document, async ({ page, events }) => {
      await page.goto(`${origin}/log-in`);
      await page.waitForFunction(() => window.__fixtureSettled);
      assert.deepEqual(events.filter(event => event.kind === "request").map(event => event.field), ["email", "totp"]);
      assert.deepEqual(events.filter(event => event.kind === "submit"), [
        { kind: "submit", stage: "email", value: credentials.email },
        { kind: "submit", stage: "totp", value: credentials.totp },
      ], "each onClick observes the controlled value exactly once");
    });
  }],
  ["loading redraws and a returned error do not resubmit", async () => {
    await withFixture(() => html(errorDocument), async ({ page, events }) => {
      await page.goto(`${origin}/log-in`);
      await page.waitForFunction(() => window.__fixtureSettled);
      assert.deepEqual(events.filter(event => event.kind === "request").map(event => event.field), ["email"]);
      assert.deepEqual(events.filter(event => event.kind === "submit"), [
        { kind: "submit", stage: "email", value: credentials.email },
      ]);
    });
  }],
  ["phone form loading redraws and failure do not resubmit", async () => {
    await withFixture(() => html(errorDocument, { field: "phone" }), async ({ page, events }) => {
      await page.goto(`${origin}/add-phone`);
      await page.waitForFunction(() => window.__fixtureSettled);
      assert.deepEqual(events.filter(event => event.kind === "request").map(event => event.field), ["phone"]);
      assert.deepEqual(events.filter(event => event.kind === "submit"), [
        { kind: "submit", stage: "phone", value: credentials.phone },
      ]);
    });
  }],
  ["a rejected phone number reports once without another phone or SMS attempt", async () => {
    await withFixture(() => html(errorDocument, { field: "phone", rejected: true }), async ({ page, events }) => {
      await page.goto(`${origin}/add-phone`);
      await page.waitForFunction(() => window.__fixtureSettled);
      assert.match(await page.getByRole("alert").innerText(), /number cannot receive SMS/);
      const fieldRequests = events.filter(event => event.kind === "request");
      assert.deepEqual(fieldRequests.map(event => event.field), ["phone", "rejected"], "one rejection report without retrying phone or requesting SMS");
      assert.equal(fieldRequests[1].pageId, fieldRequests[0].pageId, "rejection belongs to the same document");
      assert.deepEqual(events.filter(event => event.kind === "submit"), [
        { kind: "submit", stage: "phone", value: credentials.phone },
      ]);
    });
  }],
  ["rejected phone numbers cancel and rebuy until SMS succeeds (DOM replace + country select)", async () => {
    const replacements = ["+447700900202", "+447700900303"];
    await withFixture(
      url => url.origin === origin
        ? html(phoneRetryDocument, { callback, rejectCount: 2, reuseAlert: false, country: true })
        : '<!doctype html><p>done</p>',
      async ({ page, events }) => {
        await page.goto(`${origin}/add-phone`);
        await page.waitForURL(callback);
        assert.deepEqual(
          events.filter(event => event.kind === "request").map(event => event.field),
          ["phone", "rejected", "rejected", "sms"],
        );
        assert.deepEqual(events.filter(event => event.kind === "submit"), [
          { kind: "submit", stage: "phone", attempt: 1, value: "7700900123", country: "GB" },
          { kind: "submit", stage: "phone", attempt: 2, value: "7700900202", country: "GB" },
          { kind: "submit", stage: "phone", attempt: 3, value: "7700900303", country: "GB" },
          { kind: "submit", stage: "sms", value: credentials.sms },
        ]);
      },
      { replacementPhones: replacements },
    );
  }],
  ["rejected phone numbers retry when the same alert element stays mounted with Chinese text", async () => {
    const replacements = ["+447700900404", "+447700900505"];
    await withFixture(
      url => url.origin === origin
        ? html(phoneRetryDocument, { callback, rejectCount: 2, reuseAlert: true, country: false })
        : '<!doctype html><p>done</p>',
      async ({ page, events }) => {
        await page.goto(`${origin}/add-phone`);
        await page.waitForURL(callback);
        assert.deepEqual(
          events.filter(event => event.kind === "request").map(event => event.field),
          ["phone", "rejected", "rejected", "sms"],
        );
        assert.deepEqual(events.filter(event => event.kind === "submit"), [
          { kind: "submit", stage: "phone", attempt: 1, value: credentials.phone },
          { kind: "submit", stage: "phone", attempt: 2, value: "+447700900404" },
          { kind: "submit", stage: "phone", attempt: 3, value: "+447700900505" },
          { kind: "submit", stage: "sms", value: credentials.sms },
        ]);
      },
      { replacementPhones: replacements },
    );
  }],
  ["rejected phone numbers switch dynamically across non-UK countries (PL -> PH -> BR)", async () => {
    await withFixture(
      url => url.origin === origin
        ? html(phoneRetryDocument, { callback, rejectCount: 2, reuseAlert: false, country: true })
        : '<!doctype html><p>done</p>',
      async ({ page, events }) => {
        await page.goto(`${origin}/add-phone`);
        await page.waitForURL(callback);
        assert.deepEqual(
          events.filter(event => event.kind === "request").map(event => event.field),
          ["phone", "rejected", "rejected", "sms"],
        );
        assert.deepEqual(events.filter(event => event.kind === "submit"), [
          { kind: "submit", stage: "phone", attempt: 1, value: "501234567", country: "PL" },
          { kind: "submit", stage: "phone", attempt: 2, value: "9171234567", country: "PH" },
          { kind: "submit", stage: "phone", attempt: 3, value: "11999990000", country: "BR" },
          { kind: "submit", stage: "sms", value: credentials.sms },
        ]);
      },
      {
        initialPhone: { phone: "+48501234567", meta: { iso: "PL", prefix: "+48" } },
        replacementPhones: [
          { phone: "+639171234567", meta: { iso: "PH", prefix: "+63" } },
          { phone: "+5511999990000", meta: { iso: "BR", prefix: "+55" } },
        ],
      },
    );
  }],
  ["phone and SMS automatic submissions remain once-only across document refresh", async () => {
    await withFixture(url => html(refreshDocument, { field: url.pathname === "/add-phone" ? "phone" : "sms" }),
    async ({ page, events }) => {
      for (const [path, field] of [["/add-phone", "phone"], ["/phone-verification", "sms"]]) {
        await page.goto(origin + path);
        await page.waitForFunction(() => window.__fixtureSettled);
        assert.deepEqual(events.filter(event => event.kind === "submit" && event.stage === field), [
          { kind: "submit", stage: field, value: credentials[field], persisted: "1" },
        ], `${field} records submission before the native submit event`);
        await page.reload();
        await page.waitForFunction(() => window.__fixtureSettled);
        assert.equal(await page.locator("input").inputValue(), "", `${field} stays untouched after refresh`);
        assert.equal(await page.evaluate(key => sessionStorage.getItem(key), `codex-tools-submitted-${field}`), "1");
        assert.deepEqual(await page.evaluate(() => window.__fixtureRequests), [], `${field} is not requested again`);
        assert.equal(events.filter(event => event.kind === "submit" && event.stage === field).length, 1, `${field} is not submitted again`);
      }
      assert.deepEqual(events.filter(event => event.kind === "request").map(event => event.field), ["phone", "sms"]);
    });
  }],
  ["an SMS response for the previous document is discarded after refresh", async () => {
    await withFixture(url => url.origin === origin
      ? html(flowDocument, { mode: "document", stage: url.pathname === "/add-phone" ? "phone" : "sms", phone: true, callback })
      : '<!doctype html><input type="email">',
    async ({ page, events }) => {
      await page.goto(`${origin}/add-phone`);
      await page.waitForFunction(() => window.__fixtureRequests.some(request => request.field === "sms"));
      const oldPageId = await page.evaluate(() => window.__fixtureRequests.find(request => request.field === "sms").pageId);
      await page.reload();
      await page.waitForFunction(() => window.__fixtureRequests.some(request => request.field === "sms"));
      const pageId = await page.evaluate(() => window.__fixtureRequests.find(request => request.field === "sms").pageId);
      assert.notEqual(pageId, oldPageId, "refresh creates a new response identity");
      await page.evaluate(previous => {
        window.__codexFill("sms", "999999", previous);
        document.body.append(document.createElement("span"));
        requestAnimationFrame(() => requestAnimationFrame(() => { window.__staleResponseSettled = true; }));
      }, oldPageId);
      await page.waitForFunction(() => window.__staleResponseSettled);
      assert.equal(await page.locator('input[name="code"]').inputValue(), "", "old page must not populate the refreshed SMS field");
      assert.equal(events.filter(event => event.kind === "submit" && event.stage === "sms").length, 0);
      await page.evaluate(({ value, current }) => window.__codexFill("sms", value, current), { value: credentials.sms, current: pageId });
      await page.waitForURL(callback);
      assert.deepEqual(events.filter(event => event.kind === "request").map(event => event.field), ["phone", "sms", "sms"]);
      assert.deepEqual(events.filter(event => event.kind === "submit").map(({ stage, value }) => ({ stage, value })), [
        { stage: "phone", value: credentials.phone }, { stage: "sms", value: credentials.sms },
      ]);
    }, { holdFields: ["sms"] });
  }],
  ["editing the automatic phone number prevents requesting an SMS for the old order", async () => {
    const editedPhone = "+447700900999";
    await withFixture(() => html(flowDocument, { mode: "spa", stage: "phone", phone: true, phoneEdit: true, callback }),
    async ({ page, events }) => {
      await page.goto(`${origin}/add-phone`);
      await page.waitForFunction(phone => document.querySelector('input[name="phoneNumber"]')?.value === phone, credentials.phone);
      await page.locator('input[name="phoneNumber"]').fill(editedPhone);
      await page.evaluate(() => { document.querySelector('#login [type="submit"]').disabled = false; });
      await page.waitForFunction(() => window.__fixtureSettled);
      assert.equal(new URL(page.url()).pathname, "/phone-verification");
      assert.deepEqual(events.filter(event => event.kind === "phone-edit"), [{ kind: "phone-edit", trusted: true, value: editedPhone }]);
      assert.deepEqual(events.filter(event => event.kind === "request").map(event => event.field), ["phone"], "edited destination must not request old-order SMS");
      assert.deepEqual(events.filter(event => event.kind === "submit").map(({ stage, value }) => ({ stage, value })), [
        { stage: "phone", value: editedPhone },
      ]);
      assert.equal(await page.locator('input[name="code"]').inputValue(), "");
    });
  }],
];

const manualCases = [
  ["SMS verification", "/mfa-challenge/sms", "Check your SMS", "Enter the code sent to your phone"],
  ["SMS with an authenticator alternative", "/mfa-challenge", "Check your SMS", "Enter the code sent to your phone"],
  ["email MFA verification", "/mfa-challenge/email", "Check your email", "Enter the code sent to your email"],
  ["email verification", "/email-verification", "Check your email", "Enter the code sent to your email"],
  ["existing phone MFA verification", "/mfa-challenge/phone", "Verify your phone", "Enter your phone verification code"],
  ["human verification", "/challenge", "Verify you are human", "Complete this verification"],
  ["final OAuth authorization", "/authorize", "Authorize access", "Review and confirm access"],
];
for (const [name, path, heading, instructions] of manualCases) {
  checks.push([`${name} is not filled or submitted`, async () => {
    const field = path === "/authorize" ? '<input type="email">' : '<input name="code" autocomplete="one-time-code">';
    await withFixture(() => html(manualDocument, { heading, instructions, field }), async ({ page, events }) => {
      await page.goto(origin + path);
      await page.waitForFunction(() => window.__fixtureSettled);
      assert.equal(await page.locator("input").inputValue(), "");
      assert.deepEqual(events, []);
    });
  }]);
}

checks.push(["foreign origins and same/cross-origin iframes remain untouched", async () => {
  const form = '<form><input type="email"><button type="submit">Continue</button></form>';
  await withFixture(url => url.pathname === "/frames"
    ? `<!doctype html><iframe src="${origin}/log-in"></iframe><iframe src="https://other.example.org/log-in"></iframe>`
    : `<!doctype html>${form}`,
  async ({ page, events }) => {
    for (const url of ["https://auth.openai.com.example.org/log-in", "http://auth.openai.com/log-in", "https://other.example.org/log-in"]) {
      await page.goto(url);
      assert.equal(await page.locator("input").inputValue(), "");
    }
    await page.goto(`${origin}/frames`);
    await page.frameLocator("iframe").first().locator("input").waitFor();
    await page.frameLocator("iframe").last().locator("input").waitFor();
    assert.equal(await page.frameLocator("iframe").first().locator("input").inputValue(), "");
    assert.equal(await page.frameLocator("iframe").last().locator("input").inputValue(), "");
    assert.deepEqual(events, []);
  });
}]);

const failures = [];
try {
  for (const [name, run] of checks) {
    try {
      await run();
      console.log(`PASS ${name}`);
    } catch (error) {
      failures.push({ name, error });
      console.error(`FAIL ${name}\n${error.stack}`);
    }
  }
} finally {
  await browser.close();
}
assert.equal(failures.length, 0, `${failures.length}/${checks.length} automatic login checks failed`);
console.log(`${checks.length} isolated automatic login checks passed; all HTTP requests fulfilled locally`);

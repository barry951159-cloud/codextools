(() => {
  const origin = "https://auth.openai.com";
  if (window !== window.top || location.origin !== origin) return;
  const loginKey = "__CODEX_LOGIN_KEY__";

  const requested = new Set();
  const submitted = new Set(["phone", "sms"].filter(field =>
    sessionStorage.getItem("codex-tools-submitted-" + field)));
  const pageId = crypto.randomUUID();
  const phoneKey = "codex-tools-automatic-phone";
  const phoneStepPattern = /^\/(?:add-phone|phone-number|phone-verification|verify-phone)(?:\/|$)/;
  const rejectionPattern = /(?:phone|number|sms|voip|virtual|短信|号码|手机号|电话).*(?:cannot|can't|couldn't|could not|unable|not supported|unsupported|not available|unavailable|invalid|not valid|try another|another number|different number|other number|already|linked|maximum|too many|limit|blocked|failed|无法|不能|不支持|不可用|无效|更换|换一个|换个|其他|已被|已绑定|上限|失败)|(?:cannot|can't|couldn't|could not|unable|not supported|unsupported|not available|unavailable|invalid|not valid|try another|another number|different number|other number|already|linked|maximum|too many|limit|blocked|failed|无法|不能|不支持|不可用|无效|更换|换一个|换个|其他|已被|已绑定|上限|失败).*(?:phone|number|sms|voip|virtual|短信|号码|手机号|电话)/i;
  const whatsappPattern = /whatsapp/i;
  const smsChannelPattern = /(?:sms|text\s*message|短信)/i;
  const resendSmsPattern = /(?:resend|send\s*(?:a\s*)?new\s*code|send\s*again|重新发送|重发|再送信|재전송|다시\s*보내기|отправить.*повторно|повторно)/i;
  const countdownPattern = /(?:\(\s*\d+\s*[s秒]?\s*\)|\b\d+\s*(?:s|sec|seconds?|秒)\b)/i;
  const noOptionPattern = /^(?:no|false|否|没有|不是)$/i;
  let prepared = null;
  let queued = false;
  let filling = false;
  let resendPending = false;
  let staleAlerts = new Map();
  let smsChannelToggled = new WeakSet();
  let phoneSubmitSawLoading = false;
  const isVisible = element => element.getClientRects().length > 0 && getComputedStyle(element).visibility !== "hidden";
  const visible = (selector) => Array.from(document.querySelectorAll(selector))
    .find(input => !input.disabled && !input.readOnly && isVisible(input));
  const enabled = element => !element.matches(':disabled, [aria-disabled="true"], [data-disabled="true"], [aria-busy="true"]');
  const controls = elements => Array.from(elements).filter(element =>
    (((element instanceof HTMLButtonElement || element instanceof HTMLInputElement) &&
      (element.type === "submit" || element.type === "button")) ||
      element.getAttribute?.("role") === "button") &&
    isVisible(element));
  const buttonText = element =>
    (element.innerText || element.textContent || element.value || element.getAttribute?.("aria-label") || "")
      .replace(/[\u200b-\u200f\u202a-\u202e\u2060\u2066-\u2069]/g, "")
      .replace(/\s+/g, " ")
      .trim();
  const buttonDescriptor = element =>
    `${buttonText(element)} ${element.value || ""} ${element.name || ""} ${element.getAttribute?.("data-dd-action-name") || ""}`;
  const isWhatsAppButton = element => whatsappPattern.test(buttonDescriptor(element));
  const isSmsButton = element => !isWhatsAppButton(element) && smsChannelPattern.test(buttonDescriptor(element));
  const isResendControl = element => !isWhatsAppButton(element) && resendSmsPattern.test(buttonDescriptor(element));
  const hasCountdown = element => countdownPattern.test(buttonText(element));
  const continueText = /^(continue|next|sign in|log in|verify|verify code|confirm|submit|send code|send sms|继续|继续登录|下一步|登录|验证|验证并继续|确认|确认并继续|提交|发送验证码|发送短信|続行|次へ|ログイン|確認|계속|다음|로그인|확인|продолжить|далее|войти|подтвердить)$/i;
  const matchesContinueText = element => continueText.test(buttonText(element));

  function loginField() {
    const path = location.pathname;
    if (/^\/log-in(?:\/|$)/.test(path)) {
      const password = visible('input[type="password"]:not([autocomplete="new-password"])');
      if (password) return ["password", password];
      const email = visible('input[type="email"],input[name="username"],input[autocomplete="username"]');
      if (email) return ["email", email];
    }
    const phoneStep = phoneStepPattern.test(path);
    if (phoneStep) {
      const phone = visible('input[type="tel"]:not([autocomplete="one-time-code"]),input[autocomplete="tel"],input[name="phoneNumber"]');
      if (phone && phone.name !== "code") return ["phone", phone];
    }
    const code = visible('input[autocomplete="one-time-code"],input[name="code"],input[name="totp"]');
    if (!code) return [];
    if (phoneStep && sessionStorage.getItem(phoneKey)) return ["sms", code];
    if (/\/totp(?:\/|$)/i.test(path) || code.name === "totp") return ["totp", code];
    if (!/\/mfa(?:-|\/|$)/.test(path) || /\/(sms|email|phone)(?:\/|$)/.test(path)) return [];
    const authenticator = /authenticator app|authentication app|身份验证器|身份验证应用|验证器应用|認証アプリ|인증 앱|приложени[яе] для аутентификации/i;
    const instructions = document.querySelectorAll("h1, h2, p, label");
    const matches = Array.from(instructions).some(el =>
      !el.querySelector("a, button") && authenticator.test(el.innerText || el.textContent || ""));
    return matches ? ["totp", code] : [];
  }

  function ensureSmsChannelSelected(input) {
    const scope = input.form ?? input.closest('[role="dialog"], main, [role="main"]') ?? document.body;
    const labelledByText = element => (element.getAttribute("aria-labelledby") || "")
      .split(/\s+/).map(id => id && document.getElementById(id)?.innerText).filter(Boolean);
    const isNoToWhatsApp = (element, parts) => {
      if (!parts.some(part => noOptionPattern.test(part.trim()))) return false;
      const group = element.closest('fieldset, [role="radiogroup"]') ?? element.parentElement?.parentElement;
      return Boolean(group && whatsappPattern.test(group.innerText || group.textContent || ""));
    };
    for (const radio of scope.querySelectorAll('input[type="radio"]')) {
      if (radio.disabled || radio.checked || smsChannelToggled.has(radio)) continue;
      const parts = [
        radio.value,
        radio.getAttribute("aria-label"),
        ...labelledByText(radio),
        radio.closest("label")?.innerText,
        ...Array.from(radio.labels ?? []).map(label => label.innerText),
      ].filter(Boolean);
      const labelText = parts.join(" ");
      if ((smsChannelPattern.test(labelText) && !whatsappPattern.test(labelText)) || isNoToWhatsApp(radio, parts)) {
        smsChannelToggled.add(radio);
        radio.click();
        return true;
      }
    }
    for (const radio of scope.querySelectorAll('[role="radio"][aria-checked="false"]')) {
      if (!isVisible(radio) || !enabled(radio) || smsChannelToggled.has(radio)) continue;
      const parts = [
        radio.innerText || radio.textContent,
        radio.getAttribute("aria-label"),
        radio.getAttribute("data-value"),
        ...labelledByText(radio),
      ].filter(Boolean);
      const labelText = parts.join(" ");
      if ((smsChannelPattern.test(labelText) && !whatsappPattern.test(labelText)) || isNoToWhatsApp(radio, parts)) {
        smsChannelToggled.add(radio);
        radio.click();
        return true;
      }
    }
    for (const toggle of scope.querySelectorAll('input[type="checkbox"]:checked, [role="switch"][aria-checked="true"]')) {
      if (toggle.disabled || !enabled(toggle) || smsChannelToggled.has(toggle)) continue;
      if (toggle.getAttribute("role") === "switch" && !isVisible(toggle)) continue;
      const labelText = [
        toggle.value,
        toggle.innerText || toggle.textContent,
        toggle.getAttribute("aria-label"),
        ...labelledByText(toggle),
        toggle.closest("label")?.innerText,
        ...Array.from(toggle.labels ?? []).map(label => label.innerText),
      ].filter(Boolean).join(" ");
      if (whatsappPattern.test(labelText) && !smsChannelPattern.test(labelText)) {
        smsChannelToggled.add(toggle);
        toggle.click();
        return true;
      }
    }
    return false;
  }

  function submitButton(field, input) {
    const form = input.form ?? input.closest("form");
    const buttons = form ? controls(form.elements) : [];
    if (field === "phone") {
      const nonWhatsAppButtons = buttons.filter(element => !isWhatsAppButton(element));
      const nonWhatsAppSubmits = nonWhatsAppButtons.filter(element => element.type === "submit");
      const smsSubmit = nonWhatsAppSubmits.find(isSmsButton);
      if (smsSubmit) return smsSubmit;
      const smsButton = nonWhatsAppButtons.find(isSmsButton);
      if (smsButton) return smsButton;
      const panel = input.closest('[role="dialog"], main, [role="main"]') ?? input.closest("section") ?? document.body;
      for (let container = input.parentElement; container; container = container.parentElement) {
        const panelSms = controls(container.querySelectorAll('button, input[type="submit"], input[type="button"], [role="button"]'))
          .filter(element => (!form || !element.form || element.form === form) && isSmsButton(element));
        if (panelSms.length === 1) return panelSms[0];
        if (container === panel) break;
      }
      const continueSubmit = nonWhatsAppSubmits.find(matchesContinueText);
      if (continueSubmit) return continueSubmit;
      const validatingSubmits = nonWhatsAppSubmits.filter(element => !element.formNoValidate);
      if (validatingSubmits.length === 1) return validatingSubmits[0];
      if (nonWhatsAppSubmits.length === 1) return nonWhatsAppSubmits[0];
      return undefined;
    }
    const submits = buttons.filter(element => element.type === "submit");
    const continueSubmit = submits.find(matchesContinueText);
    if (continueSubmit) return continueSubmit;
    const validatingSubmits = submits.filter(element => !element.formNoValidate);
    if (validatingSubmits.length === 1) return validatingSubmits[0];
    if (field !== "totp" && submits.length === 1) return submits[0];
    if (field === "totp") {
      const continueButton = buttons.find(matchesContinueText);
      if (continueButton) return continueButton;
      const panel = input.closest('[role="dialog"], main, [role="main"]') ?? input.closest('section') ?? document.body;
      for (let container = input.parentElement; container; container = container.parentElement) {
        const candidates = controls(container.querySelectorAll('button, input[type="submit"], input[type="button"], [role="button"]'))
          .filter(element => (!form || !element.form || element.form === form) && matchesContinueText(element));
        if (candidates.length === 1) return candidates[0];
        if (container === panel) break;
      }
    }
    return undefined;
  }

  function resendButton(input) {
    const scope = input.form ?? input.closest('[role="dialog"], main, [role="main"]') ?? document.body;
    const candidates = Array.from(
      scope.querySelectorAll('button, input[type="button"], input[type="submit"], [role="button"], a'),
    ).filter(element => isVisible(element) && isResendControl(element));
    return candidates.find(isSmsButton) ?? candidates[0];
  }

  function rejectionAlerts(input) {
    const candidates = new Set(
      document.querySelectorAll('[role="alert"], [aria-live="assertive"], [aria-live="polite"]')
    );
    if (input && input.getAttribute("aria-invalid") === "true") {
      const describedBy = input.getAttribute("aria-describedby");
      if (describedBy) {
        for (const id of describedBy.split(/\s+/)) {
          const el = id && document.getElementById(id);
          if (el) candidates.add(el);
        }
      }
    }
    return Array.from(candidates).filter(element =>
      isVisible(element) && rejectionPattern.test(element.innerText || element.textContent || "")
    );
  }

  function findCountryOption(select, value, meta) {
    const options = Array.from(select.options);
    const iso = meta?.iso ? String(meta.iso).trim().toUpperCase() : "";
    const rawPrefix = meta?.prefix
      ? String(meta.prefix).trim()
      : (value.startsWith("+44") ? "+44" : "");
    const digits = rawPrefix.replace(/^\+/, "");
    const isoAliases = iso === "GB"
      ? ["GB", "UK"]
      : iso
        ? [iso]
        : (digits === "44" ? ["GB", "UK"] : []);
    if (isoAliases.length) {
      const byIso = options.find(option => isoAliases.includes(option.value.trim().toUpperCase()));
      if (byIso) return { option: byIso, digits };
    }
    if (digits) {
      const prefixPattern = new RegExp(`\\(\\+${digits}\\)|\\+${digits}(?!\\d)`);
      const byCode = options.find(option => {
        const optionValue = option.value.trim();
        return optionValue === digits || optionValue === "+" + digits;
      }) || options.find(option => prefixPattern.test(option.textContent || ""));
      if (byCode) return { option: byCode, digits };
    }
    return null;
  }

  window.__codexResendSms = () => {
    if (location.origin !== origin) return;
    resendPending = true;
    schedule();
  };

  window.__codexFill = async (field, value, requestPage = pageId, meta = null) => {
    const isReplacement = field === "rejected";
    const targetField = isReplacement ? "phone" : field;
    const [current, input] = loginField();
    if (requestPage !== pageId || location.origin !== origin || current !== targetField) return;
    if (targetField === "sms") resendPending = false;
    if (isReplacement) {
      if (!requested.has("rejected") || !sessionStorage.getItem(phoneKey)) return;
      requested.add("phone");
      submitted.delete("phone");
      sessionStorage.removeItem("codex-tools-submitted-phone");
      phoneSubmitSawLoading = false;
    } else if (submitted.has(targetField)) {
      return;
    }
    if (targetField === "phone") {
      sessionStorage.setItem(phoneKey, value);
      smsChannelToggled = new WeakSet();
    }
    if (targetField === "phone" && input.form) {
      for (const select of input.form.querySelectorAll("select")) {
        const match = findCountryOption(select, value, meta);
        if (match) {
          Object.getOwnPropertyDescriptor(HTMLSelectElement.prototype, "value").set.call(select, match.option.value);
          select.dispatchEvent(new Event("change", { bubbles: true }));
          if (match.digits) {
            value = value.replace(new RegExp(`^\\+?${match.digits}`), "");
          }
          break;
        }
      }
    }
    filling = true;
    try {
      if (targetField === "totp") {
        input.focus();
        if (!document.hasFocus()) {
          input.dispatchEvent(new FocusEvent("focus", { bubbles: false }));
          input.dispatchEvent(new FocusEvent("focusin", { bubbles: true }));
        }
      }
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value").set.call(input, value);
      input.dispatchEvent(new Event("input", { bubbles: true }));
      input.dispatchEvent(new Event("change", { bubbles: true }));
      if (targetField === "totp") {
        input.blur();
        if (!document.hasFocus()) {
          input.dispatchEvent(new FocusEvent("blur", { bubbles: false }));
          input.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
        }
      } else {
        input.focus();
      }
    } finally {
      filling = false;
    }
    const initialValue = input.value;
    if (targetField === "totp") {
      // Let the page commit the code before a DOM mutation can trigger submission.
      await new Promise(resolve => setTimeout(resolve, 50));
    }
    const [latestField, latestInput] = loginField();
    const activeInput = latestField === targetField && latestInput ? latestInput : input;
    prepared = { field: targetField, value: activeInput.value || initialValue, input: activeInput };
    schedule();
  };

  function fill() {
    const [field, input] = loginField();
    if (sessionStorage.getItem(phoneKey) && submitted.has("phone") && !requested.has("rejected")) {
      if (field === "phone") {
        const btn = submitButton("phone", input);
        const btnReady = Boolean(btn && enabled(btn));
        if (!btnReady) phoneSubmitSawLoading = true;
        const alerts = rejectionAlerts(input);
        if (!alerts.length) {
          staleAlerts.clear();
        } else {
          const hasFreshAlert =
            alerts.some(el => !staleAlerts.has(el) || staleAlerts.get(el) !== (el.innerText || el.textContent || "")) ||
            (phoneSubmitSawLoading && btnReady);
          if (hasFreshAlert) {
            requested.add("rejected");
            void window.__TAURI_INTERNALS__.invoke("request_login_field", { field: "rejected", pageId, loginKey }).catch(() => {});
            return;
          }
        }
      } else if (!field && phoneStepPattern.test(location.pathname)) {
        phoneSubmitSawLoading = true;
      }
    }
    if (!field || submitted.has(field)) {
      if (field !== "sms" || submitted.has("sms")) resendPending = false;
      return;
    }
    if (resendPending) {
      if (field !== "sms" || prepared?.field === "sms") {
        resendPending = false;
      } else {
        const resend = resendButton(input);
        if (resend && enabled(resend) && !hasCountdown(resend)) {
          resendPending = false;
          resend.click();
          return;
        }
      }
    }
    if (!requested.has(field)) {
      requested.add(field);
      void window.__TAURI_INTERNALS__.invoke("request_login_field", { field, pageId, loginKey }).catch(() => {});
      return;
    }
    if (prepared?.field !== field || !input.value) return;
    const formNoValidate = Boolean((input.form ?? input.closest("form"))?.noValidate);
    if (!formNoValidate && !input.validity.valid) return;
    if (field === "totp"
      ? input.value.replace(/\D/g, "") !== prepared.value.replace(/\D/g, "")
      : input !== prepared.input) return;
    if (field === "phone" && ensureSmsChannelSelected(input)) {
      schedule();
      return;
    }
    const button = submitButton(field, input);
    if (!button || !enabled(button)) return;
    if (button.type === "submit" && button.form && !button.formNoValidate && !button.form.noValidate &&
      Array.from(button.form.elements).some(element => element.willValidate && !element.validity.valid)) return;
    if (field === "phone") {
      staleAlerts = new Map(rejectionAlerts(input).map(el => [el, el.innerText || el.textContent || ""]));
      phoneSubmitSawLoading = false;
      requested.delete("rejected");
    }
    submitted.add(field);
    if (field === "phone" || field === "sms") sessionStorage.setItem("codex-tools-submitted-" + field, "1");
    prepared = null;
    button.click();
  }

  function schedule() {
    if (queued) return;
    queued = true;
    queueMicrotask(() => {
      queued = false;
      fill();
    });
  }

  function start() {
    const observer = new MutationObserver(schedule);
    observer.observe(document.body, {
      childList: true, characterData: true, subtree: true, attributes: true,
      attributeFilter: ["disabled", "aria-disabled", "data-disabled", "aria-busy", "aria-checked", "aria-invalid", "aria-describedby", "hidden", "class", "style", "type", "form", "pattern", "required", "name", "autocomplete"],
    });
    document.addEventListener("submit", event => {
      if (filling || event.submitter?.name === "__intent__") return;
      const [field, input] = loginField();
      if (event.isTrusted && field && event.target === input.form) submitted.add(field);
    }, true);
    document.addEventListener("input", event => {
      const [field, input] = loginField();
      if (event.isTrusted && field === "phone" && event.target === input) sessionStorage.removeItem(phoneKey);
    }, true);
    fill();
  }

  if (document.readyState === "loading") {
    window.addEventListener("DOMContentLoaded", start, { once: true });
  } else {
    start();
  }
})();

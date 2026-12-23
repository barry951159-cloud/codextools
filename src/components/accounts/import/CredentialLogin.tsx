import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useMemo, useRef, useState, type FormEvent } from "react";
import { useI18n } from "../../../i18n/I18nProvider";
import { getAccountImportCopy } from "./copy";
import "./credentialLogin.css";

type CredentialLoginProps = {
  formId: string;
  busy: boolean;
  onLogin: (credentials: string) => Promise<void>;
};

type CredentialConfig = {
  path: string;
  content: string;
};

type LoginPhase =
  | "waiting"
  | "buying"
  | "phone"
  | "replacing-phone"
  | "waiting-sms"
  | "resending-sms"
  | "restarting-sms-timeout"
  | "sms"
  | "importing"
  | "succeeded"
  | "failed"
  | "cancelled"
  | "order-close-failed";

type SmsProvider = "smspool" | "fivesim";

type SmsConfigStatus = {
  provider: SmsProvider;
  smspoolSaved: boolean;
  smspoolConfigPath: string;
  fivesimSaved: boolean | null;
};

type LoginProgress = {
  flowId?: string | null;
  email?: string | null;
  phase: LoginPhase;
  provider?: SmsProvider | null;
  orderId: string | number | null;
  phone: string | null;
  price: number | null;
  error?: string | null;
};

function providerLabel(provider?: SmsProvider | null): string {
  return provider === "fivesim" ? "5SIM" : "SMSPool";
}

const TERMINAL_PHASES = new Set<LoginPhase>(["succeeded", "failed", "cancelled"]);

function countCredentialLines(value: string): number {
  let count = 0;
  for (const line of value.split(/\r?\n/)) {
    if (line.trim() !== "") count += 1;
  }
  return count;
}

export function CredentialLogin({ formId, busy, onLogin }: CredentialLoginProps) {
  const { locale } = useI18n();
  const text = getAccountImportCopy(locale);
  const [credentials, setCredentials] = useState("");
  const [savedContent, setSavedContent] = useState("");
  const [configPath, setConfigPath] = useState("");
  const [configBusy, setConfigBusy] = useState(false);
  const [configSavedNotice, setConfigSavedNotice] = useState(false);
  const [error, setError] = useState("");
  const [flows, setFlows] = useState<LoginProgress[]>([]);

  const accountCount = useMemo(() => countCredentialLines(credentials), [credentials]);
  const configDirty = credentials.replace(/\r\n/g, "\n") !== savedContent;

  useEffect(() => {
    let disposed = false;
    void invoke<CredentialConfig>("load_credential_config").then(
      (config) => {
        if (disposed) return;
        setConfigPath(config.path);
        setCredentials(config.content);
        setSavedContent(config.content);
      },
      (reason) => {
        if (!disposed) setError(String(reason));
      },
    );
    return () => {
      disposed = true;
    };
  }, []);

  useEffect(() => {
    if (!configSavedNotice) return;
    const timer = window.setTimeout(() => setConfigSavedNotice(false), 2500);
    return () => window.clearTimeout(timer);
  }, [configSavedNotice]);

  useEffect(() => {
    let disposed = false;
    const listener = listen<LoginProgress>("credential-login-progress", (event) => {
      if (disposed) return;
      const payload = event.payload;
      setFlows((current) => {
        const key = payload.flowId ?? "";
        const index = current.findIndex((item) => (item.flowId ?? "") === key);
        if (index === -1) return [...current, payload];
        const next = current.slice();
        const resetOrder = payload.phase === "waiting";
        next[index] = {
          ...next[index],
          ...payload,
          provider: resetOrder ? null : (payload.provider ?? next[index].provider),
          orderId: resetOrder ? null : (payload.orderId ?? next[index].orderId),
          phone: resetOrder ? null : (payload.phone ?? next[index].phone),
          price: resetOrder ? null : (payload.price ?? next[index].price),
        };
        return next;
      });
    });
    return () => {
      disposed = true;
      void listener.then((unlisten) => unlisten());
    };
  }, []);

  async function saveConfig() {
    setConfigBusy(true);
    setError("");
    try {
      const saved = await invoke<CredentialConfig>("save_credential_config", {
        content: credentials,
      });
      setConfigPath(saved.path);
      setCredentials(saved.content);
      setSavedContent(saved.content);
      setConfigSavedNotice(true);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setConfigBusy(false);
    }
  }

  async function reloadConfig() {
    setConfigBusy(true);
    setError("");
    setConfigSavedNotice(false);
    try {
      const loaded = await invoke<CredentialConfig>("load_credential_config");
      setConfigPath(loaded.path);
      setCredentials(loaded.content);
      setSavedContent(loaded.content);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setConfigBusy(false);
    }
  }

  async function openConfig() {
    setConfigBusy(true);
    setError("");
    try {
      const openedPath = await invoke<string>("open_credential_config");
      setConfigPath(openedPath);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setConfigBusy(false);
    }
  }

  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    setError("");
    setFlows([]);
    try {
      await onLogin(credentials);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    }
  }

  const multiBatch = flows.length > 1;
  const singleFlow = !multiBatch ? flows[0] : undefined;
  const showBatchSummary = multiBatch && (busy || flows.some((flow) => flow.phase === "failed"));

  return (
    <div className="addAccountPanelBody">
      <form id={formId} onSubmit={submit} autoComplete="off">
        <label className="addOauthField">
          <span className="credentialFieldHeader">
            <span className="addOauthFieldLabel">{text.credentialLabel}</span>
            {accountCount > 0 && (
              <span className="credentialAccountCount">{text.credentialCount(accountCount)}</span>
            )}
          </span>
          <textarea
            name="credentials"
            className="addOauthTextarea credentialTextarea"
            value={credentials}
            placeholder={text.credentialFormat}
            rows={5}
            spellCheck={false}
            disabled={busy || configBusy}
            required
            onChange={(event) => {
              setCredentials(event.currentTarget.value);
              setError("");
              setConfigSavedNotice(false);
              if (!busy) setFlows([]);
            }}
          />
        </label>
        <div className="addApiActionRow credentialConfigActions">
          <button
            className="ghost addAccountSecondaryAction"
            type="button"
            disabled={busy || configBusy || !configDirty}
            onClick={() => void saveConfig()}
          >
            {text.credentialSaveConfig}
          </button>
          <button
            className="ghost addAccountSecondaryAction"
            type="button"
            disabled={busy || configBusy}
            onClick={() => void openConfig()}
          >
            {text.credentialOpenConfig}
          </button>
          <button
            className="ghost addAccountSecondaryAction"
            type="button"
            disabled={busy || configBusy}
            onClick={() => void reloadConfig()}
          >
            {text.credentialReloadConfig}
          </button>
          {configSavedNotice && (
            <span className="addAccountRouteDescription" role="status">
              {text.credentialSavedConfig}
            </span>
          )}
        </div>
        {configPath && (
          <code className="credentialConfigPath" title={configPath}>
            {configPath}
          </code>
        )}
        {error && (
          <div className="uiFormMessage isError" role="alert">
            {error}
          </div>
        )}
      </form>
      <p className="addAccountRouteDescription">{text.credentialHint}</p>
      {busy && !multiBatch && <LoginTotp flowId={singleFlow?.flowId ?? undefined} />}
      {busy && singleFlow && <LoginSmsProgress progress={singleFlow} />}
      {showBatchSummary && <BatchLoginProgress flows={flows} busy={busy} />}
      <SmsOrderPanel />
    </div>
  );
}

const TOTP_STEP_MS = 30_000;

function LoginSmsProgress({ progress }: { progress: LoginProgress }) {
  const { locale } = useI18n();
  const text = getAccountImportCopy(locale);
  if (progress.phase === "waiting") return null;
  return (
    <div className="addOauthStatus smsOrderResult" role="status">
      <p>{text.automaticSmsStages[progress.phase]}</p>
      {progress.orderId !== null && (
        <p>
          {providerLabel(progress.provider)} #{progress.orderId} · {progress.phone} · ${progress.price}
        </p>
      )}
    </div>
  );
}

function BatchLoginProgress({ flows, busy }: { flows: LoginProgress[]; busy: boolean }) {
  const { locale } = useI18n();
  const text = getAccountImportCopy(locale);
  return (
    <ul className="credentialBatchList" role="status">
      {flows.map((flow, index) => {
        const key = flow.flowId || String(index);
        const active = busy && !TERMINAL_PHASES.has(flow.phase);
        const stageText = flow.error || text.automaticSmsStages[flow.phase];
        return (
          <li key={key} className={`credentialBatchRow is-${flow.phase}`}>
            <div className="credentialBatchInfo">
              <span className="credentialBatchEmail">{flow.email || `#${index + 1}`}</span>
              <span className="credentialBatchStage">
                {stageText}
                {flow.orderId !== null &&
                  ` · ${providerLabel(flow.provider)} #${flow.orderId} (${flow.phone})`}
              </span>
            </div>
            {active && flow.flowId && <LoginTotp flowId={flow.flowId} compact />}
          </li>
        );
      })}
    </ul>
  );
}

function LoginTotp({ flowId, compact = false }: { flowId?: string; compact?: boolean }) {
  const { locale } = useI18n();
  const text = getAccountImportCopy(locale);
  const [result, setResult] = useState<{ code: string | null; expiresAt: number }>();

  useEffect(() => {
    if (!result) return;
    const timer = window.setTimeout(() => setResult(undefined), result.expiresAt - Date.now());
    return () => window.clearTimeout(timer);
  }, [result]);

  async function showCode() {
    const now = Date.now();
    const expiresAt = now + TOTP_STEP_MS - (now % TOTP_STEP_MS);
    const args = flowId ? { flowId } : undefined;
    const code = await invoke<string | null>("current_login_totp", args).catch(() => null);
    setResult({ code, expiresAt });
  }

  return (
    <div className={compact ? "loginTotp isCompact" : "addOauthActionRow loginTotp"}>
      <button className="ghost" type="button" onClick={showCode}>
        {text.showTotp}
      </button>
      <span role="status" className="addAccountRouteDescription">
        {result && (result.code ? <strong>{result.code}</strong> : text.totpPending)}
      </span>
    </div>
  );
}

type SmsOrder = { phone: string; code: string | null; status: string };

function SmsOrderPanel() {
  const { copy, locale } = useI18n();
  const text = getAccountImportCopy(locale);
  const tokenInput = useRef<HTMLInputElement>(null);
  const orderInput = useRef<HTMLInputElement>(null);
  const [provider, setProvider] = useState<SmsProvider>("smspool");
  const [smspoolSaved, setSmspoolSaved] = useState(false);
  const [smspoolConfigPath, setSmspoolConfigPath] = useState("");
  const [fivesimSaved, setFivesimSaved] = useState<boolean | null>(null);
  const [hasInput, setHasInput] = useState(false);
  const [loading, setLoading] = useState(false);
  const [order, setOrder] = useState<SmsOrder | null>(null);
  const [error, setError] = useState("");

  useEffect(() => {
    let disposed = false;
    void invoke<SmsConfigStatus>("load_sms_config").then(
      (config) => {
        if (disposed) return;
        setProvider(config.provider);
        setSmspoolSaved(config.smspoolSaved);
        setSmspoolConfigPath(config.smspoolConfigPath);
        setFivesimSaved(config.fivesimSaved);
      },
      (reason) => {
        if (!disposed) setError(String(reason));
      },
    );
    return () => {
      disposed = true;
    };
  }, []);

  const isSmspool = provider === "smspool";
  const currentSaved = isSmspool ? smspoolSaved : fivesimSaved;
  const canSaveSecret = isSmspool ? hasInput : fivesimSaved !== null && hasInput;

  async function switchProvider(next: SmsProvider) {
    if (next === provider || loading) return;
    setLoading(true);
    setError("");
    setOrder(null);
    try {
      const updated = await invoke<SmsConfigStatus>("set_sms_provider", { provider: next });
      setProvider(updated.provider);
      setSmspoolSaved(updated.smspoolSaved);
      setSmspoolConfigPath(updated.smspoolConfigPath);
      setFivesimSaved(updated.fivesimSaved);
      if (tokenInput.current) tokenInput.current.value = "";
      if (orderInput.current) orderInput.current.value = "";
      setHasInput(false);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setLoading(false);
    }
  }

  async function saveSecret() {
    const input = tokenInput.current!;
    const secret = input.value.trim();
    setLoading(true);
    setError("");
    try {
      if (isSmspool) {
        const updated = await invoke<SmsConfigStatus>("save_smspool_key", { apiKey: secret });
        setSmspoolSaved(updated.smspoolSaved);
        setSmspoolConfigPath(updated.smspoolConfigPath);
      } else {
        await invoke("save_fivesim_token", { token: secret });
        setFivesimSaved(true);
      }
      input.value = "";
      setHasInput(false);
    } catch (reason) {
      setError(String(reason));
    } finally {
      setLoading(false);
    }
  }

  async function openSmspoolConfig() {
    setLoading(true);
    setError("");
    try {
      const openedPath = await invoke<string>("open_smspool_config");
      setSmspoolConfigPath(openedPath);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setLoading(false);
    }
  }

  function clearResult() {
    setOrder(null);
    setError("");
  }

  async function checkOrder(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    const data = new FormData(event.currentTarget);
    const secret = String(data.get("token")).trim();
    const orderId = String(data.get("orderId")).trim();
    setLoading(true);
    setError("");
    try {
      setOrder(
        isSmspool
          ? await invoke<SmsOrder>("read_smspool_order", { apiKey: secret, orderId })
          : await invoke<SmsOrder>("read_fivesim_order", { token: secret, orderId }),
      );
    } catch (reason) {
      setOrder(null);
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setLoading(false);
    }
  }

  return (
    <details className="addOauthFallback">
      <summary>{text.smsPanel}</summary>
      <form
        className="addOauthFallbackBody"
        onSubmit={checkOrder}
        onChange={clearResult}
        autoComplete="off"
      >
        <div className="smsProviderRow">
          <span className="addOauthFieldLabel">{text.smsProvider}</span>
          <div className="smsProviderSwitch" role="group" aria-label={text.smsProvider}>
            <button
              type="button"
              className={isSmspool ? "primary smsProviderButton" : "ghost smsProviderButton"}
              aria-pressed={isSmspool}
              disabled={loading}
              onClick={() => void switchProvider("smspool")}
            >
              SMSPool
            </button>
            <button
              type="button"
              className={!isSmspool ? "primary smsProviderButton" : "ghost smsProviderButton"}
              aria-pressed={!isSmspool}
              disabled={loading}
              onClick={() => void switchProvider("fivesim")}
            >
              5SIM
            </button>
          </div>
        </div>
        <div className="smsOrderFields">
          <label className="addOauthField">
            <span className="addOauthFieldLabel">
              {isSmspool ? "SMSPool API Key" : "5SIM API Token"}
            </span>
            <input
              className="addOauthInput"
              name="token"
              type="password"
              ref={tokenInput}
              placeholder={currentSaved ? text.smsSavedToken : undefined}
              required={!currentSaved}
              disabled={loading}
              onChange={(event) => setHasInput(!!event.currentTarget.value.trim())}
            />
          </label>
          <label className="addOauthField">
            <span className="addOauthFieldLabel">{text.smsOrder}</span>
            <input
              className="addOauthInput"
              name="orderId"
              type="text"
              ref={orderInput}
              inputMode={isSmspool ? undefined : "numeric"}
              required
              disabled={loading}
            />
          </label>
        </div>
        <div className="addApiActionRow">
          <button className="ghost addAccountSecondaryAction" disabled={loading} type="submit">
            {loading ? copy.topBar.refreshing : order ? copy.topBar.manualRefresh : text.smsCheck}
          </button>
          {canSaveSecret && (
            <button
              className="ghost addAccountSecondaryAction"
              disabled={loading}
              type="button"
              onClick={() => void saveSecret()}
            >
              {text.smsSaveToken}
            </button>
          )}
          {isSmspool && (
            <button
              className="ghost addAccountSecondaryAction"
              disabled={loading}
              type="button"
              onClick={() => void openSmspoolConfig()}
            >
              {text.credentialOpenConfig}
            </button>
          )}
        </div>
        {isSmspool && smspoolConfigPath && (
          <code className="credentialConfigPath" title={smspoolConfigPath}>
            {smspoolConfigPath}
          </code>
        )}
        {error && (
          <div className="uiFormMessage isError" role="alert">
            {error}
          </div>
        )}
        {order && (
          <div className="addOauthStatus smsOrderResult" role="status">
            <p>
              {text.smsPhone} <strong>{order.phone}</strong> · {order.status}
            </p>
            {order.code ? (
              <p>
                {text.smsCode} <strong>{order.code}</strong>
              </p>
            ) : (
              <p>{text.smsPending}</p>
            )}
          </div>
        )}
      </form>
    </details>
  );
}

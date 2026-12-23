import { trayPreviews } from "./trayPreviews";
import { createClaudeMockBackend } from "./claudeMockBackend";
import { createAntigravityMockBackend } from "./antigravityMockBackend";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { emit } from "@tauri-apps/api/event";
import type { WarmupPreview } from "../../src/hooks/useWarmupPreviews";
import { accounts as fixtures, analytics, tokenUsage, now } from "./fixtures";
import {
  DEFAULT_SETTINGS,
  DEFAULT_API_PROXY_STATUS,
  DEFAULT_CLOUDFLARED_STATUS,
} from "./defaults";
import type { AppSettings } from "../../src/types/app";
import type { ApiAccountEdit } from "../../src/hooks/useApiAccountEditor";
import { version } from "../../package.json";

export function installPreviewBackend() {
  const params = new URLSearchParams(location.search);
  let pendingRecovery = params.get("pendingRecovery") === "1";
  let accounts = structuredClone(fixtures);
  const previews = new Map<string, WarmupPreview>();
  const accountCount = Number(params.get("accounts"));
  if (accountCount > 0 && accountCount <= 1000) {
    accounts = Array.from({ length: accountCount }, (_, index) => ({
      ...structuredClone(fixtures[0]),
      id: `synthetic-${index}`,
      accountKey: `synthetic-${index}`,
      label: `synthetic-${String(index).padStart(3, "0")}@example.com`,
      email: `synthetic-${String(index).padStart(3, "0")}@example.com`,
      isCurrent: index === 0,
      addedAt: now + index,
    }));
  }
  if (params.get("scenario") === "empty") accounts = [];
  if (params.get("scenario") === "no-active")
    accounts.forEach((a) => {
      a.isCurrent = false;
    });
  if (params.get("scenario") === "unknown")
    accounts.forEach((a) => {
      a.usage = null;
    });
  let settings: AppSettings = {
    ...DEFAULT_SETTINGS,
    codexAnalyticsWeeklyBudgetUsd: 50,
    preserveLocalProjects: params.get("preserve") !== "0",
  };
  const claudeCommand = createClaudeMockBackend();
  const antigravityCommand = createAntigravityMockBackend();
  const commands: string[] = [];
  let fastMode = false;
  let finishLogin: (outcome: "cancel" | "failed" | "added" | "updated" | "partial") => void;
  let smsProvider: "smspool" | "fivesim" = "smspool";
  let savedSmspoolKey = false;
  const smspoolConfigPath = "C:/preview/smspool.json";
  let savedToken = false;
  let savedCredentialConfig = "";
  const credentialConfigPath = "C:/preview/credential-accounts.txt";
  const calls: { command: string; payload: unknown }[] = [];
  const proxyStatus = params.get("proxy") === "bound"
    ? {
        ...DEFAULT_API_PROXY_STATUS,
        running: true,
        port: 8787,
        baseUrl: "http://127.0.0.1:8787/v1",
        apiKey: "sk-preview-only",
        codexProxyBound: true,
        codexProxyRestoreAvailable: true,
        codexProxyBaseUrl: "http://127.0.0.1:8787/v1",
      }
    : DEFAULT_API_PROXY_STATUS;
  Object.assign(window, { __previewCommands: commands, __previewCalls: calls,
    __credentialLoginProgress: (
      phase: string,
      extra?: { flowId?: string | null; email?: string | null; error?: string | null },
    ) => emit("credential-login-progress", {
      flowId: extra?.flowId ?? null,
      email: extra?.email ?? null,
      phase,
      orderId: null,
      phone: null,
      price: null,
      error: extra?.error ?? null,
    }),
  });
  mockWindows("main");
  mockIPC(
    async (command, payload) => {
      commands.push(command);
      if (command === "load_credential_config") {
        return { path: credentialConfigPath, content: savedCredentialConfig };
      }
      if (command === "save_credential_config") {
        savedCredentialConfig = String(payload?.content ?? "").replace(/\r\n/g, "\n");
        return { path: credentialConfigPath, content: savedCredentialConfig };
      }
      if (command === "open_credential_config") {
        return credentialConfigPath;
      }
      if (command === "login_with_credentials") {
        const lines = String(payload?.credentials ?? "")
          .split(/\r?\n/)
          .map(line => line.trim())
          .filter(Boolean);
        if (lines.length > 1) {
          for (let index = 0; index < lines.length; index += 1) {
            const email = lines[index].split("----")[0]?.trim() || `account-${index + 1}@example.org`;
            void emit("credential-login-progress", {
              flowId: `flow-${index + 1}`,
              email,
              phase: "waiting",
              orderId: null,
              phone: null,
              price: null,
              error: null,
            });
          }
        }
        return new Promise((resolve) => {
          finishLogin = outcome => {
            if (outcome === "cancel") return resolve(null);
            if (outcome === "partial" && lines.length > 1) {
              const failedEmail = lines[1].split("----")[0]?.trim() || "second@example.org";
              return resolve({
                totalCount: lines.length,
                importedCount: lines.length - 1,
                updatedCount: 0,
                failures: [{ source: failedEmail, error: "Preview import failed" }],
              });
            }
            const count = Math.max(1, lines.length);
            resolve({
              totalCount: count,
              importedCount: outcome === "added" ? count : 0,
              updatedCount: outcome === "updated" ? count : 0,
              failures: outcome === "failed" ? [{ source: "oauth-callback", error: "Preview import failed" }] : [],
            });
          };
          Object.assign(window, { __finishCredentialLogin: finishLogin });
        });
      }
      if (command === "cancel_credential_login") return finishLogin("cancel");
      if (command === "import_auth_json_accounts") {
        const items = payload?.items as { source: string; content: string }[];
        const sources = items.map(({ source }) => source);
        const archives = items.filter(item => item.content.startsWith("data:")).map(item => item.source);
        calls.push({ command, payload: { sources, archives } });
        return { totalCount: items.length, importedCount: items.length, updatedCount: 0, failures: [] };
      }
      if (command === "current_login_totp") return payload?.flowId === "flow-2" ? "654321" : "012345";
      if (command === "load_sms_config") {
        return {
          provider: smsProvider,
          smspoolSaved: savedSmspoolKey,
          smspoolConfigPath,
          fivesimSaved: savedToken,
        };
      }
      if (command === "set_sms_provider") {
        smsProvider = payload?.provider === "fivesim" ? "fivesim" : "smspool";
        return {
          provider: smsProvider,
          smspoolSaved: savedSmspoolKey,
          smspoolConfigPath,
          fivesimSaved: savedToken,
        };
      }
      if (command === "save_smspool_key") {
        savedSmspoolKey = Boolean(String(payload?.apiKey ?? "").trim());
        return {
          provider: smsProvider,
          smspoolSaved: savedSmspoolKey,
          smspoolConfigPath,
          fivesimSaved: savedToken,
        };
      }
      if (command === "open_smspool_config") return smspoolConfigPath;
      if (command === "read_smspool_order") {
        if (!payload?.apiKey && !savedSmspoolKey) throw new Error("API Key required");
        const received = commands.filter(name => name === command).length > 1;
        return { phone: "+639171234567", code: received ? "001234" : null, status: received ? "COMPLETED" : "PENDING" };
      }
      if (command === "fivesim_token_saved") return savedToken;
      if (command === "save_fivesim_token") {
        savedToken = Boolean(payload?.token);
        return null;
      }
      if (command === "read_fivesim_order") {
        if (!payload?.token && !savedToken) throw new Error("Token required");
        const received = commands.filter(name => name === command).length > 1;
        return { phone: "+15550101000", code: received ? "001234" : null, status: received ? "RECEIVED" : "PENDING" };
      }
      const claudeResult = claudeCommand(command, payload);
      if (claudeResult !== undefined) return claudeResult;
      calls.push({ command, payload: structuredClone(payload) });
      const antigravityResult = antigravityCommand(command, payload);
      if (antigravityResult !== undefined) return antigravityResult;
      if (command === "recover_local_project_switch") {
        await new Promise((resolve) => setTimeout(resolve, 200));
        if (params.get("recoveryError") === "externalChange") throw new Error("PROJECT_SHARING_EXTERNAL_CHANGE /synthetic/private-state");
        const recovered = pendingRecovery;
        pendingRecovery = false;
        return recovered;
      }
      if (pendingRecovery && !command.startsWith("plugin:")) throw new Error("PROJECT_SHARING_RECOVERY_REQUIRED /synthetic/private-state");
      if (command === "preview_local_project_switch") {
        if (params.get("previewError")) throw new Error(`PROJECT_SHARING_${params.get("previewError")} /synthetic/private-state`);
        if (accounts.find((a) => a.id === payload?.id)?.sourceKind === "relay") throw new Error("PROJECT_SHARING_UNSUPPORTED_ROUTE");
        return {
          projectCount: 24, threadLinkCount: 81, unassignedThreadCount: 4,
          retainedTargetProjectCount: params.get("emptyTarget") === "1" ? 0 : 3,
          requiresMergeConfirmation: params.get("emptyTarget") !== "1",
          previewFingerprint: "synthetic-project-preview-v1", noOp: false,
        };
      }
      if (command === "list_accounts" || command === "refresh_all_usage")
        return structuredClone(accounts);
      if (command === "use_reset_credit") {
        const account = accounts.find(a => a.id === payload?.id);
        const credits = account?.usage?.resetCredits;
        if (!account || !credits) throw new Error("Preview credit unavailable");
        const card = credits.credits.find(c => c.id === payload?.creditId && c.status === "available");
        if (!card) throw new Error("Preview card unavailable");
        card.status = "redeemed";
        credits.availableCount = Math.max(0, (credits.availableCount ?? 0) - 1);
        return { code: "reset", windowsReset: 2, accounts: structuredClone(accounts), refreshError: null };
      }
      if (command === "get_app_settings") return settings;
      if (command === "update_app_settings") {
        settings = { ...settings, ...(payload?.patch as Partial<AppSettings>) };
        return settings;
      }
      if (command === "get_codex_token_usage") return tokenUsage;
      if (
        command === "get_cached_codex_cost_analytics" ||
        command === "refresh_codex_cost_analytics"
      ) {
        if (new URLSearchParams(location.search).get("scenario") === "pagination") {
          return {
            ...analytics,
            sessions: Array.from({length: 53}, (_, index) => ({
              ...analytics.sessions[0], sessionId: `session-${String(index + 1).padStart(3, "0")}`,
              projectName: `Project ${index + 1}`,
            })),
            projects: Array.from({length: 13}, (_, index) => ({
              ...analytics.projects[0], projectName: `Project ${index + 1}`, projectPath: `/preview/project-${index + 1}`,
            })),
          };
        }
        return analytics;
      }
      if (command === "get_api_proxy_status" || command === "bind_codex_to_api_proxy") return proxyStatus;
      if (command === "codex_fast_mode") {
        if (!proxyStatus.codexProxyBound) return null;
        if (typeof payload?.enabled === "boolean") fastMode = payload.enabled;
        return fastMode;
      }
      if (command === "get_cloudflared_status")
        return DEFAULT_CLOUDFLARED_STATUS;
      if (command === "get_api_proxy_supported_models")
        return ["gpt-6-astra", "gpt-6.1-sol", "gpt-6-sol", "gpt-6-luna", "gpt-5.6-sol", "gpt-5.6-terra", "gpt-5.6-luna", "gpt-5.5", "gpt-5.4", "gpt-image-2"];
      if (
        [
          "list_api_proxy_keys",
          "get_api_proxy_key_usage_logs",
          "list_installed_editor_apps",
        ].includes(command)
      )
        return [];
      if (command === "get_api_proxy_usage_stats")
        return {
          updatedAt: now,
          rangeSeconds: 86400,
          bucketSeconds: 3600,
          series: [],
          keySeries: [],
        };
      if (command === "is_opencode_desktop_app_installed")
        return params.get("opencode") === "installed";
      if (command === "plugin:window|is_minimized" || command === "get_windows_widgets_enabled")
        return false;
      if (command === "plugin:app|version") return version;
      if (command === "plugin:app|name") return "Codex Tools Preview";
      if (command === "get_runtime_platform") return params.get("platform") ?? "macos";
      if (command === "get_tray_visual_previews") return trayPreviews;
      if (command === "is_debug_build") return params.get("debug") === "1";
      if (command === "plugin:updater|check") return null;
      if (command === "update_account_label") {
        accounts.forEach((a) => {
          if (a.accountKey === payload?.accountKey)
            a.label = String(payload?.label);
        });
        return payload?.label;
      }
      if (command === "update_api_account") {
        const input = payload?.input as ApiAccountEdit;
        accounts.forEach((a) => {
          if (a.id === payload?.id && a.sourceKind === "relay") {
            a.label = input.label;
            a.apiBaseUrl = input.baseUrl;
            a.modelName = input.modelName;
          }
        });
        return null;
      }
      if (command === "update_account_api_proxy_enabled") {
        if (params.get("proxy-toggle") === "delayed")
          await new Promise((resolve) => setTimeout(resolve, 2500));
        if (params.get("proxy-toggle") === "failed")
          throw new Error("Preview proxy participation save failed");
        accounts.forEach((a) => {
          if (a.accountKey === payload?.accountKey)
            a.apiProxyEnabled = Boolean(payload?.enabled);
        });
        return payload?.enabled;
      }
      if (command === "switch_account_and_launch") {
        if (settings.preserveLocalProjects) {
          if (params.get("switchError")) throw new Error(`PROJECT_SHARING_${params.get("switchError")} /synthetic/private-state`);
          if (payload?.localProjectPreviewFingerprint !== "synthetic-project-preview-v1") throw new Error("PROJECT_SHARING_PREVIEW_CHANGED");
          if (params.get("emptyTarget") !== "1" && payload?.acceptLocalProjectMerge !== true) throw new Error("PROJECT_SHARING_CONFIRMATION_REQUIRED");
        }
        await new Promise((resolve) => setTimeout(resolve, 200));
        accounts.forEach((a) => {
          a.isCurrent = a.id === payload?.id;
        });
        const preservationStatus = params.get("preservationStatus") ?? (payload?.launchCodex ? "verified" : "prepared");
        return {
          localProjectPreservation: settings.preserveLocalProjects ? {
            status: preservationStatus,
            projectCount: 24, threadLinkCount: 81, unassignedThreadCount: 4,
            warning: preservationStatus === "pending" ? "PROJECT_SHARING_RESTORE_PENDING /synthetic/private-state" : null,
          } : null,
          accountId: payload?.id,
          launchedAppPath: null,
          usedFallbackCli: false,
          opencodeSynced: false,
          opencodeSyncError: null,
          opencodeDesktopRestarted: false,
          opencodeDesktopRestartError: null,
          restartedEditorApps: [],
          editorRestartError: null,
          providerSyncError: null,
        };
      }
      if (command === "warmup_account")
        return { id: payload?.id, status: "alreadyActive", accounts };
      if (command === "detect_account_model") {
        const id = String(payload?.id);
        const { model } = settings.modelDetection;
        const sample = { checkedAt: now, candidate: "gpt-6-luna", probability: 0.99 };
        const matched = model === sample.candidate;
        await emit("model-detection-running", id);
        settings.modelDetectionResults = {
          ...settings.modelDetectionResults,
          [id]: { ...sample, model, status: matched ? "matched" : "suspected", warning: matched ? null : sample },
        };
        await emit("model-detection-running", "");
        await emit("model-detection-results", settings.modelDetectionResults);
        return null;
      }
      if (command === "get_account_warmup_previews")
        return Object.fromEntries(previews);
      if (command === "generate_account_svg") {
        const account = accounts.find(item => item.id === payload?.id)!;
        const preview = {
          date: "2026-01-01",
          completedTime: "12:34:56",
          durationMs: 12300,
          model: account.modelName ?? "gpt-6.2-sol",
          svg: '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 80 48"><circle fill="#287c81" cx="40" cy="24" r="18"/></svg>',
        };
        previews.set(account.accountKey, preview);
        await emit("account-warmup-preview", [account.accountKey, preview]);
        return true;
      }
      if (command === "delete_account" || command === "delete_accounts") {
        const removed = new Set(command === "delete_account" ? [String(payload?.id)] : payload?.ids as string[]);
        accounts = accounts.filter(account => !removed.has(account.id));
        settings.modelDetection = {
          ...settings.modelDetection,
          accountIds: settings.modelDetection.accountIds.filter(id => !removed.has(id)),
        };
        for (const id of removed) delete settings.modelDetectionResults[id];
        return null;
      }
      if (command === "export_accounts_zip") return "/preview/accounts.zip";
      if (command === "prepare_oauth_login")
        return {
          authUrl: "https://example.com/preview-oauth",
          redirectUri: "http://localhost:1455/auth/callback",
        };
      if (command === "test_api_account_connection")
        return { ok: true, balanceText: "$128.40", message: "Preview" };
      if (command.startsWith("plugin:")) return null;
      throw new Error(`Preview has no handler for ${command}`);
    },
    { shouldMockEvents: true },
  );
}

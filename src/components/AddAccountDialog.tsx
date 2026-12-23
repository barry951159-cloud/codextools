import { Presence } from "./ui/Presence";
import { AuthorizationAppPicker } from "./accounts/import/AuthorizationAppPicker";
import { CredentialLogin } from "./accounts/import/CredentialLogin";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import {
  useCallback,
  useId,
  useEffect,
  useMemo,
  useRef,
  useState,
  type ChangeEvent,
  type InputHTMLAttributes,
} from "react";
import { useI18n } from "../i18n/I18nProvider";
import type {
  AccountSummary,
  AuthJsonImportInput,
  CreateApiAccountInput,
  PreparedOauthLogin,
  TestApiAccountConnectionInput,
  TestApiAccountConnectionResult,
} from "../types/app";

import type {
  AccountImportRoute as AddAccountRoute,
  AccountImportRouteOption,
} from "./accounts/import/types";
import { AccountImportFrame } from "./accounts/import/AccountImportFrame";
import { SecretInput } from "./accounts/import/SecretInput";
import { getAccountImportCopy } from "./accounts/import/copy";

type AddAccountDialogProps = {
  open: boolean;
  reauthorizeAccount: AccountSummary | null;
  importingAccounts: boolean;
  oauthWaitingForCallback: boolean;
  onPrepareOauth: () => Promise<PreparedOauthLogin>;
  onOpenOauthPage: (url: string) => Promise<void>;
  onCompleteOauth: (callbackUrl: string) => Promise<void>;
  onCredentialLogin: (credentials: string) => Promise<void>;
  onCancelOauth: () => Promise<void>;
  onImportCurrentAuth: () => Promise<void>;
  onCreateApiAccount: (input: CreateApiAccountInput) => Promise<void>;
  onTestApiConnection: (
    input: TestApiAccountConnectionInput,
  ) => Promise<TestApiAccountConnectionResult>;
  onImportFiles: (items: AuthJsonImportInput[]) => Promise<void>;
  onClose: () => void;
};

const folderPickerAttributes = {
  webkitdirectory: "",
  directory: "",
} as unknown as InputHTMLAttributes<HTMLInputElement>;

function readImportFile(file: File): Promise<string> {
  if (!/\.zip$/i.test(file.name)) return file.text();
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result as string);
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
}

export function AddAccountDialog({
  open,
  reauthorizeAccount,
  importingAccounts,
  oauthWaitingForCallback,
  onPrepareOauth,
  onOpenOauthPage,
  onCompleteOauth,
  onCredentialLogin,
  onCancelOauth,
  onImportCurrentAuth,
  onCreateApiAccount,
  onTestApiConnection,
  onImportFiles,
  onClose: closeDialog,
}: AddAccountDialogProps) {
  const { copy, locale } = useI18n();
  const apiErrorId = useId();
  const credentialFormId = useId();
  const importCopy = getAccountImportCopy(locale);
  const [activeRoute, setActiveRoute] = useState<AddAccountRoute>("oauth");
  const [selectedFiles, setSelectedFiles] = useState<File[]>([]);
  const [readError, setReadError] = useState("");
  const [sessionJsonText, setSessionJsonText] = useState("");
  const [readingFiles, setReadingFiles] = useState(false);
  const [pendingRoute, setPendingRoute] = useState<AddAccountRoute | null>(
    null,
  );
  const [preparingOauth, setPreparingOauth] = useState(false);
  const [oauthLogin, setOauthLogin] = useState<PreparedOauthLogin | null>(null);
  const [oauthCallbackUrl, setOauthCallbackUrl] = useState("");
  const [apiForm, setApiForm] = useState<CreateApiAccountInput>({
    label: "",
    baseUrl: "",
    apiKey: "",
    modelName: "",
    forceSave: false,
  });
  const [apiInlineError, setApiInlineError] = useState<string | null>(null);
  const [apiInlineSuccess, setApiInlineSuccess] = useState<string | null>(null);
  const [apiCanForceSave, setApiCanForceSave] = useState(false);
  const [testingApiConnection, setTestingApiConnection] = useState(false);
  const [credentialFinishing, setCredentialFinishing] = useState(false);
  const credentialFlowPhasesRef = useRef<Map<string, string>>(new Map());
  const oauthAutoPrepareAttemptedRef = useRef(false);
  const oauthPrepareRequestRef = useRef(0);
  const fileInputRef = useRef<HTMLInputElement>(null);
  const folderInputRef = useRef<HTMLInputElement>(null);

  const busy = importingAccounts || readingFiles;
  const actionLocked = busy || preparingOauth;
  const waitingForLogin = activeRoute === "credentials" && importingAccounts;
  const closeBlocked = busy && (!waitingForLogin || credentialFinishing);
  const routeSwitchBlocked = busy || oauthWaitingForCallback;

  const onClose = useCallback(() => {
    if (waitingForLogin) {
      void invoke("cancel_credential_login");
    } else {
      closeDialog();
    }
  }, [closeDialog, waitingForLogin]);

  useEffect(() => {
    const listener = listen<{ flowId?: string | null; phase: string }>("credential-login-progress", event => {
      const phases = credentialFlowPhasesRef.current;
      phases.set(event.payload.flowId ?? "", event.payload.phase);
      let hasImporting = false;
      let hasActiveBrowser = false;
      for (const phase of phases.values()) {
        if (phase === "importing") {
          hasImporting = true;
        } else if (
          phase === "waiting" ||
          phase === "buying" ||
          phase === "phone" ||
          phase === "replacing-phone" ||
          phase === "waiting-sms" ||
          phase === "resending-sms" ||
          phase === "restarting-sms-timeout" ||
          phase === "sms"
        ) {
          hasActiveBrowser = true;
        }
      }
      setCredentialFinishing(hasImporting && !hasActiveBrowser);
    });
    return () => { void listener.then(unlisten => unlisten()); };
  }, []);

  const handleCredentialLogin = async (credentials: string) => {
    credentialFlowPhasesRef.current.clear();
    setCredentialFinishing(false);
    await onCredentialLogin(credentials);
  };

  const resetOauthState = useCallback(
    (cancelRemote: boolean) => {
      oauthAutoPrepareAttemptedRef.current = false;
      oauthPrepareRequestRef.current += 1;
      setPreparingOauth(false);
      setOauthLogin(null);
      setOauthCallbackUrl("");
      if (cancelRemote) {
        void onCancelOauth();
      }
    },
    [onCancelOauth],
  );

  useEffect(() => {
    if (!open) {
      // This effect intentionally resets transient dialog state at the close boundary.
      setActiveRoute("oauth");
      setSelectedFiles([]);
      setReadError("");
      setSessionJsonText("");
      setReadingFiles(false);
      setPendingRoute(null);
      setApiForm({
        label: "",
        baseUrl: "",
        apiKey: "",
        modelName: "",
        forceSave: false,
      });
      setApiInlineError(null);
      setApiInlineSuccess(null);
      setApiCanForceSave(false);
      credentialFlowPhasesRef.current.clear();
      setCredentialFinishing(false);
      resetOauthState(!oauthWaitingForCallback);
      return;
    }

    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !closeBlocked) {
        onClose();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("keydown", onKeyDown);
    };
  }, [closeBlocked, oauthWaitingForCallback, onClose, open, resetOauthState]);

  const routeOptions = useMemo<AccountImportRouteOption[]>(() => {
    const oauthRoute = {
      id: "oauth" as const,
      label: copy.addAccount.oauthTab,
    };
    if (reauthorizeAccount) {
      return [oauthRoute];
    }
    return [
      oauthRoute,
      { id: "credentials", label: importCopy.credentialTab },
      {
        id: "current" as const,
        label: copy.addAccount.currentTab,
        description: copy.addAccount.currentDescription,
      },
      {
        id: "session" as const,
        label: copy.addAccount.sessionTab,
        description: copy.addAccount.sessionDescription,
      },
      {
        id: "upload" as const,
        label: copy.addAccount.uploadTab,
        description: copy.addAccount.uploadDescription,
      },
      {
        id: "api" as const,
        label: copy.addAccount.apiTab,
        description: copy.addAccount.apiDescription,
      },
    ];
  }, [copy.addAccount, importCopy.credentialTab, reauthorizeAccount]);

  const activeRouteMeta =
    routeOptions.find((item) => item.id === activeRoute) ?? routeOptions[0];
  const dialogTitle = reauthorizeAccount
    ? copy.addAccount.reauthorizeDialogTitle
    : copy.addAccount.dialogTitle;
  const dialogSubtitle = reauthorizeAccount
    ? copy.addAccount.reauthorizeDialogSubtitle(reauthorizeAccount.label)
    : undefined;

  const fileQueue = useMemo(() => {
    const counts = new Map<string, number>();
    return selectedFiles.map(file => {
      const path = file.webkitRelativePath || file.name;
      const count = (counts.get(path) ?? 0) + 1;
      counts.set(path, count);
      return { file, source: count === 1 ? path : `${path} (${count})` };
    });
  }, [selectedFiles]);
  const apiRequiredMissing =
    apiForm.label.trim() === "" ||
    apiForm.baseUrl.trim() === "" ||
    apiForm.apiKey.trim() === "" ||
    apiForm.modelName.trim() === "";
  const apiSubmitDisabled =
    actionLocked || testingApiConnection || apiRequiredMissing;

  const handlePrepareOauth = useCallback(async () => {
    if (busy || preparingOauth) {
      return;
    }

    const requestId = oauthPrepareRequestRef.current + 1;
    oauthPrepareRequestRef.current = requestId;
    setPreparingOauth(true);
    try {
      const prepared = await onPrepareOauth();
      if (oauthPrepareRequestRef.current !== requestId) {
        return;
      }
      setOauthLogin(prepared);
      setOauthCallbackUrl("");
    } finally {
      if (oauthPrepareRequestRef.current === requestId) {
        setPreparingOauth(false);
      }
    }
  }, [busy, onPrepareOauth, preparingOauth]);

  useEffect(() => {
    if (!open || activeRoute === "oauth") {
      return;
    }

    if (
      !oauthLogin &&
      !oauthWaitingForCallback &&
      oauthCallbackUrl.trim() === "" &&
      !preparingOauth
    ) {
      return;
    }

    // Leaving the OAuth route is the lifecycle boundary that cancels and
    // clears the in-progress OAuth session.
    resetOauthState(true);
  }, [
    activeRoute,
    oauthCallbackUrl,
    oauthLogin,
    oauthWaitingForCallback,
    open,
    preparingOauth,
    resetOauthState,
  ]);

  useEffect(() => {
    if (!open) {
      oauthAutoPrepareAttemptedRef.current = false;
      return;
    }

    if (activeRoute !== "oauth") {
      oauthAutoPrepareAttemptedRef.current = false;
      return;
    }

    if (
      busy ||
      preparingOauth ||
      oauthLogin ||
      oauthAutoPrepareAttemptedRef.current
    ) {
      return;
    }

    oauthAutoPrepareAttemptedRef.current = true;
    void handlePrepareOauth().catch(() => {});
  }, [activeRoute, busy, handlePrepareOauth, oauthLogin, open, preparingOauth]);



  const handleFilesPicked = (event: ChangeEvent<HTMLInputElement>) => {
    const files = Array.from(event.currentTarget.files ?? []).filter((file) =>
      /\.(json|zip)$/i.test(file.name),
    );
    setReadError("");
    setSelectedFiles(current => current.concat(files));
    event.currentTarget.value = "";
  };

  const handleCompleteOauth = async () => {
    if (actionLocked || oauthCallbackUrl.trim() === "") {
      return;
    }

    setPendingRoute("oauth");
    try {
      await onCompleteOauth(oauthCallbackUrl.trim());
    } finally {
      setPendingRoute(null);
    }
  };

  const handleOpenOauthPage = async () => {
    if (!oauthLogin || actionLocked) {
      return;
    }
    await onOpenOauthPage(oauthLogin.authUrl);
  };

  const handleImportCurrentAuth = async () => {
    if (actionLocked) {
      return;
    }

    setPendingRoute("current");
    try {
      await onImportCurrentAuth();
    } finally {
      setPendingRoute(null);
    }
  };

  const handleImportFiles = async () => {
    if (actionLocked || selectedFiles.length === 0) {
      return;
    }

    setPendingRoute("upload");
    setReadingFiles(true);
    setReadError("");
    try {
      const items = await Promise.all(
        fileQueue.map(async ({ file, source }) => ({
          source,
          content: await readImportFile(file),
          label: null,
        })),
      );
      await onImportFiles(items);
    } catch {
      setReadError(copy.addAccount.uploadReadFailed);
    } finally {
      setReadingFiles(false);
      setPendingRoute(null);
    }
  };

  const handleImportSessionJson = async () => {
    const content = sessionJsonText.trim();
    if (actionLocked || content === "") {
      return;
    }

    setPendingRoute("session");
    try {
      await onImportFiles([
        {
          source: "pasted-session.json",
          content,
          label: null,
        },
      ]);
    } finally {
      setPendingRoute(null);
    }
  };

  const handleApiFieldChange =
    (field: keyof CreateApiAccountInput) =>
    (event: ChangeEvent<HTMLInputElement>) => {
      const value = event.target.value;
      setApiForm((current) => ({
        ...current,
        [field]: value,
        forceSave: false,
      }));
      setApiInlineError(null);
      setApiInlineSuccess(null);
      setApiCanForceSave(false);
    };

  const handleCreateApiAccount = async (forceSave: boolean) => {
    if (actionLocked) {
      return;
    }

    setPendingRoute("api");
    setApiInlineError(null);
    setApiInlineSuccess(null);
    try {
      await onCreateApiAccount({
        ...apiForm,
        forceSave,
      });
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      setApiInlineError(message);
      setApiCanForceSave(!forceSave);
    } finally {
      setPendingRoute(null);
    }
  };

  const handleTestApiConnection = async () => {
    if (actionLocked || testingApiConnection || apiRequiredMissing) {
      return;
    }

    setTestingApiConnection(true);
    setApiInlineError(null);
    setApiInlineSuccess(null);
    setApiCanForceSave(false);
    try {
      const result = await onTestApiConnection({
        label: apiForm.label,
        baseUrl: apiForm.baseUrl,
        apiKey: apiForm.apiKey,
        modelName: apiForm.modelName,
      });
      const balance = result.balanceText ? ` · ${result.balanceText}` : "";
      setApiInlineSuccess(`${result.message}${balance}`);
    } catch (error) {
      const message = error instanceof Error ? error.message : String(error);
      setApiInlineError(message);
    } finally {
      setTestingApiConnection(false);
    }
  };

  const footer = <>
    <button type="button" className="ghost" onClick={onClose} disabled={closeBlocked}>{copy.accountDeleteDialog.cancel}</button>
    {activeRoute === "credentials" && (
      <button
        type="submit"
        form={credentialFormId}
        className="primary addAccountPrimaryAction"
        disabled={actionLocked}
      >
        {importingAccounts ? importCopy.credentialWaiting : importCopy.credentialLogin}
      </button>
    )}
    {activeRoute === "current" && (<button
            type="button"
            className="primary addAccountPrimaryAction"
            onClick={() => void handleImportCurrentAuth()}
            disabled={actionLocked}
          >
            {pendingRoute === "current"
              ? copy.addAccount.currentImporting
              : copy.addAccount.currentStart}
          </button>)}
    {activeRoute === "upload" && (<button
            type="button"
            className="primary addAccountPrimaryAction"
            onClick={() => void handleImportFiles()}
            disabled={actionLocked || selectedFiles.length === 0}
          >
            {pendingRoute === "upload" || importingAccounts || readingFiles
              ? copy.addAccount.uploadImporting
              : copy.addAccount.uploadStartImport}
          </button>)}
    {activeRoute === "session" && (<button
            type="button"
            className="primary addAccountPrimaryAction"
            onClick={() => void handleImportSessionJson()}
            disabled={actionLocked || sessionJsonText.trim() === ""}
          >
            {pendingRoute === "session" || importingAccounts
              ? copy.addAccount.sessionImporting
              : copy.addAccount.sessionStartImport}
          </button>)}
    {activeRoute === "oauth" && (oauthCallbackUrl.trim() ? (<button
                type="button"
                className="primary addAccountPrimaryAction"
                onClick={() => void handleCompleteOauth()}
                disabled={actionLocked || oauthCallbackUrl.trim() === ""}
              >
                {pendingRoute === "oauth" || importingAccounts
                  ? copy.addAccount.oauthCallbackSubmitting
                  : reauthorizeAccount
                    ? copy.addAccount.reauthorizeParseCallback
                    : copy.addAccount.oauthParseCallback}
              </button>) : (<button
              type="button"
              className="primary addAccountPrimaryAction"
              onClick={() => void handleOpenOauthPage()}
              disabled={actionLocked || !oauthLogin}
            >
              {copy.addAccount.oauthOpenBrowser}
            </button>))}
    {activeRoute === "api" && (          <>
            <button
              type="button"
              className="ghost addAccountSecondaryAction"
              onClick={() => void handleTestApiConnection()}
              disabled={
                actionLocked || testingApiConnection || apiRequiredMissing
              }
            >
              {testingApiConnection
                ? copy.addAccount.apiTestingConnection
                : copy.addAccount.apiTestConnection}
            </button>
            <button
              type="button"
              className="primary addAccountPrimaryAction"
              onClick={() => void handleCreateApiAccount(false)}
              disabled={apiSubmitDisabled}
            >
              {pendingRoute === "api"
                ? copy.addAccount.apiSaving
                : copy.addAccount.apiValidateAndSave}
            </button>
            {apiCanForceSave ? (
              <button
                type="button"
                className="ghost addAccountSecondaryAction"
                onClick={() => void handleCreateApiAccount(true)}
                disabled={actionLocked}
              >
                {copy.addAccount.apiForceSave}
              </button>
            ) : null}
          </>)}
  </>;
  return (
    <Presence present={open}><AccountImportFrame
      title={dialogTitle}
      subtitle={dialogSubtitle}
      routes={routeOptions}
      activeRoute={activeRoute}
      description={activeRouteMeta.description}
      closeBlocked={closeBlocked}
      routeSwitchBlocked={routeSwitchBlocked}
      onSelectRoute={setActiveRoute}
      onClose={onClose}
      actions={footer}
    >
      {activeRoute === "oauth" ? (
        <div className="addAccountPanelBody addOauthSection">
          <div className="addOauthActionRow">
            <AuthorizationAppPicker disabled={actionLocked} />

            {oauthWaitingForCallback ? (
              <span className="addOauthListening">
                {copy.addAccount.oauthListening}
              </span>
            ) : null}
          </div>

          <details className="addOauthFallback">
            <summary>{importCopy.manualCallback}</summary>
            <div className="addOauthFallbackBody">
              <label className="addOauthField">
                <span className="addOauthFieldLabel">
                  {copy.addAccount.oauthLinkLabel}
                </span>
                <input
                  className="addOauthInput addOauthReadonlyInput"
                  value={oauthLogin?.authUrl ?? ""}
                  readOnly
                />
              </label>

              <label className="addOauthField">
                <span className="addOauthFieldLabel">
                  {copy.addAccount.oauthCallbackLabel}
                </span>
                <textarea
                  className="addOauthTextarea"
                  value={oauthCallbackUrl}
                  onChange={(event) => setOauthCallbackUrl(event.target.value)}
                  placeholder={copy.addAccount.oauthCallbackPlaceholder}
                  rows={4}
                  spellCheck={false}
                />
              </label>


            </div>
          </details>
          {!oauthLogin ? (
            <div className="addOauthStatus">
              <strong>{copy.addAccount.oauthPreparing}</strong>
            </div>
          ) : null}
        </div>
      ) : null}

      {activeRoute === "credentials" && (
        <CredentialLogin formId={credentialFormId} busy={actionLocked} onLogin={handleCredentialLogin} />
      )}

      {activeRoute === "current" ? (
        <div className="addAccountPanelBody addCurrentSection">

        </div>
      ) : null}

      {activeRoute === "upload" ? (
        <div className="addAccountPanelBody addUploadSection">
          <div className="addUploadPickerGrid">
            <button
              type="button"
              className="ghost"
              onClick={() => fileInputRef.current?.click()}
              disabled={actionLocked}
            >
              {copy.addAccount.uploadChooseFiles}
            </button>
            <button
              type="button"
              className="ghost"
              onClick={() => folderInputRef.current?.click()}
              disabled={actionLocked}
            >
              {copy.addAccount.uploadChooseFolder}
            </button>
          </div>

          <div className="addUploadQueue">
            <div className="addUploadQueueHeader">
              <strong>
                {selectedFiles.length > 0
                  ? copy.addAccount.uploadSelectedCount(selectedFiles.length)
                  : copy.addAccount.uploadQueueTitle}
              </strong>
              {fileQueue.length > 0 && (
                <button type="button" className="ghost" disabled={actionLocked}
                  onClick={() => { setSelectedFiles([]); setReadError(""); }}>
                  {copy.common.clear}
                </button>
              )}
            </div>

            {readError && <div className="uiFormMessage isError" role="alert">{readError}</div>}
            {fileQueue.length > 0 ? (
              <ul className="addUploadFileList">
                {fileQueue.map(({ source }, index) => (
                  <li key={source} className="addUploadFileItem">
                    <span className="addUploadFileIndex">{index + 1}</span>
                    <span className="addUploadFilePath">{source}</span>
                    <button type="button" className="ghost" disabled={actionLocked}
                      aria-label={`${copy.addAccount.uploadRemove} ${source}`}
                      onClick={() => {
                        setSelectedFiles(files => files.filter((_, i) => i !== index));
                        setReadError("");
                      }}>{copy.addAccount.uploadRemove}</button>
                  </li>
                ))}
              </ul>
            ) : (
              <div className="addUploadEmptyState">
                {copy.addAccount.uploadQueueEmpty}
              </div>
            )}
          </div>


        </div>
      ) : null}

      {activeRoute === "session" ? (
        <div className="addAccountPanelBody addSessionSection">
          <label className="addOauthField">
            <span className="addOauthFieldLabel">
              {copy.addAccount.sessionJsonLabel}
            </span>
            <textarea
              className="addOauthTextarea addSessionTextarea"
              value={sessionJsonText}
              onChange={(event) => setSessionJsonText(event.target.value)}
              placeholder={copy.addAccount.sessionJsonPlaceholder}
              rows={10}
              spellCheck={false}
            />
          </label>


        </div>
      ) : null}

      {activeRoute === "api" ? (
        <div className="addAccountPanelBody addApiSection">
          <div className="addApiFieldGrid" role="group" aria-describedby={apiInlineError ? apiErrorId : undefined}>
            <label className="addOauthField">
              <span className="addOauthFieldLabel">
                {copy.addAccount.apiNameLabel}
              </span>
              <input
                className="addOauthInput"
                value={apiForm.label}
                onChange={handleApiFieldChange("label")}
                placeholder={copy.addAccount.apiNamePlaceholder}
                spellCheck={false}
              />
            </label>

            <label className="addOauthField">
              <span className="addOauthFieldLabel">
                {copy.addAccount.apiBaseUrlLabel}
              </span>
              <input
                className="addOauthInput"
                value={apiForm.baseUrl}
                onChange={handleApiFieldChange("baseUrl")}
                placeholder={copy.addAccount.apiBaseUrlPlaceholder}
                spellCheck={false}
              />
              <span className="addFieldHint">
                {copy.addAccount.apiBaseUrlHint}
              </span>
            </label>

            <label className="addOauthField">
              <span className="addOauthFieldLabel">
                {copy.addAccount.apiKeyLabel}
              </span>
                    <SecretInput
                      className="addOauthInput"
                      aria-label={copy.addAccount.apiKeyLabel}
                value={apiForm.apiKey}
                onChange={handleApiFieldChange("apiKey")}
                placeholder={copy.addAccount.apiKeyPlaceholder}
                spellCheck={false}
              />
            </label>

            <label className="addOauthField">
              <span className="addOauthFieldLabel">
                {copy.addAccount.apiModelLabel}
              </span>
              <input
                className="addOauthInput"
                value={apiForm.modelName}
                onChange={handleApiFieldChange("modelName")}
                placeholder={copy.addAccount.apiModelPlaceholder}
                spellCheck={false}
              />
            </label>
          </div>

          {apiInlineError ? (
            <div className="addApiErrorBox uiFormMessage isError" id={apiErrorId} role="alert">
              <strong>{copy.addAccount.apiValidationFailed}</strong>
              <p>{apiInlineError}</p>
            </div>
          ) : apiInlineSuccess ? (
            <div className="addOauthStatus addApiStatus addApiSuccessBox" role="status">
              <strong>{copy.addAccount.apiTestSucceeded}</strong>
              <p>{apiInlineSuccess}</p>
            </div>
          ) : (
            <p className="addFieldHint">{copy.addAccount.apiValidationTitle}</p>
          )}


        </div>
      ) : null}

      <input
        ref={fileInputRef}
        className="visuallyHidden"
        tabIndex={-1}
        aria-hidden="true"
        type="file"
        multiple
        accept=".json,.zip,application/json,application/zip"
        onChange={handleFilesPicked}
      />
      <input
        ref={folderInputRef}
        className="visuallyHidden"
        tabIndex={-1}
        aria-hidden="true"
        type="file"
        multiple
        accept=".json,.zip,application/json,application/zip"
        onChange={handleFilesPicked}
        {...folderPickerAttributes}
      />
    </AccountImportFrame></Presence>
  );
}

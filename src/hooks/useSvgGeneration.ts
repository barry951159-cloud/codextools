import { useMemo, useState } from "react";
import { useI18n } from "../i18n/I18nProvider";
import type { AccountSummary, Notice } from "../types/app";
import type { ProjectCommandInvoker } from "../utils/localProjectSwitch";

export function useSvgGeneration({
  accounts,
  invokeCommand,
  setNotice,
  localizeError,
}: {
  accounts: AccountSummary[];
  invokeCommand: ProjectCommandInvoker;
  setNotice: (notice: Notice) => void;
  localizeError: (error: string) => string;
}) {
  const { copy } = useI18n();
  const text = copy.settings.accountWarmup;
  const [pending, setPending] = useState(() => new Set<string>());
  const [batchTotal, setBatchTotal] = useState(0);
  const plusAccounts = useMemo(() => {
    const byKey = new Map<string, AccountSummary>();
    for (const account of accounts) {
      const plan = account.planType || account.usage?.planType;
      if (account.sourceKind === "chatgpt" && plan?.trim().toLowerCase() === "plus") {
        byKey.set(account.accountKey, account);
      }
    }
    return Array.from(byKey.values());
  }, [accounts]);

  const generate = async (selected?: AccountSummary) => {
    const batch = selected === undefined;
    const targets = selected ? [selected] : plusAccounts;
    setPending(current => new Set([...current, ...targets.map(account => account.accountKey)]));
    if (batch) setBatchTotal(targets.length);
    const errors = await Promise.all(targets.map(async account => {
      try {
        const saved = await invokeCommand<boolean>("generate_account_svg", {
          id: account.id,
          plusOnly: batch,
        });
        return saved ? null : text.noSvg;
      } catch (cause) {
        return localizeError(String(cause));
      } finally {
        setPending(current => {
          const next = new Set(current);
          next.delete(account.accountKey);
          return next;
        });
      }
    }));
    if (batch) setBatchTotal(0);
    const updated = errors.filter(error => error === null).length;
    setNotice({
      type: updated === targets.length ? "ok" : "error",
      message: batch
        ? `${text.svgUpdated} ${updated}/${targets.length}`
        : errors[0] ?? text.svgUpdated,
    });
  };

  return { generate, pending, batchTotal, plusCount: plusAccounts.length };
}
